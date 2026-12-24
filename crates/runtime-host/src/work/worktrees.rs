//! Registry of the worktrees made for background work (DES-G5-307).

use rusqlite::{Connection, OptionalExtension, params};
use windagent_protocol::v3::{RunId, WorkspaceId, WorktreeRegistryEntry, WorktreeState};

use super::*;

const SCHEMA_SQL: &str = "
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

pub(super) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

/// One durable background-worktree registry row (DES-G5-307).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub worktree_id: String,
    pub run_id: Option<RunId>,
    pub workspace_id: Option<WorkspaceId>,
    pub path: String,
    pub base_head_sha: String,
    pub state: WorktreeState,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

impl WorktreeRow {
    pub fn to_dto(&self) -> WorktreeRegistryEntry {
        WorktreeRegistryEntry {
            worktree_id: self.worktree_id.clone(),
            run_id: self.run_id.clone(),
            workspace_id: self.workspace_id.clone(),
            path: self.path.clone(),
            base_head_sha: self.base_head_sha.clone(),
            state: self.state,
            changeset_id: self.changeset_id.clone(),
            created_at_ms: num_i64(self.created_at_ms),
            finished_at_ms: self.finished_at_ms.map(num_i64),
        }
    }
}

pub(super) fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorktreeRow> {
    let state_text: String = row.get("state")?;
    let run_text: Option<String> = row.get("run_id")?;
    let workspace_text: Option<String> = row.get("workspace_id")?;
    let changeset_text: Option<String> = row.get("changeset_id")?;
    Ok(WorktreeRow {
        worktree_id: row.get("worktree_id")?,
        run_id: run_text.map(RunId::new),
        workspace_id: workspace_text.map(WorkspaceId::new),
        path: row.get("path")?,
        base_head_sha: row.get("base_head_sha")?,
        state: serde_json::from_str(&format!("\"{state_text}\""))
            .unwrap_or(WorktreeState::Leftover),
        changeset_id: changeset_text.map(windagent_protocol::v3::ChangeSetId::new),
        created_at_ms: row.get("created_at_ms")?,
        finished_at_ms: row.get("finished_at_ms")?,
    })
}

impl WorkStore {
    pub fn insert_worktree(&self, row: &WorktreeRow) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO background_worktrees (worktree_id, run_id, workspace_id, path, \
             base_head_sha, state, changeset_id, created_at_ms, finished_at_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                row.worktree_id,
                row.run_id.as_ref().map(RunId::as_str),
                row.workspace_id.as_ref().map(WorkspaceId::as_str),
                row.path,
                row.base_head_sha,
                enum_text(&row.state)?,
                row.changeset_id
                    .as_ref()
                    .map(windagent_protocol::v3::ChangeSetId::as_str),
                row.created_at_ms,
                row.finished_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn update_worktree_state(
        &self,
        worktree_id: &str,
        state: WorktreeState,
        changeset_id: Option<&windagent_protocol::v3::ChangeSetId>,
        finished_at_ms: Option<i64>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE background_worktrees SET state=?2, \
             changeset_id=COALESCE(?3, changeset_id), finished_at_ms=COALESCE(?4, finished_at_ms) \
             WHERE worktree_id=?1",
            params![
                worktree_id,
                enum_text(&state)?,
                changeset_id.map(windagent_protocol::v3::ChangeSetId::as_str),
                finished_at_ms,
            ],
        )? == 1)
    }

    pub fn set_worktree_base_sha(&self, worktree_id: &str, sha: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE background_worktrees SET base_head_sha=?2 WHERE worktree_id=?1",
            params![worktree_id, sha],
        )? == 1)
    }

    pub fn get_worktree(&self, worktree_id: &str) -> StoreResult<Option<WorktreeRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT worktree_id, run_id, workspace_id, path, base_head_sha, state, \
             changeset_id, created_at_ms, finished_at_ms \
             FROM background_worktrees WHERE worktree_id=?1",
        )?;
        stmt.query_row(params![worktree_id], worktree_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_worktrees(&self) -> StoreResult<Vec<WorktreeRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT worktree_id, run_id, workspace_id, path, base_head_sha, state, \
             changeset_id, created_at_ms, finished_at_ms \
             FROM background_worktrees ORDER BY created_at_ms, worktree_id",
        )?;
        let rows = stmt.query_map([], worktree_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete_worktree(&self, worktree_id: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM background_worktrees WHERE worktree_id=?1",
            params![worktree_id],
        )? == 1)
    }
}
