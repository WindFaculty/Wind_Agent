//! SQLite projection of the session event logs (DES-G3-043).
//!
//! One dedicated thread owns the write connection ([`IndexWriter`]); queries
//! use separate read-only connections ([`IndexReader`]) that never block on
//! the writer thanks to WAL. The database is a pure projection: it can be
//! rebuilt from the JSONL logs with [`rebuild`].

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use windagent_gateway_api::UsageGroupBy;
use windagent_types::{ChangeSetId, ItemId, ReviewNoteId, SessionId, TurnId, WorkspaceId};
use windagent_workspace_api::{ChangeSource, ReviewNote, ReviewNoteSide, StorageMode};

use windagent_session_api::log::{
    EventRecord, ModelCallAttempt, ModelCallCaller, ModelCallRouting, SessionCreated, StoredEvent,
    TurnCompleted, TurnStateChanged,
};

use crate::eventlog::read_log;
use crate::{Result, StoreError};

/// Index schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 6;
/// Oldest schema version that is migrated in place on open instead of rebuilt.
pub const MIN_MIGRATABLE_VERSION: u32 = 4;
/// Checkpoint the WAL after this long without writes.
pub const IDLE_CHECKPOINT: Duration = Duration::from_secs(60);

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    root TEXT NOT NULL,
    name TEXT NOT NULL,
    storage_mode TEXT NOT NULL,
    last_opened INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    parent_session_id TEXT,
    title TEXT NOT NULL,
    model_ref TEXT NOT NULL,
    status TEXT NOT NULL,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    last_seq INTEGER NOT NULL,
    log_path TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_workspace ON sessions(workspace_id, updated DESC);

CREATE TABLE IF NOT EXISTS turns (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    parent_turn_id TEXT,
    state TEXT NOT NULL,
    stop_reason TEXT,
    started INTEGER,
    ended INTEGER
);
CREATE INDEX IF NOT EXISTS turns_session ON turns(session_id, started);

CREATE TABLE IF NOT EXISTS items (
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    turn_id TEXT,
    item_id TEXT,
    type TEXT NOT NULL,
    ts INTEGER NOT NULL,
    text_preview TEXT,
    PRIMARY KEY (session_id, seq)
);
CREATE INDEX IF NOT EXISTS items_item ON items(session_id, item_id);

CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
    text_preview,
    content='items',
    content_rowid='rowid'
);
CREATE TRIGGER IF NOT EXISTS items_ai AFTER INSERT ON items BEGIN
    INSERT INTO items_fts(rowid, text_preview) VALUES (new.rowid, new.text_preview);
END;
CREATE TRIGGER IF NOT EXISTS items_ad AFTER DELETE ON items BEGIN
    INSERT INTO items_fts(items_fts, rowid, text_preview)
    VALUES ('delete', old.rowid, old.text_preview);
END;
CREATE TRIGGER IF NOT EXISTS items_au AFTER UPDATE ON items BEGIN
    INSERT INTO items_fts(items_fts, rowid, text_preview)
    VALUES ('delete', old.rowid, old.text_preview);
    INSERT INTO items_fts(rowid, text_preview) VALUES (new.rowid, new.text_preview);
END;

CREATE TABLE IF NOT EXISTS changesets (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    session_id TEXT,
    turn_id TEXT,
    source TEXT NOT NULL,
    state TEXT NOT NULL,
    review_state TEXT NOT NULL,
    created INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS changesets_workspace ON changesets(workspace_id, created DESC);
CREATE INDEX IF NOT EXISTS changesets_review ON changesets(review_state);

CREATE TABLE IF NOT EXISTS changeset_files (
    changeset_id TEXT NOT NULL,
    path TEXT NOT NULL,
    old_path TEXT,
    op TEXT NOT NULL,
    pre_hash TEXT,
    post_hash TEXT,
    added INTEGER NOT NULL DEFAULT 0,
    removed INTEGER NOT NULL DEFAULT 0,
    review_state TEXT NOT NULL,
    PRIMARY KEY (changeset_id, path)
);

CREATE TABLE IF NOT EXISTS review_notes (
    id TEXT PRIMARY KEY,
    changeset_id TEXT NOT NULL,
    path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    side TEXT NOT NULL,
    body TEXT NOT NULL,
    resolved INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    anchor_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS review_notes_changeset ON review_notes(changeset_id);

CREATE TABLE IF NOT EXISTS review_note_receipts (
    method TEXT NOT NULL,
    request_id TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    result_json TEXT NOT NULL,
    PRIMARY KEY (method, request_id)
);

CREATE TABLE IF NOT EXISTS model_calls (
    call_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    protocol TEXT NOT NULL,
    started INTEGER NOT NULL,
    first_byte_ms INTEGER,
    ended INTEGER,
    input_tokens INTEGER,
    output_tokens INTEGER,
    reasoning_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    error TEXT,
    error_code TEXT,
    source TEXT NOT NULL DEFAULT 'internal',
    caller TEXT,
    task_kind TEXT,
    routing TEXT,
    attempts TEXT
);
CREATE INDEX IF NOT EXISTS model_calls_session ON model_calls(session_id, started);
CREATE INDEX IF NOT EXISTS model_calls_started ON model_calls(started);
";

/// A workspace row from the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceInfo {
    pub id: WorkspaceId,
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    pub last_opened: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: SessionId,
    pub workspace_id: WorkspaceId,
    pub kind: String,
    pub parent_session_id: Option<SessionId>,
    pub title: String,
    pub model_ref: String,
    pub status: String,
    pub created: i64,
    pub updated: i64,
    pub last_seq: u64,
    pub log_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub id: TurnId,
    pub session_id: SessionId,
    pub parent_turn_id: Option<TurnId>,
    pub state: String,
    pub stop_reason: Option<String>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRow {
    pub session_id: SessionId,
    pub seq: u64,
    pub turn_id: Option<TurnId>,
    pub item_id: Option<ItemId>,
    pub kind: String,
    pub ts: i64,
    pub text_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub session_id: SessionId,
    pub seq: u64,
    pub item_id: Option<ItemId>,
    pub kind: String,
    pub text_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSetRow {
    pub id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub source: String,
    pub state: String,
    pub review_state: String,
    pub created: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub key: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_tokens: u64,
    pub calls: u64,
}

/// One day/provider/model bucket, used to compute `usage/summary` costs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageDetailRow {
    pub day: String,
    pub provider_id: String,
    pub model_id: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_tokens: u64,
    pub calls: u64,
}

/// One persisted row from `model_calls`, ordered newest-first for API call logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCallRow {
    pub call_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub protocol: String,
    pub started: i64,
    pub first_byte_ms: Option<u64>,
    pub ended: Option<i64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub error: Option<String>,
    /// Stable error name when the call kept one.
    pub error_code: Option<String>,
    pub source: String,
    pub caller: Option<ModelCallCaller>,
    pub task_kind: Option<String>,
    pub routing: Option<ModelCallRouting>,
    pub attempts: Vec<ModelCallAttempt>,
}

/// Filters of the usage call ledger page (`usage.call.list`).
#[derive(Debug, Clone, Default)]
pub struct ModelCallFilter {
    /// Start of the range, inclusive.
    pub from: i64,
    /// End of the range, exclusive.
    pub to: i64,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub session_id: Option<String>,
    /// `Some(true)` keeps successful calls only, `Some(false)` failed calls only.
    pub ok: Option<bool>,
    /// Keyset cursor: `(started, call_id)` of the last row of the previous page.
    pub cursor: Option<(i64, String)>,
    pub limit: usize,
}

/// One page of the usage call ledger, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCallPage {
    pub rows: Vec<ModelCallRow>,
    /// Matching calls in the whole range, not only this page.
    pub total: u64,
    /// Failed calls among them.
    pub errors: u64,
    /// More rows follow the last one of this page.
    pub has_more: bool,
}

