//! The ledger of background runs: queue, claims, approvals and outcomes.
//!
//! Every change is a short guarded update; claim and settle match on
//! `claim_token`, so a stale attempt can never overwrite a newer one.

use super::schedules::{ScheduleRow, schedule_by_id};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_protocol::v3::{
    ApprovalEntry, CompanyTaskId, EmployeeId, MergeState, ModelRef, PendingApproval, RunDetail,
    RunId, RunIsolation, RunState, ScheduleId, SessionId, SessionMode, WorkspaceId,
};

use super::*;

const SCHEMA_SQL: &str = "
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

pub(super) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

pub(super) const RUN_COLUMNS: &str = "id, schedule_id, state, due_at_ms, catch_up, session_id, attempt, \
    claim_token, pending_approval, preapproved_keys, queue_order_at_ms, prompt, model_ref, \
    workspace_id, mode, isolation, delegate_agents, mcp_servers, per_run_max_turns, \
    per_run_max_tokens, per_run_timeout_secs, lease_expires_at_ms, heartbeat_at_ms, \
    checkpoint_id, summary_item_id, worktree_id, changeset_id, merge_state, turns_used, \
    tokens_used, spent_usd, stop_reason, error, started_at_ms, finished_at_ms";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub state: RunState,
    pub due_at_ms: i64,
    pub catch_up: bool,
    pub session_id: Option<SessionId>,
    pub attempt: u64,
    pub claim_token: Option<String>,
    pub pending_approval: Option<PendingApproval>,
    pub preapproved_keys: Vec<String>,
    pub queue_order_at_ms: i64,
    pub prompt: String,
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u64>,
    pub per_run_max_tokens: Option<u64>,
    pub per_run_timeout_secs: Option<u64>,
    pub lease_expires_at_ms: Option<i64>,
    pub heartbeat_at_ms: Option<i64>,
    pub checkpoint_id: Option<String>,
    pub summary_item_id: Option<windagent_protocol::v3::ItemId>,
    pub worktree_id: Option<String>,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub merge_state: MergeState,
    pub turns_used: u64,
    pub tokens_used: u64,
    pub spent_usd: String,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
    pub started_at_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
}

impl RunRow {
    pub fn to_summary(&self) -> windagent_protocol::v3::RunSummary {
        windagent_protocol::v3::RunSummary {
            id: self.id.clone(),
            schedule_id: self.schedule_id.clone(),
            workspace_id: self.workspace_id.clone(),
            state: self.state,
            due_at_ms: num_i64(self.due_at_ms),
            catch_up: self.catch_up,
            session_id: self.session_id.clone(),
            attempt: num(self.attempt),
            turns_used: num(self.turns_used),
            tokens_used: num(self.tokens_used),
            spent_usd: self.spent_usd.clone(),
            merge_state: self.merge_state,
            stop_reason: self.stop_reason.clone(),
            error: self.error.clone(),
            started_at_ms: self.started_at_ms.map(num_i64),
            finished_at_ms: self.finished_at_ms.map(num_i64),
        }
    }

    pub fn to_detail(&self) -> RunDetail {
        RunDetail {
            id: self.id.clone(),
            schedule_id: self.schedule_id.clone(),
            workspace_id: self.workspace_id.clone(),
            state: self.state,
            due_at_ms: num_i64(self.due_at_ms),
            catch_up: self.catch_up,
            session_id: self.session_id.clone(),
            attempt: num(self.attempt),
            turns_used: num(self.turns_used),
            tokens_used: num(self.tokens_used),
            spent_usd: self.spent_usd.clone(),
            merge_state: self.merge_state,
            stop_reason: self.stop_reason.clone(),
            error: self.error.clone(),
            started_at_ms: self.started_at_ms.map(num_i64),
            finished_at_ms: self.finished_at_ms.map(num_i64),
            prompt: self.prompt.clone(),
            model_ref: self.model_ref.clone(),
            mode: self.mode,
            isolation: self.isolation,
            delegate_agents: self.delegate_agents.clone(),
            mcp_servers: self.mcp_servers.clone(),
            pending_approval: self.pending_approval.clone(),
            checkpoint_id: self.checkpoint_id.clone(),
            summary_item_id: self.summary_item_id.clone(),
            worktree_id: self.worktree_id.clone(),
            changeset_id: self.changeset_id.clone(),
            activity: None,
            leftover_worktrees: Vec::new(),
        }
    }

