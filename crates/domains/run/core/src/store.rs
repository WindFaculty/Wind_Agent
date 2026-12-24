//! The tables of background runs and the connection to them.

use std::sync::{Arc, MutexGuard};

use windagent_db::rusqlite::Connection;
use windagent_db::{Db, DbResult, Migration};

const RUNS_SQL: &str = "
CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    schedule_id TEXT NOT NULL,
    state TEXT NOT NULL,
    due_at_ms INTEGER NOT NULL,
    catch_up INTEGER NOT NULL,
    session_id TEXT,
    attempt INTEGER NOT NULL,
    claim_token TEXT,
    pending_approval TEXT,
    preapproved_keys TEXT NOT NULL,
    queue_order_at_ms INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    model_ref TEXT,
    workspace_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    isolation TEXT NOT NULL,
    delegate_agents TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    per_run_max_turns INTEGER,
    per_run_max_tokens INTEGER,
    per_run_timeout_secs INTEGER,
    lease_expires_at_ms INTEGER,
    heartbeat_at_ms INTEGER,
    checkpoint_id TEXT,
    summary_item_id TEXT,
    worktree_id TEXT,
    changeset_id TEXT,
    merge_state TEXT NOT NULL,
    turns_used INTEGER NOT NULL,
    tokens_used INTEGER NOT NULL,
    spent_usd TEXT NOT NULL,
    stop_reason TEXT,
    error TEXT,
    started_at_ms INTEGER,
    finished_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS runs_state_queue ON runs(state, queue_order_at_ms, id);
CREATE INDEX IF NOT EXISTS runs_schedule_state ON runs(schedule_id, state);
CREATE INDEX IF NOT EXISTS runs_workspace_state ON runs(workspace_id, state);
";

const WORKTREES_SQL: &str = "
CREATE TABLE IF NOT EXISTS background_worktrees (
    worktree_id TEXT PRIMARY KEY,
    run_id TEXT,
    workspace_id TEXT,
    path TEXT NOT NULL,
    base_head_sha TEXT NOT NULL,
    state TEXT NOT NULL,
    changeset_id TEXT,
    created_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS background_worktrees_state ON background_worktrees(state);
";

const MIGRATIONS: &[Migration] = &[
    Migration::sql(1, RUNS_SQL),
    Migration::sql(2, WORKTREES_SQL),
];

/// Background runs and their worktrees, in the database that all background
/// work shares.
pub struct RunLedger {
    db: Arc<Db>,
}

impl RunLedger {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        db.migrate("run", MIGRATIONS)?;
        Ok(Self { db })
    }

    pub(crate) fn lock(&self) -> DbResult<MutexGuard<'_, Connection>> {
        self.db.lock()
    }
}