/// One day/provider/model bucket of the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBreakdownRow {
    pub day: String,
    pub provider_id: String,
    pub model_id: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_tokens: u64,
    pub calls: u64,
    pub errors: u64,
}

/// One file in a change set, as stored by the projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSetFileRow {
    pub changeset_id: ChangeSetId,
    pub path: String,
    pub old_path: Option<String>,
    pub op: String,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
    pub review_state: String,
}

/// One stored idempotency receipt for a review-note action RPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewNoteReceiptRow {
    pub method: String,
    pub request_id: String,
    pub payload_hash: String,
    pub result_json: String,
}

fn review_note_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewNote> {
    let side: String = row.get(5)?;
    let anchor_json: String = row.get(10)?;
    let anchor = serde_json::from_str(&anchor_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(ReviewNote {
        id: ReviewNoteId::from(row.get::<_, String>(0)?),
        changeset_id: ChangeSetId::from(row.get::<_, String>(1)?),
        path: row.get(2)?,
        start_line: windagent_types::SafeU64::new(row.get::<_, i64>(3)?.max(0) as u64),
        end_line: windagent_types::SafeU64::new(row.get::<_, i64>(4)?.max(0) as u64),
        side: match side.as_str() {
            "old" => ReviewNoteSide::Old,
            _ => ReviewNoteSide::New,
        },
        body: row.get(6)?,
        resolved: row.get::<_, i64>(7)? != 0,
        created_ms: windagent_types::SafeU64::new(row.get::<_, i64>(8)?.max(0) as u64),
        updated_ms: windagent_types::SafeU64::new(row.get::<_, i64>(9)?.max(0) as u64),
        anchor,
    })
}

enum WriterCommand {
    Apply(PathBuf, Box<EventRecord>),
    InsertModelCall(Box<ModelCallRow>),
    UpsertWorkspace(WorkspaceInfo, Sender<Result<()>>),
    DeleteSession(SessionId, Sender<Result<Option<PathBuf>>>),
    Flush(Sender<Result<()>>),
    Checkpoint(Sender<Result<()>>),
    Close(Sender<Result<()>>),
}

/// Owns the single writable SQLite connection on a dedicated thread.
pub struct IndexWriter {
    tx: Sender<WriterCommand>,
    failure: Arc<Mutex<Option<String>>>,
    join: Option<JoinHandle<()>>,
}

impl IndexWriter {
    pub fn open(index_path: &Path) -> Result<Self> {
        if let Some(parent) = index_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = open_writer_connection(index_path)?;
        let (tx, rx) = mpsc::channel();
        let failure = Arc::new(Mutex::new(None));
        let task_failure = Arc::clone(&failure);
        let join = std::thread::Builder::new()
            .name("windagent-index-writer".to_string())
            .spawn(move || run_writer(conn, rx, task_failure))
            .map_err(|error| StoreError::Join(error.to_string()))?;
        Ok(Self {
            tx,
            failure,
            join: Some(join),
        })
    }

    /// Queues one `(log_path, event)` pair. Application is idempotent.
    pub fn submit(&self, log_path: &Path, record: EventRecord) -> Result<()> {
        self.check_failure()?;
        self.tx
            .send(WriterCommand::Apply(
                log_path.to_path_buf(),
                Box::new(record),
            ))
            .map_err(|_| self.closed_error())
    }

    /// Queues one model call row that has no session log (host probes and
    /// catalogue refreshes). A row with the same id is ignored.
    pub fn insert_model_call(&self, row: ModelCallRow) -> Result<()> {
        self.check_failure()?;
        self.tx
            .send(WriterCommand::InsertModelCall(Box::new(row)))
            .map_err(|_| self.closed_error())
    }

    pub fn upsert_workspace(&self, workspace: WorkspaceInfo) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = mpsc::channel();
        self.tx
            .send(WriterCommand::UpsertWorkspace(workspace, ack))
            .map_err(|_| self.closed_error())?;
        received.recv().map_err(|_| self.closed_error())?
    }

    /// Deletes a session's index rows and returns its log path (if known).
    pub fn delete_session(&self, session_id: &SessionId) -> Result<Option<PathBuf>> {
        self.check_failure()?;
        let (ack, received) = mpsc::channel();
        self.tx
            .send(WriterCommand::DeleteSession(session_id.clone(), ack))
            .map_err(|_| self.closed_error())?;
        received.recv().map_err(|_| self.closed_error())?
    }

    /// Blocks until every queued event has been applied.
    pub fn flush(&self) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = mpsc::channel();
        self.tx
            .send(WriterCommand::Flush(ack))
            .map_err(|_| self.closed_error())?;
        received.recv().map_err(|_| self.closed_error())?
    }

    /// Flushes the WAL into the main database file.
    pub fn checkpoint(&self) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = mpsc::channel();
        self.tx
            .send(WriterCommand::Checkpoint(ack))
            .map_err(|_| self.closed_error())?;
        received.recv().map_err(|_| self.closed_error())?
    }

    /// Flushes, checkpoints the WAL and stops the writer thread.
    pub fn close(mut self) -> Result<()> {
        let (ack, received) = mpsc::channel();
        if self.tx.send(WriterCommand::Close(ack)).is_err() {
            return Err(self.closed_error());
        }
        let result = received.recv().map_err(|_| self.closed_error())?;
        if let Some(join) = self.join.take() {
            join.join()
                .map_err(|_| StoreError::Join("index writer thread panicked".to_string()))?;
        }
        result
    }

    fn check_failure(&self) -> Result<()> {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => Err(StoreError::WriterFailed(reason.clone())),
                None => Ok(()),
            },
            Err(_) => Err(StoreError::WriterFailed(
                "index writer state is poisoned".to_string(),
            )),
        }
    }

    fn closed_error(&self) -> StoreError {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => StoreError::WriterFailed(reason.clone()),
                None => StoreError::WriterClosed,
            },
            Err(_) => StoreError::WriterClosed,
        }
    }
}

fn open_writer_connection(index_path: &Path) -> Result<Connection> {
    let conn = Connection::open(index_path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Background(format!(
            "SQLite did not enter WAL mode (got {mode})"
        )));
    }
    conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 {
        create_schema(&conn)?;
    } else if version != i64::from(SCHEMA_VERSION) {
        let found = u32::try_from(version).unwrap_or(0);
        if (MIN_MIGRATABLE_VERSION..SCHEMA_VERSION).contains(&found) {
            migrate_schema(&conn, found)?;
        } else {
            return Err(StoreError::SchemaVersion {
                found,
                expected: SCHEMA_VERSION,
            });
        }
    }
    Ok(conn)
}

fn create_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

