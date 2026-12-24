//! Tables of the maintenance service (look around and memory upkeep).

use rusqlite::Connection;

use super::*;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS maintenance_state (
    kind TEXT PRIMARY KEY,
    last_run_ms INTEGER,
    next_run_ms INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS look_around_reports (
    id TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL,
    trigger_kind TEXT NOT NULL,
    workspace_id TEXT,
    model_ref TEXT,
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    suggestions_json TEXT NOT NULL DEFAULT '[]',
    input_counts_json TEXT NOT NULL DEFAULT '{}',
    dismissed_ms INTEGER
);
CREATE INDEX IF NOT EXISTS look_around_reports_created ON look_around_reports(created_ms DESC);
CREATE TABLE IF NOT EXISTS memory_upkeep_reports (
    id TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL,
    scope TEXT NOT NULL,
    workspace_id TEXT,
    model_ref TEXT,
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    batch_id TEXT,
    diff_json TEXT NOT NULL DEFAULT '[]',
    skipped_json TEXT NOT NULL DEFAULT '[]',
    undone INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS memory_upkeep_reports_created ON memory_upkeep_reports(created_ms DESC);
";

pub(super) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}