    /// Snapshot of the schedule configuration at materialize time.
    pub fn from_schedule(
        schedule: &ScheduleRow,
        run_id: RunId,
        due_at_ms: i64,
        catch_up: bool,
        queue_order_at_ms: i64,
    ) -> Self {
        Self {
            id: run_id,
            schedule_id: schedule.id.clone(),
            workspace_id: schedule.workspace_id.clone(),
            state: RunState::Queued,
            due_at_ms,
            catch_up,
            session_id: None,
            attempt: 1,
            claim_token: None,
            pending_approval: None,
            preapproved_keys: Vec::new(),
            queue_order_at_ms,
            prompt: schedule.prompt.clone(),
            model_ref: schedule.model_ref.clone(),
            mode: schedule.mode,
            isolation: schedule.isolation,
            delegate_agents: schedule.delegate_agents.clone(),
            mcp_servers: schedule.mcp_servers.clone(),
            per_run_max_turns: schedule.per_run_max_turns,
            per_run_max_tokens: schedule.per_run_max_tokens,
            per_run_timeout_secs: schedule.per_run_timeout_secs,
            lease_expires_at_ms: None,
            heartbeat_at_ms: None,
            checkpoint_id: None,
            summary_item_id: None,
            worktree_id: None,
            changeset_id: None,
            merge_state: MergeState::None,
            turns_used: 0,
            tokens_used: 0,
            spent_usd: "0".to_string(),
            stop_reason: None,
            error: None,
            started_at_ms: None,
            finished_at_ms: None,
        }
    }
}

/// Outcome of the atomic approvals/decide transition (DES-G5-314).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecideOutcome {
    Approved,
    /// `action_key` does not match the stored pending approval.
    Stale,
    /// Run exists but is not waiting for approval.
    NotPending,
    NotFound,
}

/// Fields an executor reports when an attempt ends (`settle`).
#[derive(Debug, Clone)]
pub struct SettleFields {
    pub state: RunState,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
    pub session_id: Option<SessionId>,
    pub checkpoint_id: Option<String>,
    pub summary_item_id: Option<windagent_protocol::v3::ItemId>,
    pub worktree_id: Option<String>,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub merge_state: Option<MergeState>,
    pub turns_used: Option<u64>,
    pub tokens_used: Option<u64>,
    pub spent_usd: Option<String>,
}

impl Default for SettleFields {
    fn default() -> Self {
        Self {
            state: RunState::Failed,
            stop_reason: None,
            error: None,
            session_id: None,
            checkpoint_id: None,
            summary_item_id: None,
            worktree_id: None,
            changeset_id: None,
            merge_state: None,
            turns_used: None,
            tokens_used: None,
            spent_usd: None,
        }
    }
}

/// Result of an atomic run-now insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertRunOutcome {
    Inserted,
    ScheduleMissing,
    Active(Box<RunRow>),
}

pub(super) fn active_run_in(
    conn: &Connection,
    schedule_id: &ScheduleId,
) -> StoreResult<Option<RunRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM runs \
         WHERE schedule_id=?1 AND state IN ('queued','running','needs_approval') \
         ORDER BY queue_order_at_ms, id LIMIT 1"
    ))?;
    stmt.query_row(params![schedule_id.as_str()], run_from_row)
        .optional()
        .map_err(Into::into)
}