/// Adds columns introduced after schema 4 in place; additive and idempotent.
fn migrate_schema(conn: &Connection, from: u32) -> Result<()> {
    if from < 6 {
        let mut stmt = conn.prepare("PRAGMA table_info(model_calls)")?;
        let existing: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for (name, ddl) in [
            ("caller", "caller TEXT"),
            ("task_kind", "task_kind TEXT"),
            ("routing", "routing TEXT"),
            ("attempts", "attempts TEXT"),
            ("error_code", "error_code TEXT"),
        ] {
            if !existing.iter().any(|column| column == name) {
                conn.execute(&format!("ALTER TABLE model_calls ADD COLUMN {ddl}"), [])?;
            }
        }
    }
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

fn run_writer(
    mut conn: Connection,
    rx: Receiver<WriterCommand>,
    failure: Arc<Mutex<Option<String>>>,
) {
    loop {
        let first = match rx.recv_timeout(IDLE_CHECKPOINT) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                let _ = checkpoint(&conn);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = checkpoint(&conn);
                return;
            }
        };
        let mut commands = vec![first];
        while let Ok(command) = rx.try_recv() {
            commands.push(command);
        }

        let mut applies: Vec<(PathBuf, Box<EventRecord>)> = Vec::new();
        let mut controls: Vec<WriterCommand> = Vec::new();
        for command in commands {
            match command {
                WriterCommand::Apply(path, record) => applies.push((path, record)),
                other => controls.push(other),
            }
        }

        if !applies.is_empty()
            && let Err(error) = apply_all(&mut conn, &applies)
        {
            let message = error.to_string();
            set_failure_message(&failure, message.clone());
            for control in controls {
                reject(control, &message);
            }
            return;
        }

        for control in controls {
            match control {
                WriterCommand::Apply(_, _) => {}
                WriterCommand::InsertModelCall(row) => {
                    if let Err(error) = insert_model_call_row(&conn, &row) {
                        set_failure_message(&failure, error.to_string());
                    }
                }
                WriterCommand::UpsertWorkspace(workspace, ack) => {
                    let _ = ack.send(upsert_workspace(&conn, &workspace));
                }
                WriterCommand::DeleteSession(session_id, ack) => {
                    let _ = ack.send(delete_session_rows(&conn, &session_id));
                }
                WriterCommand::Flush(ack) => {
                    let _ = ack.send(Ok(()));
                }
                WriterCommand::Checkpoint(ack) => {
                    let _ = ack.send(checkpoint(&conn));
                }
                WriterCommand::Close(ack) => {
                    let result = checkpoint(&conn);
                    let _ = ack.send(result);
                    return;
                }
            }
        }
    }
}

fn set_failure_message(failure: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = failure.lock() {
        *slot = Some(message);
    }
}

fn reject(command: WriterCommand, message: &str) {
    match command {
        WriterCommand::Apply(_, _) | WriterCommand::InsertModelCall(_) => {}
        WriterCommand::UpsertWorkspace(_, ack) => {
            let _ = ack.send(Err(StoreError::Background(message.to_string())));
        }
        WriterCommand::DeleteSession(_, ack) => {
            let _ = ack.send(Err(StoreError::Background(message.to_string())));
        }
        WriterCommand::Flush(ack) | WriterCommand::Close(ack) => {
            let _ = ack.send(Err(StoreError::Background(message.to_string())));
        }
        WriterCommand::Checkpoint(ack) => {
            let _ = ack.send(Err(StoreError::Background(message.to_string())));
        }
    }
}

fn checkpoint(conn: &Connection) -> Result<()> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

fn insert_model_call_row(conn: &Connection, row: &ModelCallRow) -> Result<()> {
    let caller_json = row
        .caller
        .as_ref()
        .and_then(|caller| serde_json::to_string(caller).ok());
    let routing_json = row
        .routing
        .as_ref()
        .and_then(|routing| serde_json::to_string(routing).ok());
    let attempts_json = (!row.attempts.is_empty())
        .then(|| serde_json::to_string(&row.attempts).ok())
        .flatten();
    conn.execute(
        "INSERT OR IGNORE INTO model_calls \
         (call_id, session_id, turn_id, provider_id, model_id, protocol, started, \
          first_byte_ms, ended, input_tokens, output_tokens, reasoning_tokens, \
          cache_read_tokens, cache_write_tokens, error, error_code, source, caller, \
          task_kind, routing, attempts) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
          ?17, ?18, ?19, ?20, ?21)",
        params![
            row.call_id,
            row.session_id,
            row.turn_id,
            row.provider_id,
            row.model_id,
            row.protocol,
            row.started,
            to_i64_opt(row.first_byte_ms),
            row.ended,
            to_i64_opt(row.input_tokens),
            to_i64_opt(row.output_tokens),
            to_i64_opt(row.reasoning_tokens),
            to_i64_opt(row.cache_read_tokens),
            to_i64_opt(row.cache_write_tokens),
            row.error,
            row.error_code,
            row.source,
            caller_json,
            row.task_kind,
            routing_json,
            attempts_json,
        ],
    )?;
    Ok(())
}

fn apply_all(conn: &mut Connection, applies: &[(PathBuf, Box<EventRecord>)]) -> Result<()> {
    let transaction = conn.transaction()?;
    for (log_path, record) in applies {
        apply_record(&transaction, log_path, record)?;
    }
    transaction.commit()?;
    Ok(())
}

