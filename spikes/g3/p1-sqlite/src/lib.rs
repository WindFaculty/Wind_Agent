//! Append-only JSONL session log with a fully rebuildable SQLite projection.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA_VERSION: u32 = 1;
pub const SYNC_TYPE: &str = "sync";

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub schema_version: u32,
    pub session_id: String,
    pub seq: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub ts: i64,
    pub payload: Value,
}

impl Event {
    pub fn new(
        session_id: impl Into<String>,
        seq: u64,
        event_type: impl Into<String>,
        payload: impl Into<Value>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.into(),
            seq,
            event_type: event_type.into(),
            ts: now_ms(),
            payload: payload.into(),
        }
    }
}

#[derive(Debug, Serialize)]
struct SyncLine {
    schema_version: u32,
    #[serde(rename = "type")]
    event_type: &'static str,
    session_id: Option<String>,
    count: usize,
    last_seq: Option<u64>,
    ts: i64,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Appends one batch as a single write (all event lines plus a final sync line)
/// and flushes it to disk.
pub fn append_batch(path: &Path, events: &[Event]) -> Result<()> {
    let mut batch = Vec::new();
    for event in events {
        serde_json::to_writer(&mut batch, event).map_err(std::io::Error::other)?;
        batch.push(b'\n');
    }
    let sync = SyncLine {
        schema_version: events.first().map_or(SCHEMA_VERSION, |e| e.schema_version),
        event_type: SYNC_TYPE,
        session_id: events.first().map(|e| e.session_id.clone()),
        count: events.len(),
        last_seq: events.last().map(|e| e.seq),
        ts: now_ms(),
    };
    serde_json::to_writer(&mut batch, &sync).map_err(std::io::Error::other)?;
    batch.push(b'\n');

    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&batch)?;
    file.sync_data()?;
    Ok(())
}

/// Reads events from complete batches only. Everything after the last sync
/// line is discarded and counted (a torn batch after a crash).
pub fn read_log(path: &Path) -> Result<(Vec<Event>, usize)> {
    let bytes = fs::read(path)?;
    let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

    let last_sync = lines.iter().rposition(|line| is_sync_line(line));
    let Some(last_sync) = last_sync else {
        return Ok((Vec::new(), lines.len()));
    };

    let mut events = Vec::with_capacity(last_sync);
    for (index, line) in lines[..=last_sync].iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_slice(line).map_err(|err| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid JSON on line {}: {err}", index + 1),
            )
        })?;
        if value.get("type").and_then(Value::as_str) == Some(SYNC_TYPE) {
            continue;
        }
        events.push(serde_json::from_value(value)?);
    }

    Ok((events, lines.len() - last_sync - 1))
}

fn is_sync_line(line: &[u8]) -> bool {
    serde_json::from_slice::<Value>(line)
        .ok()
        .and_then(|value| value.get("type").and_then(Value::as_str).map(str::to_owned))
        .as_deref()
        == Some(SYNC_TYPE)
}

const DROP_SQL: &str = "
DROP TABLE IF EXISTS turns;
DROP TABLE IF EXISTS events;
DROP TABLE IF EXISTS sessions;
";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    event_count INTEGER NOT NULL,
    max_seq INTEGER NOT NULL,
    first_ts INTEGER NOT NULL,
    last_ts INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS turns (
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    type TEXT NOT NULL,
    ts INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);
";

fn enable_wal(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(
            std::io::Error::other(format!("SQLite did not enter WAL mode (got {mode})")).into(),
        );
    }
    Ok(())
}

/// Creates the projection schema if it does not exist.
pub fn init_index(conn: &Connection) -> Result<()> {
    enable_wal(conn)?;
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

/// Applies a batch to the projection in one transaction.
pub fn index_events(conn: &mut Connection, events: &[Event]) -> Result<()> {
    let tx = conn.transaction()?;
    apply_events(&tx, events)?;
    tx.commit()?;
    Ok(())
}

/// Drops and rebuilds every projection table from the JSONL logs in one transaction.
pub fn rebuild_index(db_path: &Path, logs_dir: &Path) -> Result<()> {
    let mut conn = Connection::open(db_path)?;
    enable_wal(&conn)?;

    let tx = conn.transaction()?;
    tx.execute_batch(DROP_SQL)?;
    tx.execute_batch(SCHEMA_SQL)?;

    let mut logs = Vec::new();
    for entry in fs::read_dir(logs_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            logs.push(path);
        }
    }
    logs.sort();

    for path in logs {
        let (events, _discarded) = read_log(&path)?;
        apply_events(&tx, &events)?;
    }

    tx.commit()?;
    Ok(())
}

fn apply_events(conn: &Connection, events: &[Event]) -> Result<()> {
    let mut insert_event = conn.prepare_cached(
        "INSERT OR IGNORE INTO events (seq, session_id, type, ts) VALUES (?1, ?2, ?3, ?4)",
    )?;
    let mut insert_turn = conn
        .prepare_cached("INSERT OR IGNORE INTO turns (session_id, seq, ts) VALUES (?1, ?2, ?3)")?;
    let mut upsert_session = conn.prepare_cached(
        "INSERT INTO sessions (session_id, event_count, max_seq, first_ts, last_ts)
         VALUES (?1, 1, ?2, ?3, ?3)
         ON CONFLICT(session_id) DO UPDATE SET
             event_count = event_count + 1,
             max_seq = MAX(max_seq, excluded.max_seq),
             first_ts = MIN(first_ts, excluded.first_ts),
             last_ts = MAX(last_ts, excluded.last_ts)",
    )?;

    for event in events {
        let seq = i64::try_from(event.seq)
            .map_err(|_| std::io::Error::other("event seq does not fit in SQLite INTEGER"))?;
        let inserted =
            insert_event.execute(params![seq, event.session_id, event.event_type, event.ts])?;
        if inserted == 0 {
            continue;
        }
        if event.event_type == "turn" {
            insert_turn.execute(params![event.session_id, seq, event.ts])?;
        }
        upsert_session.execute(params![event.session_id, seq, event.ts])?;
    }
    Ok(())
}
