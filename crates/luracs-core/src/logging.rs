//! Process-wide `tracing` subscriber setup and bounded in-memory [`LogBuffer`].
//!
//! Installs console, optional temp-file, and ring-buffer layers; `RUST_LOG`
//! overrides the default `INFO`/`DEBUG` level configured by [`init_logging`].

use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

static CATCH_EXCEPTIONS: AtomicBool = AtomicBool::new(false);

static LOG_TO_CONSOLE: AtomicBool = AtomicBool::new(true);
static LOG_TO_FILE: AtomicBool = AtomicBool::new(false);

struct BufferLayer(Arc<LogBuffer>);

struct FileLayer(Mutex<Option<std::fs::File>>);

/// Bounded ring buffer of formatted log lines shared between `tracing` and the UI.
///
/// # Examples
///
/// ```
/// use luracs_core::LogBuffer;
///
/// let buf = LogBuffer::new(2);
/// buf.push("first".to_owned());
/// buf.push("second".to_owned());
/// buf.push("third".to_owned());
/// assert_eq!(buf.len(), 2);
/// assert_eq!(buf.snapshot(), vec!["second", "third"]);
/// buf.clear();
/// assert_eq!(buf.len(), 0);
/// ```
#[derive(Debug)]
pub struct LogBuffer {
    capacity: usize,
    messages: Mutex<VecDeque<String>>,
}

struct MsgVisitor {
    fields: Vec<(String, String)>,
    text: String,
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
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(" | ");
            line.push_str(&kv);
        }

        self.0.push(line);
    }
}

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
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(" | ");
            line.push_str(&kv);
        }
        line.push('\n');
        if let Ok(mut guard) = self.0.lock() {
            if guard.is_none() {
                *guard = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::temp_dir().join("luracs.log"))
                    .ok();
            }
            if let Some(file) = guard.as_mut() {
                drop(file.write_all(line.as_bytes()));
            }
        }
    }
}

impl LogBuffer {
    /// Returns the maximum number of log lines retained in the ring buffer.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Removes all buffered log lines.
    pub fn clear(&self) {
        // NOTE: Recover from mutex poison so a panicking thread never silences subsequent logs.
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Returns `true` if no log lines are currently stored in the buffer.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the number of log lines currently stored in the buffer.
    #[must_use]
    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Creates an empty [`LogBuffer`] retaining at most `capacity` lines.
    #[must_use]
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
        while buf.len() >= self.capacity {
            buf.pop_front();
        }
        buf.push_back(line);
    }

    /// Returns a cloned snapshot of all buffered lines ordered oldest to newest.
    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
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
            self.fields.push((field.name().to_owned(), rendered));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            if self.text.is_empty() {
                value.clone_into(&mut self.text);
            } else {
                self.text.push(' ');
                self.text.push_str(value);
            }
        } else {
            self.fields
                .push((field.name().to_owned(), value.to_owned()));
        }
    }
}

/// Installs the global `tracing` subscriber and panic hook, returning the shared [`LogBuffer`].
///
/// `RUST_LOG` overrides the `debug` flag when set.
///
/// # Errors
///
/// Currently infallible (`Ok` is always returned); the `Result` signature is retained for
/// caller compatibility.
///
/// # Panics
///
/// Panics if a global `tracing` subscriber has already been installed in this process.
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

/// Toggles whether the installed panic hook emits a `tracing::error!` line on panic.
pub fn set_catch_exceptions(enabled: bool) {
    CATCH_EXCEPTIONS.store(enabled, Ordering::Relaxed);
}

/// Toggles console output on the global `tracing` subscriber.
pub fn set_write_to_console(enabled: bool) {
    LOG_TO_CONSOLE.store(enabled, Ordering::Relaxed);
}

/// Toggles appending log lines to `luracs.log` in the system temporary directory.
pub fn set_write_to_file(enabled: bool) {
    LOG_TO_FILE.store(enabled, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit_buffer_debug_and_trace_events() {
        tracing::debug!("debug msg");
        tracing::trace!("trace msg");
    }

    fn emit_buffer_error_and_warn_events() {
        tracing::error!(code = 42_i32, "err msg");
        tracing::warn!("warn msg");
    }

    fn emit_buffer_info_and_file_events() {
        tracing::info!(extra = "str_val", "info msg");
        emit_buffer_debug_and_trace_events();

        // Now enable FileLayer writing and emit again
        set_write_to_file(true);
        tracing::info!(detail = "persisted", "file line");
    }

    #[test]
    fn init_logging_returns_shared_buffer() {
        let buf = init_logging(false).unwrap();
        assert_eq!(buf.capacity(), 4096);
    }

    #[test]
    fn log_buffer_recovers_after_mutex_poison() {
        let buf = Arc::new(LogBuffer::new(4));
        let poisoned = Arc::clone(&buf);
        drop(
            std::thread::spawn(move || {
                let _guard = poisoned.messages.lock().unwrap();
                std::panic::resume_unwind(Box::new("simulate panic while holding log buffer lock"));
            })
            .join(),
        );

        assert!(buf.messages.is_poisoned());
        buf.push("after-panic".into());
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.snapshot(), vec!["after-panic".to_owned()]);
        buf.clear();
        assert!(buf.is_empty());
    }

    #[test]
    fn buffer_and_file_layers_with_scoped_subscriber() {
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
            emit_buffer_error_and_warn_events();
            emit_buffer_info_and_file_events();
        });
        set_write_to_file(false);

        let snap = buf.snapshot();
        assert_eq!(snap.len(), 6);
        let mut lines = snap.iter();
        let line0 = lines.next().unwrap();
        let line1 = lines.next().unwrap();
        let line2 = lines.next().unwrap();
        let line3 = lines.next().unwrap();
        let line4 = lines.next().unwrap();
        assert!(
            line0.contains("[ERROR]") && line0.contains("err msg") && line0.contains("code=42")
        );
        assert!(line1.contains("[WARN ]"));
        assert!(line2.contains("[INFO ]") && line2.contains("extra=str_val"));
        assert!(line3.contains("[DEBUG]"));
        assert!(line4.contains("[TRACE]"));

        let file_contents = std::fs::read_to_string(&log_path).unwrap();
        assert!(file_contents.contains("file line"));
        assert!(file_contents.contains("detail=persisted"));
        assert!(!file_contents.contains("err msg"));
        drop(std::fs::remove_file(&log_path));
    }

    #[test]
    fn log_buffer_and_runtime_toggles() {
        let buf = LogBuffer::new(2);
        assert!(buf.is_empty());
        buf.push("one".into());
        buf.push("two".into());
        buf.push("three".into());
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.snapshot(), vec!["two".to_owned(), "three".to_owned()]);
        buf.clear();
        assert!(buf.is_empty());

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
}