fn apply_record(conn: &Connection, log_path: &Path, record: &EventRecord) -> Result<()> {
    let session_id = record.session_id.as_str();
    let last_seq: Option<i64> = conn
        .query_row(
            "SELECT last_seq FROM sessions WHERE id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(last_seq) = last_seq {
        let last_seq = u64::try_from(last_seq).unwrap_or(0);
        if record.seq <= last_seq {
            return Ok(());
        }
    }

    let seq = to_i64(record.seq, "event seq")?;
    let ts = record.ts;
    let log_path = log_path.to_string_lossy();

    match &record.event {
        StoredEvent::SessionCreated(payload) => {
            insert_session(conn, record, payload, &log_path, seq)?;
            return Ok(());
        }
        StoredEvent::SessionDeleted(_) => {
            delete_session_rows(conn, &record.session_id)?;
            return Ok(());
        }
        StoredEvent::SessionRenamed(payload) => {
            conn.execute(
                "UPDATE sessions SET title = ?2 WHERE id = ?1",
                params![session_id, payload.title],
            )?;
        }
        StoredEvent::TurnStarted(payload) => {
            conn.execute(
                "INSERT INTO turns (id, session_id, parent_turn_id, state, stop_reason, started, ended) \
                 VALUES (?1, ?2, ?3, 'running', NULL, ?4, NULL) \
                 ON CONFLICT(id) DO UPDATE SET parent_turn_id = excluded.parent_turn_id, \
                 state = 'running', started = COALESCE(turns.started, excluded.started)",
                params![
                    payload.turn_id.as_str(),
                    session_id,
                    payload.parent_turn_id.as_ref().map(TurnId::as_str),
                    ts
                ],
            )?;
        }
        StoredEvent::TurnState(payload) => {
            upsert_turn_state(conn, session_id, payload, ts)?;
        }
        StoredEvent::TurnCompleted(payload) => {
            update_turn_completed(conn, session_id, payload, ts)?;
        }
        StoredEvent::UserMessage(payload) => {
            let kind = if payload.system.unwrap_or(false) {
                "system_note"
            } else {
                "user_message"
            };
            conn.execute(
                "INSERT OR IGNORE INTO items \
                 (session_id, seq, turn_id, item_id, type, ts, text_preview) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    session_id,
                    seq,
                    record.turn_id.as_ref().map(TurnId::as_str),
                    payload.item_id.as_str(),
                    kind,
                    ts,
                    payload.text_preview
                ],
            )?;
        }
        StoredEvent::ItemCompleted(payload) => {
            conn.execute(
                "INSERT OR IGNORE INTO items \
                 (session_id, seq, turn_id, item_id, type, ts, text_preview) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    session_id,
                    seq,
                    record.turn_id.as_ref().map(TurnId::as_str),
                    payload.item_id.as_str(),
                    payload.kind,
                    ts,
                    payload.text_preview
                ],
            )?;
        }
        StoredEvent::ChangeSetRecorded(payload) => {
            conn.execute(
                "INSERT OR IGNORE INTO changesets \
                 (id, workspace_id, session_id, turn_id, source, state, review_state, created) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'applied', 'unreviewed', ?6)",
                params![
                    payload.changeset_id.as_str(),
                    payload.workspace_id.as_str(),
                    session_id,
                    payload
                        .turn_id
                        .as_ref()
                        .or(record.turn_id.as_ref())
                        .map(TurnId::as_str),
                    change_source_str(payload.source),
                    ts
                ],
            )?;
            for file in &payload.files {
                conn.execute(
                    "INSERT OR IGNORE INTO changeset_files \
                     (changeset_id, path, old_path, op, pre_hash, post_hash, added, removed, \
                      review_state) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'unreviewed')",
                    params![
                        payload.changeset_id.as_str(),
                        file.path,
                        file.old_path,
                        file.op,
                        file.pre_hash,
                        file.post_hash,
                        to_i64(file.added, "added lines")?,
                        to_i64(file.removed, "removed lines")?
                    ],
                )?;
            }
        }
        StoredEvent::ChangeSetReview(payload) => {
            conn.execute(
                "UPDATE changesets SET review_state = ?2 WHERE id = ?1",
                params![payload.changeset_id.as_str(), payload.review_state],
            )?;
            if let Some(path) = &payload.path {
                conn.execute(
                    "UPDATE changeset_files SET review_state = ?3 \
                     WHERE changeset_id = ?1 AND path = ?2",
                    params![payload.changeset_id.as_str(), path, payload.review_state],
                )?;
            }
        }
        StoredEvent::ReviewNote(payload) => {
            if payload.deleted {
                conn.execute(
                    "DELETE FROM review_notes WHERE id = ?1",
                    params![payload.note.id.as_str()],
                )?;
            } else {
                let side = match payload.note.side {
                    ReviewNoteSide::New => "new",
                    ReviewNoteSide::Old => "old",
                };
                let anchor_json = serde_json::to_string(&payload.note.anchor)?;
                conn.execute(
                    "INSERT OR REPLACE INTO review_notes \
                     (id, changeset_id, path, start_line, end_line, side, body, resolved, \
                      created_ms, updated_ms, anchor_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        payload.note.id.as_str(),
                        payload.note.changeset_id.as_str(),
                        payload.note.path,
                        to_i64(payload.note.start_line.get(), "review note start_line")?,
                        to_i64(payload.note.end_line.get(), "review note end_line")?,
                        side,
                        payload.note.body,
                        i64::from(payload.note.resolved),
                        to_i64(payload.note.created_ms.get(), "review note created_ms")?,
                        to_i64(payload.note.updated_ms.get(), "review note updated_ms")?,
                        anchor_json,
                    ],
                )?;
            }
            if let Some(receipt) = &payload.receipt {
                conn.execute(
                    "INSERT OR REPLACE INTO review_note_receipts \
                     (method, request_id, payload_hash, result_json) \
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        receipt.method,
                        receipt.request_id,
                        receipt.payload_hash,
                        receipt.result_json,
                    ],
                )?;
            }
        }
        StoredEvent::ModelCallFinished(payload) => {
            let caller_json = payload
                .caller
                .as_ref()
                .and_then(|caller| serde_json::to_string(caller).ok());
            let routing_json = payload
                .routing
                .as_ref()
                .and_then(|routing| serde_json::to_string(routing).ok());
            let attempts_json = (!payload.attempts.is_empty())
                .then(|| serde_json::to_string(&payload.attempts).ok())
                .flatten();
            conn.execute(
                "INSERT OR IGNORE INTO model_calls \
                 (call_id, session_id, turn_id, provider_id, model_id, protocol, started, \
                  first_byte_ms, ended, input_tokens, output_tokens, reasoning_tokens, \
                  cache_read_tokens, cache_write_tokens, error, error_code, source, caller, \
                  task_kind, routing, attempts) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                  ?17, ?18, ?19, ?20, ?21)",
                params![
                    payload.call_id.as_str(),
                    session_id,
                    payload.turn_id.as_str(),
                    payload.provider_id.as_str(),
                    payload.model_id.as_str(),
                    protocol_str(payload.protocol),
                    payload.started,
                    to_i64_opt(payload.first_byte_ms),
                    payload.ended,
                    to_i64_opt(payload.input_tokens),
                    to_i64_opt(payload.output_tokens),
                    to_i64_opt(payload.reasoning_tokens),
                    to_i64_opt(payload.cache_read_tokens),
                    to_i64_opt(payload.cache_write_tokens),
                    payload.error,
                    payload.error_code,
                    payload.source.as_deref().unwrap_or("internal"),
                    caller_json,
                    payload.task_kind,
                    routing_json,
                    attempts_json,
                ],
            )?;
        }
        StoredEvent::ItemDelta(_)
        | StoredEvent::ToolCall(_)
        | StoredEvent::ToolCallUpdate(_)
        | StoredEvent::PermissionRequested(_)
        | StoredEvent::PermissionResolved(_)
        | StoredEvent::ModelCallStarted(_)
        | StoredEvent::ContextBreakdown(_)
        | StoredEvent::ModelChanged(_)
        | StoredEvent::CompactionStarted(_)
        | StoredEvent::Compaction(_)
        | StoredEvent::TodoUpdated(_)
        | StoredEvent::SafetyVerdict(_)
        | StoredEvent::RoutingDecided(_)
        | StoredEvent::BrowserStep(_)
        | StoredEvent::ModeChanged(_)
        | StoredEvent::PlanProposed(_)
        | StoredEvent::PlanExecuted(_)
        | StoredEvent::SpecUpdated(_)
        | StoredEvent::SkillActivated(_)
        | StoredEvent::HookRan(_)
        | StoredEvent::MemoryUpdated(_)
        | StoredEvent::CheckpointCreated(_)
        | StoredEvent::Rewound(_)
        | StoredEvent::Raw(_) => {}
    }

    conn.execute(
        "UPDATE sessions SET updated = MAX(updated, ?2), last_seq = MAX(last_seq, ?3), \
         log_path = ?4 WHERE id = ?1",
        params![session_id, ts, seq, log_path],
    )?;
    Ok(())
}

fn insert_session(
    conn: &Connection,
    record: &EventRecord,
    payload: &SessionCreated,
    log_path: &str,
    seq: i64,
) -> Result<()> {
    let model_ref = format!(
        "{}/{}",
        payload.model_ref.provider_id, payload.model_ref.model_id
    );
    conn.execute(
        "INSERT INTO sessions \
         (id, workspace_id, kind, parent_session_id, title, model_ref, status, created, updated, \
          last_seq, log_path) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?7, ?8, ?9) \
         ON CONFLICT(id) DO UPDATE SET \
             workspace_id = excluded.workspace_id, \
             kind = excluded.kind, \
             parent_session_id = excluded.parent_session_id, \
             title = excluded.title, \
             model_ref = excluded.model_ref, \
             created = MIN(sessions.created, excluded.created), \
             updated = MAX(sessions.updated, excluded.updated), \
             last_seq = MAX(sessions.last_seq, excluded.last_seq), \
             log_path = excluded.log_path",
        params![
            record.session_id.as_str(),
            payload.workspace_id.as_str(),
            payload.kind.as_str(),
            payload.parent_session_id.as_ref().map(SessionId::as_str),
            payload.title,
            model_ref,
            record.ts,
            seq,
            log_path
        ],
    )?;
    Ok(())
}

