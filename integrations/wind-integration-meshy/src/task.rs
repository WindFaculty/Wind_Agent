//! Task lifecycle state machine and durable task records (AC19).
//!
//! The external task id is the money-bearing identity: once recorded it is
//! only ever resumed, never re-created. A record without an id but with a
//! failed/unknown submit is `NeedsAttention` until reconciliation proves the
//! truth — it is never resubmitted automatically.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::MeshyError;

/// Lifecycle state of one Meshy task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MeshyTaskState {
    Submitted,
    Polling,
    Succeeded,
    Failed,
    /// The outcome is unknown (e.g. submit timeout): reconcile before acting.
    NeedsAttention,
}

impl MeshyTaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, MeshyTaskState::Succeeded | MeshyTaskState::Failed)
    }
}

/// Durable record for one brief-key task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshyTaskRecord {
    /// Persisted key (`AssetKey::digest`).
    pub task_key: String,
    pub brief_digest: String,
    pub request_digest: String,
    pub external_task_id: Option<String>,
    pub state: MeshyTaskState,
    pub submit_attempts: u32,
    pub revision: u32,
    pub last_error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl MeshyTaskRecord {
    pub fn new(
        task_key: impl Into<String>,
        brief_digest: impl Into<String>,
        request_digest: impl Into<String>,
        at_ms: i64,
    ) -> Self {
        Self {
            task_key: task_key.into(),
            brief_digest: brief_digest.into(),
            request_digest: request_digest.into(),
            external_task_id: None,
            state: MeshyTaskState::Submitted,
            submit_attempts: 0,
            revision: 1,
            last_error: None,
            created_at_ms: at_ms,
            updated_at_ms: at_ms,
        }
    }

    /// Record the accepted create: the task is now pollable by id.
    pub fn accepted(mut self, task_id: impl Into<String>, at_ms: i64) -> Self {
        self.external_task_id = Some(task_id.into());
        self.state = MeshyTaskState::Polling;
        self.submit_attempts = self.submit_attempts.saturating_add(1);
        self.last_error = None;
        self.touch(at_ms);
        self
    }

    /// Mark that reconciliation is required; keeps any recorded id intact so a
    /// later resume can still poll it.
    pub fn needs_attention(mut self, reason: impl Into<String>, at_ms: i64) -> Self {
        self.state = MeshyTaskState::NeedsAttention;
        self.last_error = Some(reason.into());
        self.touch(at_ms);
        self
    }

    pub fn failed(mut self, reason: impl Into<String>, at_ms: i64) -> Self {
        self.state = MeshyTaskState::Failed;
        self.last_error = Some(reason.into());
        self.touch(at_ms);
        self
    }

    pub fn succeeded(mut self, at_ms: i64) -> Self {
        self.state = MeshyTaskState::Succeeded;
        self.last_error = None;
        self.touch(at_ms);
        self
    }

    /// Whether polling may resume on the recorded external id.
    pub fn can_resume(&self) -> bool {
        self.external_task_id.is_some()
    }

    fn touch(&mut self, at_ms: i64) {
        self.updated_at_ms = at_ms;
        self.revision = self.revision.saturating_add(1);
    }
}

/// Durable storage for task records, keyed by `task_key`.
pub trait MeshyTaskStore {
    fn load(&self, task_key: &str) -> Result<Option<MeshyTaskRecord>, MeshyError>;
    fn save(&self, record: &MeshyTaskRecord) -> Result<(), MeshyError>;
}

/// In-memory store (single process; tests).
#[derive(Debug, Default)]
pub struct MemoryTaskStore {
    inner: Mutex<HashMap<String, MeshyTaskRecord>>,
}

impl MemoryTaskStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl MeshyTaskStore for MemoryTaskStore {
    fn load(&self, task_key: &str) -> Result<Option<MeshyTaskRecord>, MeshyError> {
        let guard = self.inner.lock().map_err(io_error)?;
        Ok(guard.get(task_key).cloned())
    }

    fn save(&self, record: &MeshyTaskRecord) -> Result<(), MeshyError> {
        let mut guard = self.inner.lock().map_err(io_error)?;
        guard.insert(record.task_key.clone(), record.clone());
        Ok(())
    }
}

/// JSON-file store: survives a host restart, which is what AC19 exercises.
#[derive(Debug)]
pub struct FileTaskStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileTaskStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, MeshyError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_error)?;
        }
        if !path.exists() {
            std::fs::write(&path, b"{}").map_err(io_error)?;
        }
        Ok(Self {
            path,
            lock: Mutex::new(()),
        })
    }

    fn read_all(&self) -> Result<HashMap<String, MeshyTaskRecord>, MeshyError> {
        let bytes = std::fs::read(&self.path).map_err(io_error)?;
        if bytes.is_empty() {
            return Ok(HashMap::new());
        }
        serde_json::from_slice(&bytes).map_err(|error| MeshyError::Io {
            message: format!("task store is corrupt: {error}"),
        })
    }

    fn write_all(&self, records: &HashMap<String, MeshyTaskRecord>) -> Result<(), MeshyError> {
        let bytes = serde_json::to_vec_pretty(records).map_err(|error| MeshyError::Io {
            message: format!("cannot serialize task store: {error}"),
        })?;
        let temp = self.path.with_extension("tmp");
        std::fs::write(&temp, &bytes).map_err(io_error)?;
        std::fs::rename(&temp, &self.path).map_err(io_error)
    }
}

impl MeshyTaskStore for FileTaskStore {
    fn load(&self, task_key: &str) -> Result<Option<MeshyTaskRecord>, MeshyError> {
        let _guard = self.lock.lock().map_err(io_error)?;
        Ok(self.read_all()?.get(task_key).cloned())
    }

    fn save(&self, record: &MeshyTaskRecord) -> Result<(), MeshyError> {
        let _guard = self.lock.lock().map_err(io_error)?;
        let mut records = self.read_all()?;
        records.insert(record.task_key.clone(), record.clone());
        self.write_all(&records)
    }
}

fn io_error(error: impl std::fmt::Display) -> MeshyError {
    MeshyError::Io {
        message: error.to_string(),
    }
}

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_attention_keeps_no_id_when_submit_unknown() {
        let record = MeshyTaskRecord::new("key", "brief", "req", 1).needs_attention("timeout", 2);
        assert_eq!(record.state, MeshyTaskState::NeedsAttention);
        assert!(record.external_task_id.is_none());
        assert!(!record.can_resume());
    }

    #[test]
    fn accepted_record_resumes_by_id() {
        let record = MeshyTaskRecord::new("key", "brief", "req", 1).accepted("task_1", 2);
        assert_eq!(record.state, MeshyTaskState::Polling);
        assert!(record.can_resume());
        assert_eq!(record.submit_attempts, 1);
    }

    #[test]
    fn file_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("meshy-store-{}", now_ms()));
        let store = FileTaskStore::open(dir.join("tasks.json")).unwrap();
        let record = MeshyTaskRecord::new("k", "b", "r", 1).accepted("t", 2);
        store.save(&record).unwrap();
        assert_eq!(store.load("k").unwrap(), Some(record));
        std::fs::remove_dir_all(dir).ok();
    }
}
