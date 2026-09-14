//! Test capture for structured logs. Installs the global subscriber once and
//! lets every test read the shared JSON sink; filter by correlation ID to stay
//! deterministic under parallel execution.

use crate::observability::logging::RedactingMakeWriter;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
pub struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl LogCapture {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().expect("log capture poisoned")).to_string()
    }

    pub fn lines(&self) -> Vec<String> {
        self.text()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Lines containing `needle` (typically a correlation id).
    pub fn lines_matching(&self, needle: &str) -> Vec<String> {
        self.lines()
            .into_iter()
            .filter(|line| line.contains(needle))
            .collect()
    }

    pub fn json_events_matching(&self, needle: &str) -> Vec<serde_json::Value> {
        self.lines_matching(needle)
            .into_iter()
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }
}

#[derive(Clone)]
struct SharedMakeWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl<'a> MakeWriter<'a> for SharedMakeWriter {
    type Writer = SharedBufferWriter;

    fn make_writer(&'a self) -> Self::Writer {
        SharedBufferWriter {
            buffer: Arc::clone(&self.buffer),
        }
    }
}

struct SharedBufferWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl Write for SharedBufferWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .buffer
            .lock()
            .map_err(|_| io::Error::other("log capture poisoned"))?;
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

static CAPTURE: OnceLock<LogCapture> = OnceLock::new();

/// Install (once per process) a JSON capture subscriber and return a handle.
pub fn install_capture(level: Level) -> LogCapture {
    CAPTURE
        .get_or_init(|| {
            let capture = LogCapture::default();
            let writer = RedactingMakeWriter::new(SharedMakeWriter {
                buffer: Arc::clone(&capture.buffer),
            });
            let _ = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_target(true)
                .with_writer(writer)
                .json()
                .try_init();
            capture
        })
        .clone()
}

/// A guarded scope: every event emitted inside carries the correlation id via
/// the enclosing span. Used by LOG tests and the runtime bootstrap.
pub fn in_correlation_scope<T>(correlation_id: &str, f: impl FnOnce() -> T) -> T {
    let span = crate::observability::logging::correlation_span(correlation_id);
    let _guard = span.enter();
    f()
}

/// Log an info-level component event inside the current scope, mirroring the
/// structured fields required by G01-05.
pub fn log_component_event(component: &'static str, event: &'static str, operation: &'static str) {
    tracing::info!(component = component, event = event, operation = operation);
}