fn upsert_turn_state(
    conn: &Connection,
    session_id: &str,
    payload: &TurnStateChanged,
    ts: i64,
) -> Result<()> {
    let updated = conn.execute(
        "UPDATE turns SET state = ?2 WHERE id = ?1",
        params![payload.turn_id.as_str(), turn_state_str(payload.state)],
    )?;
    if updated == 0 {
        conn.execute(
            "INSERT OR IGNORE INTO turns \
             (id, session_id, parent_turn_id, state, stop_reason, started, ended) \
             VALUES (?1, ?2, NULL, ?3, NULL, ?4, NULL)",
            params![
                payload.turn_id.as_str(),
                session_id,
                turn_state_str(payload.state),
                ts
            ],
        )?;
    }
    Ok(())
}

fn update_turn_completed(
    conn: &Connection,
    session_id: &str,
    payload: &TurnCompleted,
    ts: i64,
) -> Result<()> {
    let updated = conn.execute(
        "UPDATE turns SET state = ?2, stop_reason = ?3, ended = ?4 WHERE id = ?1",
        params![
            payload.turn_id.as_str(),
            turn_state_str(payload.state),
            payload.stop_reason,
            ts
        ],
    )?;
    if updated == 0 {
        conn.execute(
            "INSERT OR IGNORE INTO turns \
             (id, session_id, parent_turn_id, state, stop_reason, started, ended) \
             VALUES (?1, ?2, NULL, ?3, ?4, NULL, ?5)",
            params![
                payload.turn_id.as_str(),
                session_id,
                turn_state_str(payload.state),
                payload.stop_reason,
                ts
            ],
        )?;
    }
    Ok(())
}

