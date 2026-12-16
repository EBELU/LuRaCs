#![allow(dead_code, reason = "logging API used by tests")]

//! Tracing initialization and an in-memory ring buffer for the GUI Log tab.
//!
//! [`init_logging`] installs a `tracing_subscriber` registry with three layers:
//! - `tracing_subscriber::fmt` for ANSI console output (toggled via [`set_write_to_console`]).
//! - An optional file appender writing to `<temp_dir>/luracs.log` (toggled via [`set_write_to_file`]).
//! - A bounded [`LogBuffer`] backing the GUI Log tab.
//!
//! Default verbosity is controlled by the `debug` flag passed to [`init_logging`]
//! and overridden by `RUST_LOG` when present.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

static LOG_TO_CONSOLE: AtomicBool = AtomicBool::new(true);
static LOG_TO_FILE: AtomicBool = AtomicBool::new(false);
static CATCH_EXCEPTIONS: AtomicBool = AtomicBool::new(false);

/// Enables or disables formatted console log output at runtime.
pub fn set_write_to_console(enabled: bool) {
    LOG_TO_CONSOLE.store(enabled, Ordering::Relaxed);
}

/// Enables or disables appending log lines to `<temp_dir>/luracs.log` at runtime.
pub fn set_write_to_file(enabled: bool) {
    LOG_TO_FILE.store(enabled, Ordering::Relaxed);
}

/// Enables or disables forwarding panics to `tracing::error!` in the installed panic hook.
pub fn set_catch_exceptions(enabled: bool) {
    CATCH_EXCEPTIONS.store(enabled, Ordering::Relaxed);
}

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

/// Bounded ring buffer of formatted log lines shared across async tasks and the GUI thread.
///
/// Lock poisoning is recovered transparently so logging remains available after a thread panic.
///
/// # Examples
///
/// ```
/// use luracs_core::LogBuffer;
///
/// let buf = LogBuffer::new(2);
/// buf.push("first".into());
/// buf.push("second".into());
/// buf.push("third".into());
///
/// assert_eq!(buf.len(), 2);
/// assert_eq!(buf.snapshot(), vec!["second", "third"]);
///
/// buf.clear();
/// assert_eq!(buf.len(), 0);
/// ```
pub struct LogBuffer {
    capacity: usize,
    messages: Mutex<VecDeque<String>>,
}

impl LogBuffer {
    /// Creates an empty ring buffer that retains at most `capacity` log lines.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            messages: Mutex::new(VecDeque::with_capacity(capacity)),
        }
    }

    /// Appends a formatted log line, evicting the oldest entry when at capacity.
    pub fn push(&self, line: String) {
        let mut buf = self
            .messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // INVARIANT: Evict oldest lines before pushing so `buf.len() <= self.capacity` (for `capacity > 0`).
        while buf.len() >= self.capacity {
            buf.pop_front();
        }
        buf.push_back(line);
    }

    /// Returns a cloned snapshot of all buffered lines in oldest-first order.
    pub fn snapshot(&self) -> Vec<String> {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Removes all buffered log lines.
    pub fn clear(&self) {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Returns the maximum number of lines retained by this buffer.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of lines currently stored in the buffer.
    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

struct BufferLayer(Arc<LogBuffer>);

struct MsgVisitor {
    text: String,
    fields: Vec<(String, String)>,
}

impl MsgVisitor {
    const fn new() -> Self {
        Self {
            text: String::new(),
            fields: Vec::new(),
        }
    }
}

impl Visit for MsgVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            if self.text.is_empty() {
                self.text = value.to_string();
            } else {
                self.text.push(' ');
                self.text.push_str(value);
            }
        } else {
            self.fields
                .push((field.name().to_string(), value.to_string()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            // Debug-format of the message is normally the string without
            // quotes, but wrap safely regardless.
            if self.text.is_empty() {
                self.text = rendered;
            } else {
                self.text.push(' ');
                self.text.push_str(&rendered);
            }
        } else {
            self.fields.push((field.name().to_string(), rendered));
        }
    }
}

impl<S: Subscriber> Layer<S> for BufferLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = MsgVisitor::new();
        event.record(&mut visitor);

        let meta = event.metadata();

        let level_str = match *meta.level() {
            Level::ERROR => "ERROR",
            Level::WARN => "WARN ",
            Level::INFO => "INFO ",
            Level::DEBUG => "DEBUG",
            Level::TRACE => "TRACE",
        };

        let mut line = format!("[{}] {}: {}", level_str, meta.target(), visitor.text);

        if !visitor.fields.is_empty() {
            let kv = visitor
                .fields
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(" | ");
            line.push_str(&kv);
        }

        self.0.push(line);
    }
}

struct FileLayer(Mutex<Option<std::fs::File>>);

