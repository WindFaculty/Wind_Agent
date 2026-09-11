use rusqlite::Connection;

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_versions(
  version INTEGER PRIMARY KEY,
  applied_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions(
  session_id TEXT PRIMARY KEY,
  state TEXT NOT NULL,
  principal TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  committed_version INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events(
  event_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  sequence INTEGER NOT NULL,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  occurred_at TEXT NOT NULL,
  UNIQUE(session_id, sequence)
);
CREATE TABLE IF NOT EXISTS command_receipts(
  scope TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  command_id TEXT NOT NULL,
  payload_hash TEXT NOT NULL,
  disposition TEXT NOT NULL,
  result TEXT NOT NULL,
  committed_version INTEGER NOT NULL,
  PRIMARY KEY(scope, idempotency_key)
);
"#;

pub fn configure(connection: &Connection, synchronous: &str) -> rusqlite::Result<String> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "synchronous", synchronous)?;
    connection.pragma_update(None, "busy_timeout", "5000")?;
    let mode: String = connection.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    Ok(mode)
}

pub fn ensure_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA_SQL)?;
    connection.execute(
        "INSERT OR IGNORE INTO schema_versions(version, applied_at) VALUES(1, datetime('now'))",
        [],
    )?;
    Ok(())
}

pub fn insert_session_and_event(
    connection: &Connection,
    session_id: &str,
    sequence: i64,
    kind: &str,
    payload: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO sessions(session_id, state, principal, workspace_id, committed_version, created_at)
         VALUES(?1, 'ACTIVE', 'dev', 'repo-mini', ?2, datetime('now'))",
        rusqlite::params![session_id, sequence],
    )?;
    insert_event(connection, session_id, sequence, kind, payload)?;
    connection.execute(
        "UPDATE sessions SET committed_version = ?2 WHERE session_id = ?1",
        rusqlite::params![session_id, sequence],
    )?;
    Ok(())
}

pub fn insert_event(
    connection: &Connection,
    session_id: &str,
    sequence: i64,
    kind: &str,
    payload: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO events(event_id, session_id, sequence, kind, payload, occurred_at)
         VALUES(?1, ?2, ?3, ?4, ?5, datetime('now'))",
        rusqlite::params![
            format!("evt-{}-{}", session_id, sequence),
            session_id,
            sequence,
            kind,
            payload
        ],
    )?;
    connection.execute(
        "UPDATE sessions SET committed_version = ?2 WHERE session_id = ?1",
        rusqlite::params![session_id, sequence],
    )?;
    Ok(())
}