fn delete_session_rows(conn: &Connection, session_id: &SessionId) -> Result<Option<PathBuf>> {
    let log_path: Option<String> = conn
        .query_row(
            "SELECT log_path FROM sessions WHERE id = ?1",
            [session_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    conn.execute(
        "DELETE FROM review_notes WHERE changeset_id IN \
         (SELECT id FROM changesets WHERE session_id = ?1)",
        [session_id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM changeset_files WHERE changeset_id IN \
         (SELECT id FROM changesets WHERE session_id = ?1)",
        [session_id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM changesets WHERE session_id = ?1",
        [session_id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM items WHERE session_id = ?1",
        [session_id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM turns WHERE session_id = ?1",
        [session_id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM model_calls WHERE session_id = ?1",
        [session_id.as_str()],
    )?;
    conn.execute("DELETE FROM sessions WHERE id = ?1", [session_id.as_str()])?;
    Ok(log_path.map(PathBuf::from))
}

fn upsert_workspace(conn: &Connection, workspace: &WorkspaceInfo) -> Result<()> {
    conn.execute(
        "INSERT INTO workspaces (id, root, name, storage_mode, last_opened) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(id) DO UPDATE SET root = excluded.root, name = excluded.name, \
         storage_mode = excluded.storage_mode, last_opened = excluded.last_opened",
        params![
            workspace.id.as_str(),
            workspace.root,
            workspace.name,
            storage_mode_str(workspace.storage_mode),
            workspace.last_opened
        ],
    )?;
    Ok(())
}

fn storage_mode_str(mode: StorageMode) -> &'static str {
    match mode {
        StorageMode::AppData => "app_data",
        StorageMode::Workspace => "workspace",
    }
}

fn storage_mode_from_str(value: &str) -> StorageMode {
    if value == "workspace" {
        StorageMode::Workspace
    } else {
        StorageMode::AppData
    }
}

fn change_source_str(source: ChangeSource) -> &'static str {
    match source {
        ChangeSource::Agent => "agent",
        ChangeSource::Subagent => "subagent",
        ChangeSource::ExternalAgent => "external_agent",
        ChangeSource::User => "user",
        ChangeSource::Revert => "revert",
    }
}

fn turn_state_str(state: windagent_session_api::TurnState) -> &'static str {
    use windagent_session_api::TurnState;
    match state {
        TurnState::Queued => "queued",
        TurnState::Running => "running",
        TurnState::CancelRequested => "cancel_requested",
        TurnState::CancelAcknowledged => "cancel_acknowledged",
        TurnState::Cancelled => "cancelled",
        TurnState::Completed => "completed",
        TurnState::Failed => "failed",
        TurnState::Interrupted => "interrupted",
        TurnState::FailedCleanup => "failed_cleanup",
    }
}

fn protocol_str(protocol: windagent_gateway_api::Protocol) -> &'static str {
    use windagent_gateway_api::Protocol;
    match protocol {
        Protocol::OpenaiChat => "openai_chat",
        Protocol::OpenaiResponses => "openai_responses",
        Protocol::AnthropicMessages => "anthropic_messages",
        Protocol::GeminiGenerateContent => "gemini_generate_content",
        Protocol::GeminiLive => "gemini_live",
        Protocol::GeminiDecisions => "gemini_decisions",
        Protocol::Ollama => "ollama",
    }
}

fn to_i64(value: u64, what: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| StoreError::InvalidBatch(format!("{what} exceeds SQLite INTEGER")))
}

fn to_i64_opt(value: Option<u64>) -> Option<i64> {
    value.and_then(|value| i64::try_from(value).ok())
}

/// Read-only index connection. Queries never take the writer's lock; WAL
/// readers keep working while the writer appends.
pub struct IndexReader {
    conn: Connection,
}

impl IndexReader {
    pub fn open(index_path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(index_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::ZERO)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != i64::from(SCHEMA_VERSION) {
            return Err(StoreError::SchemaVersion {
                found: u32::try_from(version).unwrap_or(0),
                expected: SCHEMA_VERSION,
            });
        }
        Ok(Self { conn })
    }

    pub fn sessions(&self, workspace_id: &WorkspaceId) -> Result<Vec<SessionRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, workspace_id, kind, parent_session_id, title, model_ref, status, \
             created, updated, last_seq, log_path FROM sessions \
             WHERE workspace_id = ?1 ORDER BY updated DESC, id",
        )?;
        let rows = statement.query_map([workspace_id.as_str()], session_from_row)?;
        collect(rows)
    }

    /// Sessions of one workspace whose item previews match an FTS query.
    pub fn sessions_matching(
        &self,
        workspace_id: &WorkspaceId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionRow>> {
        let fts = fts_query(query);
        if fts.is_empty() {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT s.id, s.workspace_id, s.kind, s.parent_session_id, s.title, \
             s.model_ref, s.status, s.created, s.updated, s.last_seq, s.log_path \
             FROM items_fts JOIN items AS i ON i.rowid = items_fts.rowid \
             JOIN sessions AS s ON s.id = i.session_id \
             WHERE items_fts MATCH ?1 AND s.workspace_id = ?2 \
             ORDER BY s.updated DESC, s.id LIMIT ?3",
        )?;
        let rows =
            statement.query_map(params![fts, workspace_id.as_str(), limit], session_from_row)?;
        collect(rows)
    }

    pub fn session(&self, session_id: &SessionId) -> Result<Option<SessionRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, workspace_id, kind, parent_session_id, title, model_ref, status, \
                 created, updated, last_seq, log_path FROM sessions WHERE id = ?1",
                [session_id.as_str()],
                session_from_row,
            )
            .optional()?)
    }

    pub fn turns(&self, session_id: &SessionId) -> Result<Vec<TurnRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, session_id, parent_turn_id, state, stop_reason, started, ended \
             FROM turns WHERE session_id = ?1 ORDER BY started, id",
        )?;
        let rows = statement.query_map([session_id.as_str()], |row| {
            Ok(TurnRow {
                id: TurnId::from(row.get::<_, String>(0)?),
                session_id: SessionId::from(row.get::<_, String>(1)?),
                parent_turn_id: row.get::<_, Option<String>>(2)?.map(TurnId::from),
                state: row.get(3)?,
                stop_reason: row.get(4)?,
                started: row.get(5)?,
                ended: row.get(6)?,
            })
        })?;
        collect(rows)
    }

    pub fn items(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<ItemRow>> {
        let after = to_i64(after_seq, "after_seq")?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare(
            "SELECT session_id, seq, turn_id, item_id, type, ts, text_preview \
             FROM items WHERE session_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        )?;
        let rows = statement.query_map(params![session_id.as_str(), after, limit], |row| {
            Ok(ItemRow {
                session_id: SessionId::from(row.get::<_, String>(0)?),
                seq: row.get::<_, i64>(1)?.max(0) as u64,
                turn_id: row.get::<_, Option<String>>(2)?.map(TurnId::from),
                item_id: row.get::<_, Option<String>>(3)?.map(ItemId::from),
                kind: row.get(4)?,
                ts: row.get(5)?,
                text_preview: row.get(6)?,
            })
        })?;
        collect(rows)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let fts = fts_query(query);
        if fts.is_empty() {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare(
            "SELECT i.session_id, i.seq, i.item_id, i.type, i.text_preview \
             FROM items_fts JOIN items AS i ON i.rowid = items_fts.rowid \
             WHERE items_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        let rows = statement.query_map(params![fts, limit], |row| {
            Ok(SearchHit {
                session_id: SessionId::from(row.get::<_, String>(0)?),
                seq: row.get::<_, i64>(1)?.max(0) as u64,
                item_id: row.get::<_, Option<String>>(2)?.map(ItemId::from),
                kind: row.get(3)?,
                text_preview: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            })
        })?;
        collect(rows)
    }

    pub fn changesets_by_state(&self, review_state: &str) -> Result<Vec<ChangeSetRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, workspace_id, session_id, turn_id, source, state, review_state, created \
             FROM changesets WHERE review_state = ?1 ORDER BY created DESC, id",
        )?;
        let rows = statement.query_map([review_state], change_set_from_row)?;
        collect(rows)
    }

    pub fn changeset(&self, changeset_id: &ChangeSetId) -> Result<Option<ChangeSetRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, workspace_id, session_id, turn_id, source, state, review_state, created \
                 FROM changesets WHERE id = ?1",
                [changeset_id.as_str()],
                change_set_from_row,
            )
            .optional()?)
    }

    pub fn changesets_for_turn(&self, turn_id: &TurnId) -> Result<Vec<ChangeSetRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, workspace_id, session_id, turn_id, source, state, review_state, created \
             FROM changesets WHERE turn_id = ?1 ORDER BY created DESC, id",
        )?;
        let rows = statement.query_map([turn_id.as_str()], change_set_from_row)?;
        collect(rows)
    }

    pub fn changesets_for_workspace(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<Vec<ChangeSetRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, workspace_id, session_id, turn_id, source, state, review_state, created \
             FROM changesets WHERE workspace_id = ?1 ORDER BY created, id",
        )?;
        let rows = statement.query_map([workspace_id.as_str()], change_set_from_row)?;
        collect(rows)
    }

    pub fn changeset_files(&self, changeset_id: &ChangeSetId) -> Result<Vec<ChangeSetFileRow>> {
        let mut statement = self.conn.prepare(
            "SELECT changeset_id, path, old_path, op, pre_hash, post_hash, added, removed, \
             review_state FROM changeset_files WHERE changeset_id = ?1 ORDER BY path",
        )?;
        let rows = statement.query_map([changeset_id.as_str()], |row| {
            Ok(ChangeSetFileRow {
                changeset_id: ChangeSetId::from(row.get::<_, String>(0)?),
                path: row.get(1)?,
                old_path: row.get(2)?,
                op: row.get(3)?,
                pre_hash: row.get(4)?,
                post_hash: row.get(5)?,
                added: row.get::<_, i64>(6)?.max(0) as u64,
                removed: row.get::<_, i64>(7)?.max(0) as u64,
                review_state: row.get(8)?,
            })
        })?;
        collect(rows)
    }

    pub fn review_notes(&self, changeset_id: &ChangeSetId) -> Result<Vec<ReviewNote>> {
        let mut statement = self.conn.prepare(
            "SELECT id, changeset_id, path, start_line, end_line, side, body, resolved, \
             created_ms, updated_ms, anchor_json \
             FROM review_notes WHERE changeset_id = ?1 \
             ORDER BY path, start_line, end_line, id",
        )?;
        let rows = statement.query_map([changeset_id.as_str()], review_note_from_row)?;
        collect(rows)
    }

    pub fn review_note(&self, id: &ReviewNoteId) -> Result<Option<ReviewNote>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, changeset_id, path, start_line, end_line, side, body, resolved, \
                 created_ms, updated_ms, anchor_json \
                 FROM review_notes WHERE id = ?1",
                [id.as_str()],
                review_note_from_row,
            )
            .optional()?)
    }

    pub fn review_note_receipt(
        &self,
        method: &str,
        request_id: &str,
    ) -> Result<Option<ReviewNoteReceiptRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT method, request_id, payload_hash, result_json \
                 FROM review_note_receipts WHERE method = ?1 AND request_id = ?2",
                params![method, request_id],
                |row| {
                    Ok(ReviewNoteReceiptRow {
                        method: row.get(0)?,
                        request_id: row.get(1)?,
                        payload_hash: row.get(2)?,
                        result_json: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn usage_summary(
        &self,
        from: i64,
        to: i64,
        group_by: UsageGroupBy,
    ) -> Result<Vec<UsageRow>> {
        let key_expression = match group_by {
            UsageGroupBy::Day => "strftime('%Y-%m-%d', started / 1000, 'unixepoch')",
            UsageGroupBy::Provider => "provider_id",
            UsageGroupBy::Model => "provider_id || '/' || model_id",
        };
        let sql = format!(
            "SELECT {key_expression} AS key, \
             COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), \
             COALESCE(SUM(reasoning_tokens), 0), \
             COALESCE(SUM(cache_read_tokens), 0) + COALESCE(SUM(cache_write_tokens), 0), \
             COUNT(*) \
             FROM model_calls WHERE started >= ?1 AND started < ?2 GROUP BY key ORDER BY key"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(params![from, to], |row| {
            Ok(UsageRow {
                key: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                input_tokens: row.get::<_, i64>(1)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(2)?.max(0) as u64,
                reasoning_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                cache_tokens: row.get::<_, i64>(4)?.max(0) as u64,
                calls: row.get::<_, i64>(5)?.max(0) as u64,
            })
        })?;
        collect(rows)
    }

    /// Per day/provider/model usage so the host can price each bucket.
    pub fn usage_cost_rows(&self, from: i64, to: i64) -> Result<Vec<UsageDetailRow>> {
        let sql = "SELECT strftime('%Y-%m-%d', started / 1000, 'unixepoch'), \
             provider_id, model_id, \
             COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), \
             COALESCE(SUM(reasoning_tokens), 0), \
             COALESCE(SUM(cache_read_tokens), 0) + COALESCE(SUM(cache_write_tokens), 0), \
             COUNT(*) \
             FROM model_calls WHERE started >= ?1 AND started < ?2 \
             GROUP BY 1, provider_id, model_id ORDER BY 1, provider_id, model_id";
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map(params![from, to], |row| {
            Ok(UsageDetailRow {
                day: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                provider_id: row.get(1)?,
                model_id: row.get(2)?,
                input_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(4)?.max(0) as u64,
                reasoning_tokens: row.get::<_, i64>(5)?.max(0) as u64,
                cache_tokens: row.get::<_, i64>(6)?.max(0) as u64,
                calls: row.get::<_, i64>(7)?.max(0) as u64,
            })
        })?;
        collect(rows)
    }

    /// Recent rows from `model_calls` in `[from, to)`, optionally filtered by
    /// `provider_id` and `only_errors`, ordered newest-first.
    pub fn model_calls(
        &self,
        from: i64,
        to: i64,
        provider_id: Option<&str>,
        only_errors: bool,
        limit: usize,
    ) -> Result<(Vec<ModelCallRow>, u64, u64)> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let (total, error_count): (i64, i64) = match provider_id {
            Some(provider) => self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(CASE WHEN error IS NOT NULL AND error != '' THEN 1 ELSE 0 END), 0) \
                 FROM model_calls WHERE started >= ?1 AND started < ?2 AND provider_id = ?3",
                params![from, to, provider],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?,
            None => self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(CASE WHEN error IS NOT NULL AND error != '' THEN 1 ELSE 0 END), 0) \
                 FROM model_calls WHERE started >= ?1 AND started < ?2",
                params![from, to],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?,
        };
        let error_filter = if only_errors {
            " AND error IS NOT NULL AND error != ''"
        } else {
            ""
        };
        let rows = match provider_id {
            Some(provider) => {
                let sql = format!(
                    "SELECT {MODEL_CALL_COLUMNS} FROM model_calls \
                     WHERE started >= ?1 AND started < ?2 AND provider_id = ?3{error_filter} \
                     ORDER BY started DESC, call_id DESC LIMIT ?4"
                );
                let mut statement = self.conn.prepare(&sql)?;
                let mapped = statement
                    .query_map(params![from, to, provider, limit_i64], model_call_from_row)?;
                collect(mapped)?
            }
            None => {
                let sql = format!(
                    "SELECT {MODEL_CALL_COLUMNS} FROM model_calls \
                     WHERE started >= ?1 AND started < ?2{error_filter} \
                     ORDER BY started DESC, call_id DESC LIMIT ?3"
                );
                let mut statement = self.conn.prepare(&sql)?;
                let mapped =
                    statement.query_map(params![from, to, limit_i64], model_call_from_row)?;
                collect(mapped)?
            }
        };
        Ok((rows, total.max(0) as u64, error_count.max(0) as u64))
    }

    /// One newest-first page of `model_calls` with the `usage.call.list`
    /// filters, keyset-paginated by `(started, call_id)`. `total` and `errors`
    /// count every row matching the filters, not only this page.
    pub fn model_call_page(&self, filter: &ModelCallFilter) -> Result<ModelCallPage> {
        use rusqlite::types::Value as Sql;
        let mut clauses = vec!["started >= ?".to_string(), "started < ?".to_string()];
        let mut base: Vec<Sql> = vec![Sql::Integer(filter.from), Sql::Integer(filter.to)];
        for (column, value) in [
            ("provider_id", &filter.provider_id),
            ("model_id", &filter.model_id),
            ("session_id", &filter.session_id),
        ] {
            if let Some(value) = value {
                base.push(Sql::Text(value.clone()));
                clauses.push(format!("{column} = ?{}", base.len()));
            }
        }
        match filter.ok {
            Some(true) => clauses.push("(error IS NULL OR error = '')".to_string()),
            Some(false) => clauses.push("(error IS NOT NULL AND error != '')".to_string()),
            None => {}
        }
        let where_sql = clauses.join(" AND ");
        let count_sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN error IS NOT NULL AND error != '' THEN 1 ELSE 0 END), 0) \
             FROM model_calls WHERE {where_sql}"
        );
        let (total, errors): (i64, i64) =
            self.conn
                .query_row(&count_sql, rusqlite::params_from_iter(base.iter()), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
        let limit = i64::try_from(filter.limit.max(1)).unwrap_or(i64::MAX);
        let mut page_clauses = where_sql;
        let mut page_params = base;
        if let Some((started, call_id)) = &filter.cursor {
            let first = page_params.len() + 1;
            page_clauses.push_str(&format!(
                " AND (started < ?{first} OR (started = ?{first} AND call_id < ?{}))",
                first + 1
            ));
            page_params.push(Sql::Integer(*started));
            page_params.push(Sql::Text(call_id.clone()));
        }
        page_params.push(Sql::Integer(limit.saturating_add(1)));
        let page_sql = format!(
            "SELECT {MODEL_CALL_COLUMNS} FROM model_calls WHERE {page_clauses} \
             ORDER BY started DESC, call_id DESC LIMIT ?{}",
            page_params.len()
        );
        let mut statement = self.conn.prepare(&page_sql)?;
        let mapped = statement.query_map(
            rusqlite::params_from_iter(page_params.iter()),
            model_call_from_row,
        )?;
        let mut rows = collect(mapped)?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        }
        Ok(ModelCallPage {
            rows,
            total: total.max(0) as u64,
            errors: errors.max(0) as u64,
            has_more,
        })
    }

    /// One row of `model_calls` by its call id.
    pub fn model_call_by_id(&self, call_id: &str) -> Result<Option<ModelCallRow>> {
        let sql = format!("SELECT {MODEL_CALL_COLUMNS} FROM model_calls WHERE call_id = ?1");
        Ok(self
            .conn
            .query_row(&sql, [call_id], model_call_from_row)
            .optional()?)
    }

    /// Per day/provider/model usage with error counts, for `usage.summary`.
    /// Days are cut in the time zone `utc_offset_minutes` east of UTC.
    pub fn usage_breakdown(
        &self,
        from: i64,
        to: i64,
        utc_offset_minutes: i32,
    ) -> Result<Vec<UsageBreakdownRow>> {
        let sql = "SELECT strftime('%Y-%m-%d', (started + ?3) / 1000, 'unixepoch'), \
             provider_id, model_id, \
             COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), \
             COALESCE(SUM(reasoning_tokens), 0), \
             COALESCE(SUM(cache_read_tokens), 0) + COALESCE(SUM(cache_write_tokens), 0), \
             COUNT(*), \
             COALESCE(SUM(CASE WHEN error IS NOT NULL AND error != '' THEN 1 ELSE 0 END), 0) \
             FROM model_calls WHERE started >= ?1 AND started < ?2 \
             GROUP BY 1, provider_id, model_id ORDER BY 1, provider_id, model_id";
        let offset_ms = i64::from(utc_offset_minutes).saturating_mul(60_000);
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map(params![from, to, offset_ms], |row| {
            Ok(UsageBreakdownRow {
                day: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                provider_id: row.get(1)?,
                model_id: row.get(2)?,
                input_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(4)?.max(0) as u64,
                reasoning_tokens: row.get::<_, i64>(5)?.max(0) as u64,
                cache_tokens: row.get::<_, i64>(6)?.max(0) as u64,
                calls: row.get::<_, i64>(7)?.max(0) as u64,
                errors: row.get::<_, i64>(8)?.max(0) as u64,
            })
        })?;
        collect(rows)
    }

    /// Returns the subset of `call_ids` that are already present in `model_calls`.
    pub fn existing_model_call_ids(
        &self,
        call_ids: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        let mut found = std::collections::HashSet::new();
        if call_ids.is_empty() {
            return Ok(found);
        }
        let mut statement = self
            .conn
            .prepare("SELECT 1 FROM model_calls WHERE call_id = ?1 LIMIT 1")?;
        for id in call_ids {
            if statement.exists([id.as_str()])? {
                found.insert(id.clone());
            }
        }
        Ok(found)
    }

    pub fn workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let mut statement = self.conn.prepare(
            "SELECT id, root, name, storage_mode, last_opened FROM workspaces \
             ORDER BY last_opened DESC, id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(WorkspaceInfo {
                id: WorkspaceId::from(row.get::<_, String>(0)?),
                root: row.get(1)?,
                name: row.get(2)?,
                storage_mode: storage_mode_from_str(&row.get::<_, String>(3)?),
                last_opened: row.get(4)?,
            })
        })?;
        collect(rows)
    }
}