impl<S: Subscriber> Layer<S> for FileLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if !LOG_TO_FILE.load(Ordering::Relaxed) {
            return;
        }
        let mut visitor = MsgVisitor::new();
        event.record(&mut visitor);
        let meta = event.metadata();
        let mut line = format!("[{}] {}: {}", meta.level(), meta.target(), visitor.text);
        if !visitor.fields.is_empty() {
            let kv = visitor
                .fields
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(" | ");
            line.push_str(&kv);
        }
        line.push('\n');
        if let Ok(mut guard) = self.0.lock() {
            // NOTE: Open `<temp_dir>/luracs.log` lazily so file logging can be toggled at runtime.
            if guard.is_none() {
                *guard = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::temp_dir().join("luracs.log"))
                    .ok();
            }
            if let Some(f) = guard.as_mut() {
                drop(f.write_all(line.as_bytes()));
            }
        }
    }
}

/// Installs the process-global tracing subscriber and panic hook, returning the shared [`LogBuffer`].
///
/// `RUST_LOG` overrides `debug` when set (for example, `RUST_LOG=luracs=debug cargo run`
/// or `cargo run -- --debug`).
///
/// # Panics
///
/// Panics if a global `tracing` subscriber has already been initialized in the current process.
///
/// # Errors
///
/// Currently infallible; the `Result` signature is retained for caller compatibility.
// Process-global tracing subscriber + panic hook; one-shot initialization.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn init_logging(debug: bool) -> Result<Arc<LogBuffer>, Box<dyn std::error::Error>> {
    let buffer = Arc::new(LogBuffer::new(4096));

    let default_level = if debug { Level::DEBUG } else { Level::INFO };

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::from_default_env().add_directive(default_level.into()));

    let console = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_level(true)
        .with_ansi(true)
        .with_filter(tracing_subscriber::filter::filter_fn(|_| {
            LOG_TO_CONSOLE.load(Ordering::Relaxed)
        }));

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if CATCH_EXCEPTIONS.load(Ordering::Relaxed) {
            tracing::error!("panic: {info}");
        }
        prev_hook(info);
    }));

    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(FileLayer(Mutex::new(None)))
        .with(BufferLayer(Arc::clone(&buffer)))
        .init();

    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_log_buffer_and_runtime_toggles() {
        let buf = LogBuffer::new(2);
        assert_eq!(buf.len(), 0);
        buf.push("one".into());
        buf.push("two".into());
        buf.push("three".into());
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.snapshot(), vec!["two".to_string(), "three".to_string()]);
        buf.clear();
        assert_eq!(buf.len(), 0);

        set_write_to_console(false);
        assert!(!LOG_TO_CONSOLE.load(Ordering::Relaxed));
        set_write_to_console(true);
        assert!(LOG_TO_CONSOLE.load(Ordering::Relaxed));

        set_write_to_file(true);
        assert!(LOG_TO_FILE.load(Ordering::Relaxed));
        set_write_to_file(false);

        set_catch_exceptions(true);
        assert!(CATCH_EXCEPTIONS.load(Ordering::Relaxed));
        set_catch_exceptions(false);
    }

    #[test]
    fn test_buffer_and_file_layers_with_scoped_subscriber() {
        let buf = Arc::new(LogBuffer::new(16));
        assert_eq!(buf.capacity(), 16);

        let log_path = std::env::temp_dir().join("luracs_test_file_layer.log");
        drop(std::fs::remove_file(&log_path));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .unwrap();

        let subscriber = tracing_subscriber::registry()
            .with(BufferLayer(Arc::clone(&buf)))
            .with(FileLayer(Mutex::new(Some(file))));

        set_write_to_file(false);
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(code = 42, "err msg");
            tracing::warn!("warn msg");
            tracing::info!(extra = "str_val", "info msg");
            tracing::debug!("debug msg");
            tracing::trace!("trace msg");

            // Now enable FileLayer writing and emit again
            set_write_to_file(true);
            tracing::info!(detail = "persisted", "file line");
        });
        set_write_to_file(false);

        let snap = buf.snapshot();
        assert_eq!(snap.len(), 6);
        assert!(
            snap[0].contains("[ERROR]")
                && snap[0].contains("err msg")
                && snap[0].contains("code=42")
        );
        assert!(snap[1].contains("[WARN ]"));
        assert!(snap[2].contains("[INFO ]") && snap[2].contains("extra=str_val"));
        assert!(snap[3].contains("[DEBUG]"));
        assert!(snap[4].contains("[TRACE]"));

        let file_contents = std::fs::read_to_string(&log_path).unwrap();
        assert!(file_contents.contains("file line"));
        assert!(file_contents.contains("detail=persisted"));
        assert!(!file_contents.contains("err msg"));
        drop(std::fs::remove_file(&log_path));
    }

    #[test]
    fn log_buffer_recovers_after_mutex_poison() {
        let buf = Arc::new(LogBuffer::new(4));
        let poisoned = Arc::clone(&buf);
        drop(
            std::thread::spawn(move || {
                let _guard = poisoned.messages.lock().unwrap();
                panic!("simulate panic while holding log buffer lock");
            })
            .join(),
        );

        assert!(buf.messages.is_poisoned());
        buf.push("after-panic".into());
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.snapshot(), vec!["after-panic".to_string()]);
        buf.clear();
        assert_eq!(buf.len(), 0);
    }
}
