//! Structured logging initialization with mandatory redaction.
//!
//! Every formatted record passes through the redacting writer, so secret
//! material cannot reach stdout/stderr (or a captured test sink) even in debug
//! mode or inside wrapped errors (LOG-003/004/005).

use crate::observability::redact::redact_text;
use std::io::{self, Write};
use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogDestination {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy)]
pub struct LoggingInit {
    pub level: Level,
    pub format: LogFormat,
    pub destination: LogDestination,
}

impl Default for LoggingInit {
    fn default() -> Self {
        Self {
            level: Level::INFO,
            format: LogFormat::Json,
            destination: LogDestination::Stderr,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("global tracing subscriber is already initialized")]
    AlreadyInitialized,
    #[error("invalid logging settings: {0}")]
    InvalidSettings(String),
    #[error("logging io error: {0}")]
    Io(#[from] io::Error),
}

/// Marker for an initialized logging stack. Dropping it does not tear down the
/// subscriber; shutdown simply stops emitting.
#[derive(Debug, Default)]
pub struct LoggingGuard {
    _private: (),
}

/// Initialize the process-wide logging stack for `stdout`/`stderr`.
pub fn init(settings: LoggingInit) -> Result<LoggingGuard, LoggingError> {
    match settings.destination {
        LogDestination::Stdout => init_with_writer(settings, io::stdout),
        LogDestination::Stderr => init_with_writer(settings, io::stderr),
    }
}

/// Initialize with a file destination (opened per record; rotation arrives
/// with the operations owner).
pub fn init_file(
    settings: LoggingInit,
    path: impl AsRef<std::path::Path>,
) -> Result<LoggingGuard, LoggingError> {
    let make_writer = RedactingMakeWriter::new(FileMakeWriter::new(path.as_ref().to_path_buf()));
    build(settings, make_writer)
}

/// Initialize with an explicit writer (files, test sinks, CI capture).
pub fn init_with_writer<W>(settings: LoggingInit, writer: W) -> Result<LoggingGuard, LoggingError>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    build(settings, RedactingMakeWriter::new(writer))
}

fn build<W>(settings: LoggingInit, make_writer: W) -> Result<LoggingGuard, LoggingError>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let builder = tracing_subscriber::fmt()
        .with_max_level(settings.level)
        .with_ansi(false)
        .with_target(true)
        .with_writer(make_writer);
    let result = match settings.format {
        LogFormat::Json => builder.json().try_init(),
        LogFormat::Text => builder.try_init(),
    };
    result.map_err(|_| LoggingError::AlreadyInitialized)?;
    Ok(LoggingGuard::default())
}

/// Correlation ID span used by every component in a bootstrap operation.
pub fn correlation_span(correlation_id: &str) -> tracing::Span {
    tracing::info_span!("correlation", correlation_id = %correlation_id)
}

/// Component span (`component = "wind-config"`, ...).
pub fn component_span(component: &'static str) -> tracing::Span {
    tracing::info_span!("component", component = %component)
}

/// Writer wrapper that scrubs secrets before bytes leave the process.
pub struct RedactingMakeWriter<W> {
    inner: W,
}

impl<W> RedactingMakeWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<'a, W> MakeWriter<'a> for RedactingMakeWriter<W>
where
    W: MakeWriter<'a>,
{
    type Writer = RedactingWriter<W::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.make_writer(),
            buffer: Vec::new(),
        }
    }
}

/// Buffers one formatted record and commits the redacted text.
pub struct RedactingWriter<W: Write> {
    inner: W,
    buffer: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
        }
    }

    fn commit(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buffer);
        let redacted = redact_text(&text);
        self.inner.write_all(redacted.as_bytes())?;
        self.buffer.clear();
        Ok(())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.commit()?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.commit();
    }
}

/// Appends one record per write to a log file (append mode, best effort).
#[derive(Clone)]
pub struct FileMakeWriter {
    path: std::sync::Arc<std::path::PathBuf>,
}

impl FileMakeWriter {
    pub fn new(path: std::path::PathBuf) -> Self {
        Self {
            path: std::sync::Arc::new(path),
        }
    }
}

impl<'a> MakeWriter<'a> for FileMakeWriter {
    type Writer = FileAppender;

    fn make_writer(&'a self) -> Self::Writer {
        FileAppender {
            path: std::sync::Arc::clone(&self.path),
        }
    }
}

pub struct FileAppender {
    path: std::sync::Arc<std::path::PathBuf>,
}

impl Write for FileAppender {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path.as_path())?;
        file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