pub(super) fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    let state_text: String = row.get("state")?;
    let mode_text: String = row.get("mode")?;
    let isolation_text: String = row.get("isolation")?;
    let merge_text: String = row.get("merge_state")?;
    let pending_text: Option<String> = row.get("pending_approval")?;
    let model_text: Option<String> = row.get("model_ref")?;
    let session_text: Option<String> = row.get("session_id")?;
    let summary_text: Option<String> = row.get("summary_item_id")?;
    let changeset_text: Option<String> = row.get("changeset_id")?;
    Ok(RunRow {
        id: RunId::new(row.get::<_, String>("id")?),
        schedule_id: ScheduleId::new(row.get::<_, String>("schedule_id")?),
        workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
        state: serde_json::from_str(&format!("\"{state_text}\"")).unwrap_or(RunState::Queued),
        due_at_ms: row.get("due_at_ms")?,
        catch_up: row.get::<_, i64>("catch_up")? != 0,
        session_id: session_text.map(SessionId::new),
        attempt: to_u64(row.get::<_, i64>("attempt")?),
        claim_token: row.get("claim_token")?,
        pending_approval: pending_text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        preapproved_keys: json_or(&row.get::<_, String>("preapproved_keys")?),
        queue_order_at_ms: row.get("queue_order_at_ms")?,
        prompt: row.get("prompt")?,
        model_ref: model_text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        mode: serde_json::from_str(&format!("\"{mode_text}\"")).unwrap_or_default(),
        isolation: serde_json::from_str(&format!("\"{isolation_text}\"")).unwrap_or_default(),
        delegate_agents: json_or(&row.get::<_, String>("delegate_agents")?),
        mcp_servers: json_or(&row.get::<_, String>("mcp_servers")?),
        per_run_max_turns: opt_u64(row.get("per_run_max_turns")?),
        per_run_max_tokens: opt_u64(row.get("per_run_max_tokens")?),
        per_run_timeout_secs: opt_u64(row.get("per_run_timeout_secs")?),
        lease_expires_at_ms: row.get("lease_expires_at_ms")?,
        heartbeat_at_ms: row.get("heartbeat_at_ms")?,
        checkpoint_id: row.get("checkpoint_id")?,
        summary_item_id: summary_text.map(windagent_protocol::v3::ItemId::new),
        worktree_id: row.get("worktree_id")?,
        changeset_id: changeset_text.map(windagent_protocol::v3::ChangeSetId::new),
        merge_state: serde_json::from_str(&format!("\"{merge_text}\"")).unwrap_or_default(),
        turns_used: to_u64(row.get::<_, i64>("turns_used")?),
        tokens_used: to_u64(row.get::<_, i64>("tokens_used")?),
        spent_usd: row.get("spent_usd")?,
        stop_reason: row.get("stop_reason")?,
        error: row.get("error")?,
        started_at_ms: row.get("started_at_ms")?,
        finished_at_ms: row.get("finished_at_ms")?,
    })
}

pub(super) fn insert_run_sql(conn: &Connection, run: &RunRow) -> StoreResult<()> {
    conn.execute(
        &format!("INSERT INTO runs ({RUN_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35)"),
        params![
            run.id.as_str(),
            run.schedule_id.as_str(),
            bare(&run.state),
            run.due_at_ms,
            i64::from(run.catch_up),
            run.session_id.as_ref().map(|id| id.as_str().to_string()),
            to_i64(run.attempt),
            run.claim_token.clone(),
            run.pending_approval
                .as_ref()
                .map(|pending| serde_json::to_string(pending).unwrap_or_default()),
            serde_json::to_string(&run.preapproved_keys).unwrap_or_default(),
            run.queue_order_at_ms,
            run.prompt.as_str(),
            run.model_ref
                .as_ref()
                .map(|model| serde_json::to_string(model).unwrap_or_default()),
            run.workspace_id.as_str(),
            bare(&run.mode),
            bare(&run.isolation),
            serde_json::to_string(&run.delegate_agents).unwrap_or_default(),
            serde_json::to_string(&run.mcp_servers).unwrap_or_default(),
            run.per_run_max_turns.map(to_i64),
            run.per_run_max_tokens.map(to_i64),
            run.per_run_timeout_secs.map(to_i64),
            run.lease_expires_at_ms,
            run.heartbeat_at_ms,
            run.checkpoint_id.clone(),
            run.summary_item_id.as_ref().map(|id| id.as_str().to_string()),
            run.worktree_id.clone(),
            run.changeset_id.as_ref().map(|id| id.as_str().to_string()),
            bare(&run.merge_state),
            to_i64(run.turns_used),
            to_i64(run.tokens_used),
            run.spent_usd.as_str(),
            run.stop_reason.clone(),
            run.error.clone(),
            run.started_at_ms,
            run.finished_at_ms,
        ],
    )?;
    Ok(())
}

