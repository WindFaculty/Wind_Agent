//! MOD-MEM-001 · Session storage: append-only JSONL event log, rebuildable
//! SQLite index, audit log, content-addressed store and retention.
//!
//! # Disk layout (DES-G3-006)
//!
//! A profile root holds `sessions/<yyyy>/<session_id>.jsonl`,
//! `index/windagent.sqlite`, `audit/<yyyy-mm>.jsonl`,
//! `store/objects/<aa>/<sha256>`, `journal/<workspace_id>/`, `catalog/`,
//! `config/` and `logs/`. Workspace-local storage keeps only session logs
//! under `<workspace>/.windagent/`; index, audit and objects stay in AppData.
//!
//! # Event log (DES-G3-043, ADR-G3-003)
//!
//! Every session has one append-only JSONL file. A batch is written as one
//! `write_all` of zero or more event lines followed by one sync line, then
//! `sync_data`:
//!
//! ```json
//! {"v":1,"seq":1,"session_id":"s","type":"session_created","ts":0,"payload":{…}}
//! {"v":1,"type":"sync","session_id":"s","count":1,"last_seq":1,"ts":0}
//! ```
//!
//! A batch closes at 64 events or 250 ms after its first event, whichever
//! comes first. Reading stops at the last valid sync line and validates the
//! batch count, `last_seq` and `seq` monotonicity.
//!
//! Streaming text is stored as `item_delta` records. Consecutive `item_delta`
//! records of the same item inside one batch are coalesced into a single
//! record whose `seq`/`ts` are those of the last delta, so a crash loses at
//! most one batch of text and the next batch still continues the session seq.
//!
//! The projection understands these event types (payload fields in braces;
//! unknown types are kept as [`eventlog::StoredEvent::Raw`] and ignored by the
//! index):
//!
//! - `session_created{workspace_id, kind, parent_session_id?, title, model_ref}`
//! - `session_renamed{title}`
//! - `session_deleted{}`
//! - `turn_started{turn_id, parent_turn_id?, model_ref}`
//! - `turn_completed{turn_id, state, stop_reason?, error?}`
//! - `turn_state{turn_id, state}`
//! - `user_message{item_id, text_preview, content?}`
//! - `item_completed{item_id, kind, text_preview?, item?}`
//! - `item_delta{item_id, text, kind?}` (log only; the index keeps completed items)
//! - `tool_call{item_id, tool_call_id, tool, title, kind, args_preview}`
//! - `tool_call_update{tool_call_id, status, output_preview?, content_ref?}`
//! - `permission_requested{request_id, tool_call_id, category, summary, paths,
//!   command?, approval_token, expires}`
//! - `permission_resolved{request_id, decision, by}`
//! - `changeset_recorded{changeset_id, workspace_id, turn_id?, source, files}`
//! - `changeset_review{changeset_id, path?, hunk_id?, review_state}`
//! - `model_call_started{call_id, provider_id, model_id, protocol}`
//! - `model_call_finished{call_id, turn_id, provider_id, model_id, protocol,
//!   started, first_byte_ms?, ended, input_tokens?, output_tokens?,
//!   reasoning_tokens?, cache_read_tokens?, cache_write_tokens?, stop_reason?,
//!   error?}`
//! - `model_changed{model_ref}`
//! - `compaction_started{tokens_before}`
//! - `compaction{item_id, summary, covers_until_seq, tokens_before, tokens_after}`
//! - `todo_updated{items}`
//!
//! # Index
//!
//! [`index`] is a pure projection of the logs (schema version 1, WAL). One
//! dedicated thread owns the write connection; readers use separate read-only
//! connections. Rebuilds go to a temporary database and are swapped in.

pub mod budget;
pub mod eventlog;
pub mod index;
pub mod retention;

pub use budget::BudgetLedger;
pub use eventlog::{
    BatchWriter, Compaction, CompactionStarted, ContextBreakdown, ContextMeasure, EventRecord,
    ItemCompleted, ItemDelta, LogRead, ModelCallStarted, ModelChanged, PermissionRequested,
    PermissionResolved, RawEvent, SessionKind, StoredEvent, TodoUpdated, ToolCallRecorded,
    ToolCallUpdated, ToolMeasure, UserMessage, append_batch, coalesce_item_deltas, now_ms,
    read_log, repair_tail,
};
pub use index::{
    ChangeSetRow, IndexReader, IndexWriter, ItemRow, ModelCallRow, RebuildJob, RebuildProgress,
    SCHEMA_VERSION, SearchHit, SessionRow, TurnRow, UsageDetailRow, UsageRow, WorkspaceInfo,
    needs_rebuild, rebuild,
};
pub use retention::{DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_BYTES, GcReport, delete_session, gc};
pub use windagent_audit::{self as audit, AuditKind, AuditLog, AuditRecord, AuditSink};
pub use windagent_disk::{self as cas, self as paths};
pub use windagent_disk::{
    InvalidHash, ObjectMeta, ObjectStore, ProfileRoot, Sha256Hex, ensure_workspace_gitignore,
};

use std::fmt;

/// Errors raised by the storage layer. Messages never include secret material.
#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Sqlite(rusqlite::Error),
    InvalidBatch(String),
    InvalidHash(String),
    InvalidPath(String),
    SchemaVersion { found: u32, expected: u32 },
    WriterClosed,
    WriterFailed(String),
    Background(String),
    Join(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "i/o error: {error}"),
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::Sqlite(error) => write!(formatter, "sqlite error: {error}"),
            Self::InvalidBatch(reason) => write!(formatter, "invalid event batch: {reason}"),
            Self::InvalidHash(value) => write!(formatter, "invalid sha256 hash: {value}"),
            Self::InvalidPath(value) => write!(formatter, "invalid path: {value}"),
            Self::SchemaVersion { found, expected } => {
                write!(
                    formatter,
                    "index schema version {found}, expected {expected}"
                )
            }
            Self::WriterClosed => write!(formatter, "storage writer is closed"),
            Self::WriterFailed(reason) => write!(formatter, "storage writer failed: {reason}"),
            Self::Background(reason) => write!(formatter, "background task failed: {reason}"),
            Self::Join(reason) => write!(formatter, "worker thread failed: {reason}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

impl From<InvalidHash> for StoreError {
    fn from(InvalidHash(value): InvalidHash) -> Self {
        Self::InvalidHash(value)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}