const MODEL_CALL_COLUMNS: &str = "call_id, session_id, turn_id, provider_id, model_id, protocol, \
    started, first_byte_ms, ended, input_tokens, output_tokens, reasoning_tokens, \
    cache_read_tokens, cache_write_tokens, error, error_code, source, caller, task_kind, \
    routing, attempts";

fn parse_json_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    Ok(row
        .get::<_, Option<String>>(index)?
        .and_then(|raw| serde_json::from_str::<T>(&raw).ok()))
}

fn model_call_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelCallRow> {
    let opt_u64 = |idx: usize| -> rusqlite::Result<Option<u64>> {
        Ok(row
            .get::<_, Option<i64>>(idx)?
            .map(|value| value.max(0) as u64))
    };
    Ok(ModelCallRow {
        call_id: row.get(0)?,
        session_id: row.get(1)?,
        turn_id: row.get(2)?,
        provider_id: row.get(3)?,
        model_id: row.get(4)?,
        protocol: row.get(5)?,
        started: row.get(6)?,
        first_byte_ms: opt_u64(7)?,
        ended: row.get(8)?,
        input_tokens: opt_u64(9)?,
        output_tokens: opt_u64(10)?,
        reasoning_tokens: opt_u64(11)?,
        cache_read_tokens: opt_u64(12)?,
        cache_write_tokens: opt_u64(13)?,
        error: row.get(14)?,
        error_code: row.get(15)?,
        source: row.get(16)?,
        caller: parse_json_column(row, 17)?,
        task_kind: row.get(18)?,
        routing: parse_json_column(row, 19)?,
        attempts: parse_json_column(row, 20)?.unwrap_or_default(),
    })
}