impl WorkStore {
    /// Inserts a run-now row only if the schedule still exists and has
    /// no active run, checked inside the same IMMEDIATE transaction.
    pub fn insert_run_now(&self, run: &RunRow) -> StoreResult<InsertRunOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if schedule_by_id(&tx, &run.schedule_id)?.is_none() {
            return Ok(InsertRunOutcome::ScheduleMissing);
        }
        if let Some(active) = active_run_in(&tx, &run.schedule_id)? {
            return Ok(InsertRunOutcome::Active(Box::new(active)));
        }
        insert_run_sql(&tx, run)?;
        tx.commit()?;
        Ok(InsertRunOutcome::Inserted)
    }

    pub fn insert_run(&self, run: &RunRow) -> StoreResult<()> {
        let conn = self.lock()?;
        insert_run_sql(&conn, run)
    }

    pub fn get_run(&self, id: &RunId) -> StoreResult<Option<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id=?1"))?;
        stmt.query_row(params![id.as_str()], run_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_runs(
        &self,
        schedule_id: Option<&ScheduleId>,
        workspace_id: Option<&WorkspaceId>,
        state: Option<RunState>,
        limit: usize,
    ) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let state_text = state.map(|value| enum_text(&value)).transpose()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs \
             WHERE (?1 IS NULL OR schedule_id=?1) \
               AND (?2 IS NULL OR workspace_id=?2) \
               AND (?3 IS NULL OR state=?3) \
             ORDER BY due_at_ms DESC, rowid DESC LIMIT ?4"
        ))?;
        let rows = stmt.query_map(
            params![
                schedule_id.map(ScheduleId::as_str),
                workspace_id.map(WorkspaceId::as_str),
                state_text,
                to_i64(limit as u64),
            ],
            run_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn runs_in_state(&self, state: RunState) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs WHERE state=?1 ORDER BY queue_order_at_ms, id"
        ))?;
        let rows = stmt.query_map(params![enum_text(&state)?], run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn active_run_for_schedule(&self, schedule_id: &ScheduleId) -> StoreResult<Option<RunRow>> {
        let conn = self.lock()?;
        active_run_in(&conn, schedule_id)
    }

    pub fn count_runs_in_state(&self, state: RunState) -> StoreResult<u64> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM runs WHERE state=?1",
            params![enum_text(&state)?],
            |row| row.get(0),
        )?;
        Ok(to_u64(count))
    }

    /// Queued runs eligible to claim under store-level rules, oldest
    /// first (eligible-oldest, DES-G5-304): schedule switches on, no
    /// other active run for the schedule, no earlier queued run for the
    /// schedule, and no shared-workspace lock held by another running
    /// shared run. A blocked candidate never blocks later candidates.
    pub fn eligible_queued(&self) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT r.* FROM runs r \
             JOIN schedules s ON s.id=r.schedule_id \
             WHERE r.state='queued' AND s.enabled=1 AND s.paused=0 \
               AND NOT EXISTS (SELECT 1 FROM runs o WHERE o.id<>r.id \
                     AND o.schedule_id=r.schedule_id \
                     AND o.state IN ('running','needs_approval')) \
               AND NOT EXISTS (SELECT 1 FROM runs o WHERE o.id<>r.id \
                     AND o.schedule_id=r.schedule_id AND o.state='queued' \
                     AND (o.queue_order_at_ms<r.queue_order_at_ms \
                          OR (o.queue_order_at_ms=r.queue_order_at_ms AND o.id<r.id))) \
               AND (r.isolation<>'shared' OR NOT EXISTS (SELECT 1 FROM runs o \
                     WHERE o.id<>r.id AND o.workspace_id=r.workspace_id \
                       AND o.isolation='shared' AND o.state='running')) \
             ORDER BY r.queue_order_at_ms, r.id",
        )?;
        let rows = stmt.query_map([], run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Atomic claim: exactly one caller moves the row queued -> running.
    pub fn claim_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        wall_now_ms: i64,
        lease_expires_wall_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='running', claim_token=?2, lease_expires_at_ms=?3, \
             heartbeat_at_ms=?4, started_at_ms=?4 \
             WHERE id=?1 AND state='queued' AND claim_token IS NULL",
            params![
                run_id.as_str(),
                claim_token,
                lease_expires_wall_ms,
                wall_now_ms
            ],
        )? == 1)
    }

    pub fn heartbeat_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        wall_now_ms: i64,
        lease_expires_wall_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET heartbeat_at_ms=?3, lease_expires_at_ms=?4 \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                wall_now_ms,
                lease_expires_wall_ms
            ],
        )? == 1)
    }

    /// Records the session/worktree an executor opened for its attempt.
    pub fn record_attempt_session(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET session_id=COALESCE(?3, session_id), \
             worktree_id=COALESCE(?4, worktree_id) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                session_id.map(SessionId::as_str),
                worktree_id,
            ],
        )? == 1)
    }

    /// Settle guarded by `(run_id, claim_token)` (DES-G5-304).
    pub fn settle_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        fields: &SettleFields,
        finished_at_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state=?3, stop_reason=COALESCE(?4, stop_reason), \
             error=COALESCE(?5, error), finished_at_ms=?6, pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             session_id=COALESCE(?7, session_id), checkpoint_id=COALESCE(?8, checkpoint_id), \
             summary_item_id=COALESCE(?9, summary_item_id), \
             worktree_id=COALESCE(?10, worktree_id), changeset_id=COALESCE(?11, changeset_id), \
             merge_state=COALESCE(?12, merge_state), \
             turns_used=COALESCE(?13, turns_used), tokens_used=COALESCE(?14, tokens_used), \
             spent_usd=COALESCE(?15, spent_usd) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                enum_text(&fields.state)?,
                fields.stop_reason,
                fields.error,
                finished_at_ms,
                fields.session_id.as_ref().map(SessionId::as_str),
                fields.checkpoint_id,
                fields.summary_item_id.as_ref().map(|id| id.as_str()),
                fields.worktree_id,
                fields
                    .changeset_id
                    .as_ref()
                    .map(windagent_protocol::v3::ChangeSetId::as_str),
                fields
                    .merge_state
                    .map(|state| enum_text(&state))
                    .transpose()?,
                fields.turns_used.map(to_i64),
                fields.tokens_used.map(to_i64),
                fields.spent_usd,
            ],
        )? == 1)
    }

    /// running -> needs_approval, guarded by the attempt token.
    pub fn request_approval(
        &self,
        run_id: &RunId,
        claim_token: &str,
        pending: &PendingApproval,
        fields: &SettleFields,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='needs_approval', pending_approval=?3, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             session_id=COALESCE(?4, session_id), checkpoint_id=COALESCE(?5, checkpoint_id), \
             summary_item_id=COALESCE(?6, summary_item_id), worktree_id=COALESCE(?7, worktree_id), \
             turns_used=COALESCE(?8, turns_used), tokens_used=COALESCE(?9, tokens_used) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                serde_json::to_string(pending)?,
                fields.session_id.as_ref().map(SessionId::as_str),
                fields.checkpoint_id,
                fields.summary_item_id.as_ref().map(|id| id.as_str()),
                fields.worktree_id,
                fields.turns_used.map(to_i64),
                fields.tokens_used.map(to_i64),
            ],
        )? == 1)
    }

    /// Moves a run back to queued as a fresh attempt: counters and the
    /// previous attempt's session links are reset (DES-G5-303).
    pub fn requeue_run(
        &self,
        run_id: &RunId,
        from_state: RunState,
        new_attempt: u64,
        queue_order_at_ms: i64,
        clear_pending: bool,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='queued', attempt=?3, queue_order_at_ms=?4, \
             session_id=NULL, checkpoint_id=NULL, summary_item_id=NULL, \
             changeset_id=NULL, merge_state='none', worktree_id=NULL, \
             turns_used=0, tokens_used=0, spent_usd='0', stop_reason=NULL, error=NULL, \
             started_at_ms=NULL, finished_at_ms=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             pending_approval=CASE WHEN ?5 THEN NULL ELSE pending_approval END \
             WHERE id=?1 AND state=?2",
            params![
                run_id.as_str(),
                enum_text(&from_state)?,
                to_i64(new_attempt),
                queue_order_at_ms,
                clear_pending,
            ],
        )? == 1)
    }

    pub fn cancel_run(&self, run_id: &RunId, finished_at_ms: i64) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='cancelled', pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, finished_at_ms=?2 \
             WHERE id=?1 AND state IN ('queued','running','needs_approval','interrupted')",
            params![run_id.as_str(), finished_at_ms],
        )? == 1)
    }

    /// Records session/worktree/checkpoint opened for an attempt.
    pub fn record_attempt_details(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
        checkpoint_id: Option<&str>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET session_id=COALESCE(?3, session_id), \
             worktree_id=COALESCE(?4, worktree_id), checkpoint_id=COALESCE(?5, checkpoint_id) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                session_id.map(SessionId::as_str),
                worktree_id,
                checkpoint_id,
            ],
        )? == 1)
    }

    /// Atomic approvals/decide allow: validates `action_key` against the
    /// stored pending approval inside one IMMEDIATE transaction, appends
    /// it to `preapproved_keys`, and requeues the run as a fresh attempt.
    pub fn decide_pending(
        &self,
        run_id: &RunId,
        action_key: &str,
        new_attempt: u64,
        wall: i64,
    ) -> StoreResult<DecideOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT state, pending_approval, preapproved_keys FROM runs WHERE id=?1",
                params![run_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((state_text, pending_text, keys_text)) = row else {
            return Ok(DecideOutcome::NotFound);
        };
        let state: RunState =
            serde_json::from_str(&format!("\"{state_text}\"")).unwrap_or(RunState::Queued);
        if state != RunState::NeedsApproval {
            return Ok(DecideOutcome::NotPending);
        }
        let Some(pending_text) = pending_text else {
            return Ok(DecideOutcome::NotPending);
        };
        let pending: PendingApproval = match serde_json::from_str(&pending_text) {
            Ok(pending) => pending,
            Err(_) => return Ok(DecideOutcome::NotPending),
        };
        if pending.action_key != action_key {
            return Ok(DecideOutcome::Stale);
        }
        let mut keys: Vec<String> = serde_json::from_str(&keys_text).unwrap_or_default();
        if !keys.iter().any(|key| key == action_key) {
            keys.push(action_key.to_string());
        }
        let changed = tx.execute(
            "UPDATE runs SET state='queued', attempt=?3, queue_order_at_ms=?4, \
             session_id=NULL, checkpoint_id=NULL, summary_item_id=NULL, \
             changeset_id=NULL, merge_state='none', worktree_id=NULL, \
             turns_used=0, tokens_used=0, spent_usd='0', stop_reason=NULL, error=NULL, \
             started_at_ms=NULL, finished_at_ms=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, pending_approval=NULL, \
             preapproved_keys=?5 \
             WHERE id=?1 AND state='needs_approval'",
            params![
                run_id.as_str(),
                action_key,
                to_i64(new_attempt),
                wall,
                serde_json::to_string(&keys).unwrap_or_default(),
            ],
        )?;
        if changed != 1 {
            return Ok(DecideOutcome::NotPending);
        }
        tx.commit()?;
        Ok(DecideOutcome::Approved)
    }

    /// Removes consumed one-shot approval keys from a claimed running run.
    /// Other pre-approved keys (tool permissions) stay intact.
    pub fn consume_preapproved_keys(
        &self,
        run_id: &RunId,
        claim_token: &str,
        keys: &[String],
    ) -> StoreResult<bool> {
        if keys.is_empty() {
            return Ok(false);
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let keys_text: Option<String> = tx
            .query_row(
                "SELECT preapproved_keys FROM runs \
                 WHERE id=?1 AND state='running' AND claim_token=?2",
                params![run_id.as_str(), claim_token],
                |row| row.get(0),
            )
            .optional()?;
        let Some(keys_text) = keys_text else {
            return Ok(false);
        };
        let existing: Vec<String> = serde_json::from_str(&keys_text).unwrap_or_default();
        let remaining: Vec<String> = existing
            .into_iter()
            .filter(|key| !keys.contains(key))
            .collect();
        let changed = tx.execute(
            "UPDATE runs SET preapproved_keys=?3 \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                serde_json::to_string(&remaining).unwrap_or_default(),
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn count_runs_by_state(&self) -> StoreResult<std::collections::BTreeMap<RunState, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT state, COUNT(*) FROM runs GROUP BY state")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if let Ok(state) = serde_json::from_str::<RunState>(&format!("\"{state_text}\"")) {
                counts.insert(state, to_u64(count));
            }
        }
        Ok(counts)
    }

    /// Crash recovery: every still-running row becomes interrupted.
    pub fn interrupt_running(&self, finished_at_ms: i64) -> StoreResult<u64> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE runs SET state='interrupted', pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, finished_at_ms=?1 \
             WHERE state='running'",
            params![finished_at_ms],
        )?;
        Ok(to_u64(changed as i64))
    }

    pub(super) fn approval_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalEntry> {
        let category_text: String = row.get("category")?;
        Ok(ApprovalEntry {
            action_key: row.get("action_key")?,
            run_id: RunId::new(row.get::<_, String>("run_id")?),
            session_id: row
                .get::<_, Option<String>>("session_id")?
                .map(SessionId::new),
            schedule_id: row
                .get::<_, Option<String>>("schedule_id")?
                .map(ScheduleId::new),
            category: parse_company_enum(&category_text)?,
            reason: row.get("reason")?,
            details: row.get("details")?,
            dispatch_id: None,
            task_id: row
                .get::<_, Option<String>>("task_id")?
                .map(CompanyTaskId::new),
            review_of: row
                .get::<_, Option<String>>("review_of")?
                .map(CompanyTaskId::new),
            requested_by: row
                .get::<_, Option<String>>("requested_by")?
                .map(EmployeeId::new),
            since_at_ms: num(to_u64(row.get::<_, i64>("since_at_ms")?)),
        })
    }
}
