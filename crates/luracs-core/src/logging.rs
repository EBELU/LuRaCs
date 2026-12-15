#![allow(dead_code, reason = "logging API used by tests")]

//! Tracing setup with an in-memory ring buffer that the Log tab reads.
//!
//! Two layers:
//!
//! - `tracing_subscriber::fmt` → console output (colour, targets)
//! - `BufferLayer` → pushes each event's formatted line into an `Arc<LogBuffer>`
//!
//! The GUI's `log_tab` reads `LogBuffer::snapshot()` every frame and
//! `LogBuffer::clear()` on a "Clear" button. There is nothing else in this
//! module; logging is otherwise standard `tracing` (`info!`, `warn!`, …).
//!
//! ## Level control
//!
//! `init_logging(debug)` sets the default filter to `INFO` or `DEBUG`.
//! `RUST_LOG=…` overrides both if set, so `RUST_LOG=luracs=debug cargo run`
//! works without changing code.

use std::collections::VecDeque;
use std::io::Write;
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

// ---------------------------------------------------------------------------
// BufferLayer
// ---------------------------------------------------------------------------

struct BufferLayer(Arc<LogBuffer>);

struct FileLayer(Mutex<Option<std::fs::File>>);

// ---------------------------------------------------------------------------
// LogBuffer
// ---------------------------------------------------------------------------

/// Bounded ring buffer of formatted log lines. Cheap to share across the
/// async runtime and the GUI thread.
pub struct LogBuffer {
    capacity: usize,
    messages: Mutex<VecDeque<String>>,
}

struct MsgVisitor {
    text: String,
    fields: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// Init
// ---------------------------------------------------------------------------

/// Install the subscriber. Returns the shared buffer for the GUI's Log tab.
///
/// `RUST_LOG` overrides `debug` if set, so either works:
///     RUST_LOG=luracs=debug cargo run
///     cargo run -- --debug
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

pub fn set_catch_exceptions(enabled: bool) {
    CATCH_EXCEPTIONS.store(enabled, Ordering::Relaxed);
}

pub fn set_write_to_console(enabled: bool) {
    LOG_TO_CONSOLE.store(enabled, Ordering::Relaxed);
}

pub fn set_write_to_file(enabled: bool) {
    LOG_TO_FILE.store(enabled, Ordering::Relaxed);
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

impl LogBuffer {
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clear the buffer (called from the Log tab's "Clear" button).
    pub fn clear(&self) {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            messages: Mutex::new(VecDeque::with_capacity(capacity)),
        }
    }

    /// Append a line, dropping the oldest if the buffer is full.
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

    /// Snapshot every line currently buffered (oldest first).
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
            self.fields.push((field.name().to_string(), rendered));
        }
    }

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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
