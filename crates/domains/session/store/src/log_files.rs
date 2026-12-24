//! The logs of sessions as the agent sees them.

use std::path::Path;

use windagent_session_api::log::{EventLog, EventLogs, EventRecord, LogError, LogFuture, LogRead};

use crate::eventlog::{BatchWriter, read_log};

/// Session logs kept as files.
pub struct LogFiles;

impl EventLogs for LogFiles {
    fn open(&self, path: &Path) -> Result<Box<dyn EventLog>, LogError> {
        let writer = BatchWriter::open(path).map_err(LogError::new)?;
        Ok(Box::new(writer))
    }

    fn read(&self, path: &Path) -> Result<LogRead, LogError> {
        read_log(path).map_err(LogError::new)
    }
}

impl EventLog for BatchWriter {
    fn push(&self, event: EventRecord) -> Result<(), LogError> {
        self.push(event).map_err(LogError::new)
    }

    fn flush(&self) -> LogFuture<'_> {
        Box::pin(async move { self.flush().await.map_err(LogError::new) })
    }

    fn close(self: Box<Self>) -> LogFuture<'static> {
        Box::pin(async move { (*self).close().await.map_err(LogError::new) })
    }
}