fn change_set_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChangeSetRow> {
    Ok(ChangeSetRow {
        id: ChangeSetId::from(row.get::<_, String>(0)?),
        workspace_id: WorkspaceId::from(row.get::<_, String>(1)?),
        session_id: row.get::<_, Option<String>>(2)?.map(SessionId::from),
        turn_id: row.get::<_, Option<String>>(3)?.map(TurnId::from),
        source: row.get(4)?,
        state: row.get(5)?,
        review_state: row.get(6)?,
        created: row.get(7)?,
    })
}

fn session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: SessionId::from(row.get::<_, String>(0)?),
        workspace_id: WorkspaceId::from(row.get::<_, String>(1)?),
        kind: row.get(2)?,
        parent_session_id: row.get::<_, Option<String>>(3)?.map(SessionId::from),
        title: row.get(4)?,
        model_ref: row.get(5)?,
        status: row.get(6)?,
        created: row.get(7)?,
        updated: row.get(8)?,
        last_seq: row.get::<_, i64>(9)?.max(0) as u64,
        log_path: row.get(10)?,
    })
}

fn collect<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> Result<Vec<T>> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Escapes user input for FTS5 by quoting every whitespace-separated token.
fn fts_query(input: &str) -> String {
    input
        .split_whitespace()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns true when the index is missing or was written by a schema version
/// that cannot be migrated in place.
pub fn needs_rebuild(index_path: &Path) -> Result<bool> {
    if !index_path.is_file() {
        return Ok(true);
    }
    let version: Result<i64> = (|| {
        let conn = Connection::open_with_flags(index_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    })();
    match version {
        Ok(version) => {
            let version = u32::try_from(version).unwrap_or(u32::MAX);
            Ok(!(MIN_MIGRATABLE_VERSION..=SCHEMA_VERSION).contains(&version))
        }
        // A corrupt or unreadable index is a rebuild case; startup must not
        // fail because of the projection.
        Err(_) => Ok(true),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebuildProgress {
    pub done: usize,
    pub total: usize,
}

/// Handle of a background index rebuild.
pub struct RebuildJob {
    join: JoinHandle<Result<()>>,
}

impl RebuildJob {
    pub fn wait(self) -> Result<()> {
        match self.join.join() {
            Ok(result) => result,
            Err(_) => Err(StoreError::Join(
                "index rebuild thread panicked".to_string(),
            )),
        }
    }
}

/// Rebuilds the index from the JSONL logs on a background thread.
///
/// The new database is built in one transaction into a temporary file in the
/// same directory and renamed over `index_path`. Callers must ensure no
/// writer or reader is using the current index while the swap happens (the
/// host runs this at startup).
///
/// Only event-log-derived tables are rebuilt. The `workspaces` registry is
/// host metadata (`config/workspaces.json`), not event-log data, so the host
/// restores it after a rebuild.
pub fn rebuild(
    index_path: &Path,
    log_dirs: &[PathBuf],
    progress: impl FnMut(RebuildProgress) + Send + 'static,
) -> Result<RebuildJob> {
    let index_path = index_path.to_path_buf();
    let log_dirs = log_dirs.to_vec();
    let join = std::thread::Builder::new()
        .name("windagent-index-rebuild".to_string())
        .spawn(move || rebuild_blocking(&index_path, &log_dirs, progress))
        .map_err(|error| StoreError::Join(error.to_string()))?;
    Ok(RebuildJob { join })
}

fn rebuild_blocking(
    index_path: &Path,
    log_dirs: &[PathBuf],
    mut progress: impl FnMut(RebuildProgress),
) -> Result<()> {
    let mut logs = Vec::new();
    for dir in log_dirs {
        collect_logs(dir, &mut logs)?;
    }
    logs.sort();
    logs.dedup();
    let total = logs.len();

    if let Some(parent) = index_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = temporary_database_path(index_path);
    let result = build_database(&temp, &logs, total, &mut progress);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    for suffix in ["-wal", "-shm"] {
        match fs::remove_file(path_with_suffix(index_path, suffix)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error.into());
            }
        }
    }
    if let Err(error) = fs::rename(&temp, index_path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }

    // Leave the swapped database in WAL mode for readers and the next writer.
    let conn = Connection::open(index_path)?;
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Background(format!(
            "rebuilt index did not enter WAL mode (got {mode})"
        )));
    }
    Ok(())
}

fn build_database(
    temp: &Path,
    logs: &[PathBuf],
    total: usize,
    progress: &mut impl FnMut(RebuildProgress),
) -> Result<()> {
    progress(RebuildProgress { done: 0, total });
    let mut conn = Connection::open(temp)?;
    let mode: String = conn.query_row("PRAGMA journal_mode=OFF", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("off") {
        return Err(StoreError::Background(format!(
            "temporary index journal mode is {mode}"
        )));
    }
    conn.execute_batch("PRAGMA synchronous=OFF;")?;
    let transaction = conn.transaction()?;
    transaction.execute_batch(SCHEMA_SQL)?;
    transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    for (index, log) in logs.iter().enumerate() {
        let read = read_log(log)?;
        for event in &read.events {
            apply_record(&transaction, log, event)?;
        }
        progress(RebuildProgress {
            done: index + 1,
            total,
        });
    }
    transaction.commit()?;
    Ok(())
}

fn collect_logs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_logs(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            out.push(path);
        }
    }
    Ok(())
}

fn temporary_database_path(index_path: &Path) -> PathBuf {
    let name = index_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("windagent.sqlite");
    let unique = format!(
        ".{name}.rebuild-{}-{}.tmp",
        std::process::id(),
        windagent_clock::now_ms()
    );
    index_path.with_file_name(unique)
}

fn path_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}
