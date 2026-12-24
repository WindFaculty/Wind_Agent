//! Schedules: what runs when, and turning a due time into one queued run.

use std::sync::{Arc, MutexGuard};

use windagent_clock::cron;
use windagent_company_api::TaskKind;
use windagent_db::rusqlite::{self, Connection, OptionalExtension, TransactionBehavior, params};
use windagent_db::{Db, DbResult, Migration, ensure_columns, enum_text, opt_u64, to_i64, to_u64};
use windagent_redaction::redact_secrets;
use windagent_run_api::{NewRun, RunIsolation};
use windagent_schedule_api::{Schedule, SchedulePolicy, ScheduleTrigger, SessionReuse};
use windagent_session_api::SessionMode;
use windagent_types::{EmployeeId, ModelRef, RunId, RunState, SafeU64, ScheduleId, WorkspaceId};

pub const SECRET_PROMPT_WARNING: &str =
    "Prompt chứa mẫu giống bí mật đã biết; hãy chuyển sang biến môi trường hoặc credential.";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    paused INTEGER NOT NULL,
    trigger_kind TEXT NOT NULL,
    trigger_params TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    prompt TEXT NOT NULL,
    model_ref TEXT,
    mode TEXT NOT NULL,
    isolation TEXT NOT NULL,
    delegate_agents TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    per_run_max_turns INTEGER,
    per_run_max_tokens INTEGER,
    per_run_timeout_secs INTEGER,
    next_run_at_ms INTEGER,
    last_run_at_ms INTEGER,
    last_outcome TEXT,
    run_count INTEGER NOT NULL,
    skipped_count INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    employee_id TEXT,
    task_kinds TEXT NOT NULL DEFAULT '[\"work\"]',
    policy_max_runs_per_day INTEGER,
    policy_cooldown_secs INTEGER,
    policy_expires_at_ms INTEGER,
    session_reuse TEXT NOT NULL DEFAULT 'fresh',
    runs_today INTEGER NOT NULL DEFAULT 0,
    runs_day_key TEXT
);
CREATE INDEX IF NOT EXISTS schedules_due ON schedules(enabled, paused, next_run_at_ms);
";

const SCHEDULE_COLUMNS: &str = "id, name, enabled, paused, trigger_kind, trigger_params, \
    workspace_id, prompt, model_ref, mode, isolation, delegate_agents, mcp_servers, \
    per_run_max_turns, per_run_max_tokens, per_run_timeout_secs, next_run_at_ms, \
    last_run_at_ms, last_outcome, run_count, skipped_count, created_at_ms, updated_at_ms, \
    employee_id, task_kinds, policy_max_runs_per_day, policy_cooldown_secs, \
    policy_expires_at_ms, session_reuse, runs_today, runs_day_key";
/// Phase-4 schedule columns added to pre-existing databases: guarded
/// `ADD COLUMN` for any column missing from `PRAGMA table_info` (the
/// store previously had no migration step, only `CREATE IF NOT EXISTS`).
const PHASE4_SCHEDULE_COLUMNS: &[(&str, &str)] = &[
    ("employee_id", "employee_id TEXT"),
    (
        "task_kinds",
        "task_kinds TEXT NOT NULL DEFAULT '[\"work\"]'",
    ),
    ("policy_max_runs_per_day", "policy_max_runs_per_day INTEGER"),
    ("policy_cooldown_secs", "policy_cooldown_secs INTEGER"),
    ("policy_expires_at_ms", "policy_expires_at_ms INTEGER"),
    (
        "session_reuse",
        "session_reuse TEXT NOT NULL DEFAULT 'fresh'",
    ),
    ("runs_today", "runs_today INTEGER NOT NULL DEFAULT 0"),
    ("runs_day_key", "runs_day_key TEXT"),
];

const MIGRATIONS: &[Migration] = &[
    Migration::sql(1, SCHEMA_SQL),
    Migration::function(2, |tx| {
        ensure_columns(tx, "schedules", PHASE4_SCHEDULE_COLUMNS)
    }),
];

fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}

fn num(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

/// UTC calendar-day key (`YYYY-MM-DD`) for a wall timestamp, used by the
/// per-day run cap. Derived from the cron module's civil conversion.
fn utc_day_key(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000);
    let (year, month, day) = cron::civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn trigger_kind(trigger: &ScheduleTrigger) -> &'static str {
    match trigger {
        ScheduleTrigger::At { .. } => "at",
        ScheduleTrigger::Every { .. } => "every",
        ScheduleTrigger::Cron { .. } => "cron",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    pub id: ScheduleId,
    pub name: String,
    pub enabled: bool,
    pub paused: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u64>,
    pub per_run_max_tokens: Option<u64>,
    pub per_run_timeout_secs: Option<u64>,
    pub next_run_at_ms: Option<i64>,
    pub last_run_at_ms: Option<i64>,
    pub last_outcome: Option<RunState>,
    pub run_count: u64,
    pub skipped_count: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub employee_id: Option<EmployeeId>,
    pub task_kinds: Vec<TaskKind>,
    pub policy: SchedulePolicy,
    pub session_reuse: SessionReuse,
    /// Host-owned daily-cap counters (never caller-written): runs
    /// materialized on `runs_day_key` (UTC `YYYY-MM-DD`).
    pub runs_today: u64,
    pub runs_day_key: Option<String>,
}

impl ScheduleRow {
    /// Snapshot of the schedule configuration at materialize time.
    pub fn new_run(
        &self,
        id: RunId,
        due_at_ms: i64,
        catch_up: bool,
        queue_order_at_ms: i64,
    ) -> NewRun {
        NewRun {
            id,
            schedule_id: self.id.clone(),
            workspace_id: self.workspace_id.clone(),
            due_at_ms,
            catch_up,
            queue_order_at_ms,
            prompt: self.prompt.clone(),
            model_ref: self.model_ref.clone(),
            mode: self.mode,
            isolation: self.isolation,
            delegate_agents: self.delegate_agents.clone(),
            mcp_servers: self.mcp_servers.clone(),
            per_run_max_turns: self.per_run_max_turns,
            per_run_max_tokens: self.per_run_max_tokens,
            per_run_timeout_secs: self.per_run_timeout_secs,
        }
    }

    /// Wire DTO; `warnings` is derived server-side from the prompt
    /// (DES-G5-302, SEC-G5-109) and never stored.
    pub fn to_dto(&self) -> Schedule {
        let warnings = if redact_secrets(&self.prompt).1 {
            vec![SECRET_PROMPT_WARNING.to_string()]
        } else {
            Vec::new()
        };
        Schedule {
            id: Some(self.id.clone()),
            name: self.name.clone(),
            enabled: self.enabled,
            paused: self.paused,
            trigger: self.trigger.clone(),
            workspace_id: self.workspace_id.clone(),
            prompt: self.prompt.clone(),
            model_ref: self.model_ref.clone(),
            mode: self.mode,
            isolation: self.isolation,
            delegate_agents: self.delegate_agents.clone(),
            mcp_servers: self.mcp_servers.clone(),
            per_run_max_turns: self.per_run_max_turns.map(num),
            per_run_max_tokens: self.per_run_max_tokens.map(num),
            per_run_timeout_secs: self.per_run_timeout_secs.map(num),
            next_run_at_ms: self.next_run_at_ms.map(windagent_db::to_safe),
            last_run_at_ms: self.last_run_at_ms.map(windagent_db::to_safe),
            last_outcome: self.last_outcome,
            run_count: num(self.run_count),
            skipped_count: num(self.skipped_count),
            created_at_ms: windagent_db::to_safe(self.created_at_ms),
            updated_at_ms: windagent_db::to_safe(self.updated_at_ms),
            warnings,
            employee_id: self.employee_id.clone(),
            task_kinds: self.task_kinds.clone(),
            policy: self.policy.clone(),
            session_reuse: self.session_reuse,
        }
    }
}

/// The queue that due schedules fill. The first two run inside the transaction
/// that changes the schedule.
pub trait RunSink: Send + Sync {
    /// The run of this schedule that has not ended, if there is one.
    fn active(
        &self,
        conn: &Connection,
        schedule: &ScheduleId,
    ) -> DbResult<Option<(RunId, RunState)>>;
    fn insert(&self, conn: &Connection, run: &NewRun) -> DbResult<()>;
    /// The transaction that inserted the run is committed.
    fn queued(&self, run: &NewRun);
    /// Ends every run of a schedule that is about to go.
    fn cancel_all(&self, schedule: &ScheduleId) -> Result<(), String>;
}

impl ScheduleRow {
    /// The row of a schedule as the client sent it, with fresh counters.
    pub fn new(
        input: &Schedule,
        id: ScheduleId,
        next_run_at_ms: Option<i64>,
        now_ms: i64,
    ) -> ScheduleRow {
        ScheduleRow {
            id,
            name: input.name.clone(),
            enabled: input.enabled,
            paused: input.paused,
            trigger: input.trigger.clone(),
            workspace_id: input.workspace_id.clone(),
            prompt: input.prompt.clone(),
            model_ref: input.model_ref.clone(),
            mode: input.mode,
            isolation: input.isolation,
            delegate_agents: input.delegate_agents.clone(),
            mcp_servers: input.mcp_servers.clone(),
            per_run_max_turns: input.per_run_max_turns.map(|v| v.get()),
            per_run_max_tokens: input.per_run_max_tokens.map(|v| v.get()),
            per_run_timeout_secs: input.per_run_timeout_secs.map(|v| v.get()),
            next_run_at_ms,
            last_run_at_ms: None,
            last_outcome: None,
            run_count: 0,
            skipped_count: 0,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            employee_id: input.employee_id.clone(),
            task_kinds: input.task_kinds.clone(),
            policy: input.policy.clone(),
            session_reuse: input.session_reuse,
            runs_today: 0,
            runs_day_key: None,
        }
    }
}

/// Result of one atomic materialization attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeOutcome {
    Materialized(Box<NewRun>),
    Skipped,
    /// Schedule gone, disabled/paused, not due, or a concurrent edit
    /// changed the expected due time; a later tick re-evaluates it.
    NotDue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunNowOutcome {
    Inserted(Box<NewRun>),
    ScheduleMissing,
    Active(RunId, RunState),
}

/// Whether the schedule exists and is switched on, inside a transaction of the
/// caller.
pub fn is_open(conn: &Connection, id: &ScheduleId) -> DbResult<bool> {
    let schedule = schedule_by_id(conn, id)?;
    Ok(schedule.is_some_and(|schedule| schedule.enabled && !schedule.paused))
}

fn schedule_by_id(conn: &Connection, id: &ScheduleId) -> DbResult<Option<ScheduleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], schedule_from_row)
        .optional()
        .map_err(Into::into)
}

fn schedule_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRow> {
    let trigger_params: String = row.get("trigger_params")?;
    let trigger: ScheduleTrigger = serde_json::from_str(&trigger_params).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let model_ref_text: Option<String> = row.get("model_ref")?;
    let model_ref = match &model_ref_text {
        Some(text) => Some(serde_json::from_str(text).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?),
        None => None,
    };
    let mode_text: String = row.get("mode")?;
    let isolation_text: String = row.get("isolation")?;
    let delegate_text: String = row.get("delegate_agents")?;
    let mcp_text: String = row.get("mcp_servers")?;
    let last_outcome_text: Option<String> = row.get("last_outcome")?;
    Ok(ScheduleRow {
        id: ScheduleId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        paused: row.get::<_, i64>("paused")? != 0,
        trigger,
        workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
        prompt: row.get("prompt")?,
        model_ref,
        mode: serde_json::from_str(&format!("\"{mode_text}\"")).unwrap_or_default(),
        isolation: serde_json::from_str(&format!("\"{isolation_text}\"")).unwrap_or_default(),
        delegate_agents: serde_json::from_str(&delegate_text).unwrap_or_default(),
        mcp_servers: serde_json::from_str(&mcp_text).unwrap_or_default(),
        per_run_max_turns: opt_u64(row.get("per_run_max_turns")?),
        per_run_max_tokens: opt_u64(row.get("per_run_max_tokens")?),
        per_run_timeout_secs: opt_u64(row.get("per_run_timeout_secs")?),
        next_run_at_ms: row.get("next_run_at_ms")?,
        last_run_at_ms: row.get("last_run_at_ms")?,
        last_outcome: match &last_outcome_text {
            Some(text) => serde_json::from_str(&format!("\"{text}\"")).ok(),
            None => None,
        },
        run_count: to_u64(row.get::<_, i64>("run_count")?),
        skipped_count: to_u64(row.get::<_, i64>("skipped_count")?),
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
        employee_id: row
            .get::<_, Option<String>>("employee_id")?
            .map(EmployeeId::new),
        task_kinds: serde_json::from_str(&row.get::<_, String>("task_kinds")?)
            .unwrap_or_else(|_| vec![TaskKind::Work]),
        policy: SchedulePolicy {
            max_runs_per_day: opt_u64(row.get("policy_max_runs_per_day")?).map(num),
            cooldown_secs: opt_u64(row.get("policy_cooldown_secs")?).map(num),
            expires_at_ms: opt_u64(row.get("policy_expires_at_ms")?).map(num),
        },
        session_reuse: serde_json::from_str(&format!(
            "\"{}\"",
            row.get::<_, String>("session_reuse")?
        ))
        .unwrap_or_default(),
        runs_today: to_u64(row.get::<_, i64>("runs_today")?),
        runs_day_key: row.get("runs_day_key")?,
    })
}

/// Writes a new row inside a transaction of the caller.
pub fn insert_schedule(conn: &Connection, row: &ScheduleRow) -> DbResult<()> {
    conn.execute(
        &format!("INSERT INTO schedules ({SCHEDULE_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)"),
        params![
            row.id.as_str(),
            row.name.as_str(),
            i64::from(row.enabled),
            i64::from(row.paused),
            trigger_kind(&row.trigger),
            serde_json::to_string(&row.trigger).unwrap_or_default(),
            row.workspace_id.as_str(),
            row.prompt.as_str(),
            row.model_ref
                .as_ref()
                .map(|model| serde_json::to_string(model).unwrap_or_default()),
            bare(&row.mode),
            bare(&row.isolation),
            serde_json::to_string(&row.delegate_agents).unwrap_or_default(),
            serde_json::to_string(&row.mcp_servers).unwrap_or_default(),
            row.per_run_max_turns.map(to_i64),
            row.per_run_max_tokens.map(to_i64),
            row.per_run_timeout_secs.map(to_i64),
            row.next_run_at_ms,
            row.last_run_at_ms,
            row.last_outcome.map(|state| bare(&state)),
            to_i64(row.run_count),
            to_i64(row.skipped_count),
            row.created_at_ms,
            row.updated_at_ms,
            row.employee_id.as_ref().map(EmployeeId::as_str),
            serde_json::to_string(&row.task_kinds).unwrap_or_default(),
            row.policy.max_runs_per_day.map(|value| to_i64(value.get())),
            row.policy.cooldown_secs.map(|value| to_i64(value.get())),
            row.policy.expires_at_ms.map(|value| to_i64(value.get())),
            bare(&row.session_reuse),
            to_i64(row.runs_today),
            row.runs_day_key.as_deref(),
        ],
    )?;
    Ok(())
}

/// The schedules, in the database that all background work shares.
pub struct ScheduleStore {
    db: Arc<Db>,
}

impl ScheduleStore {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        db.migrate("schedule", MIGRATIONS)?;
        Ok(Self { db })
    }

    fn lock(&self) -> DbResult<MutexGuard<'_, Connection>> {
        self.db.lock()
    }

    /// Queues a run now, whatever the schedule says, unless one is active.
    pub fn run_now(
        &self,
        id: &ScheduleId,
        run_id: RunId,
        now_ms: i64,
        runs: &dyn RunSink,
    ) -> DbResult<RunNowOutcome> {
        self.db.immediate(|tx| {
            let Some(schedule) = schedule_by_id(tx, id)? else {
                return Ok(RunNowOutcome::ScheduleMissing);
            };
            if let Some((run_id, state)) = runs.active(tx, id)? {
                return Ok(RunNowOutcome::Active(run_id, state));
            }
            let run = schedule.new_run(run_id, now_ms, false, now_ms);
            runs.insert(tx, &run)?;
            Ok(RunNowOutcome::Inserted(Box::new(run)))
        })
    }

    pub fn insert(&self, row: &ScheduleRow) -> DbResult<()> {
        insert_schedule(&*self.lock()?, row)
    }

    /// Updates only the caller-owned schedule fields (never counters or
    /// last-outcome, which materialize/settle own). With `preserve_next`
    /// the stored `next_run_at_ms` is left untouched, so an edit cannot
    /// revert a next due time a concurrent tick just advanced.
    pub fn update(&self, row: &ScheduleRow, preserve_next: bool) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE schedules SET name=?2, enabled=?3, paused=?4, trigger_kind=?5, \
             trigger_params=?6, workspace_id=?7, prompt=?8, model_ref=?9, mode=?10, \
             isolation=?11, delegate_agents=?12, mcp_servers=?13, per_run_max_turns=?14, \
             per_run_max_tokens=?15, per_run_timeout_secs=?16, \
             next_run_at_ms=CASE WHEN ?18 THEN next_run_at_ms ELSE ?17 END, \
             updated_at_ms=?19, employee_id=?20, task_kinds=?21, \
             policy_max_runs_per_day=?22, policy_cooldown_secs=?23, \
             policy_expires_at_ms=?24, session_reuse=?25 WHERE id=?1",
            params![
                row.id.as_str(),
                row.name.as_str(),
                i64::from(row.enabled),
                i64::from(row.paused),
                trigger_kind(&row.trigger),
                serde_json::to_string(&row.trigger).unwrap_or_default(),
                row.workspace_id.as_str(),
                row.prompt.as_str(),
                row.model_ref
                    .as_ref()
                    .map(|model| serde_json::to_string(model).unwrap_or_default()),
                bare(&row.mode),
                bare(&row.isolation),
                serde_json::to_string(&row.delegate_agents).unwrap_or_default(),
                serde_json::to_string(&row.mcp_servers).unwrap_or_default(),
                row.per_run_max_turns.map(to_i64),
                row.per_run_max_tokens.map(to_i64),
                row.per_run_timeout_secs.map(to_i64),
                row.next_run_at_ms,
                preserve_next,
                row.updated_at_ms,
                row.employee_id.as_ref().map(EmployeeId::as_str),
                serde_json::to_string(&row.task_kinds).unwrap_or_default(),
                row.policy.max_runs_per_day.map(|value| to_i64(value.get())),
                row.policy.cooldown_secs.map(|value| to_i64(value.get())),
                row.policy.expires_at_ms.map(|value| to_i64(value.get())),
                bare(&row.session_reuse),
            ],
        )? == 1)
    }

    /// Toggles only `paused` (+ `updated_at_ms`); never writes the rest
    /// of a possibly stale schedule snapshot.
    pub fn set_paused(&self, id: &ScheduleId, paused: bool, updated_at_ms: i64) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE schedules SET paused=?2, updated_at_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(paused), updated_at_ms],
        )? == 1)
    }

    pub fn get(&self, id: &ScheduleId) -> DbResult<Option<ScheduleRow>> {
        schedule_by_id(&*self.lock()?, id)
    }

    pub fn list(&self, workspace_id: Option<&WorkspaceId>) -> DbResult<Vec<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules \
             WHERE (?1 IS NULL OR workspace_id=?1) ORDER BY created_at_ms, id"
        ))?;
        let rows = stmt.query_map(
            params![workspace_id.map(WorkspaceId::as_str)],
            schedule_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete(&self, id: &ScheduleId) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM schedules WHERE id=?1", params![id.as_str()])? == 1)
    }

    /// Enabled, unpaused schedules whose next due time has arrived.
    pub fn due(&self, now_ms: i64) -> DbResult<Vec<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules \
             WHERE enabled=1 AND paused=0 AND next_run_at_ms IS NOT NULL \
               AND next_run_at_ms<=?1 \
             ORDER BY next_run_at_ms, id"
        ))?;
        let rows = stmt.query_map(params![now_ms], schedule_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Materializes one due occurrence in a single IMMEDIATE transaction
    /// (DES-G5-304): the schedule is re-read inside the transaction, the
    /// active-run check and the conditional schedule UPDATE (expected
    /// `next_run_at_ms`, exactly one row) run there too, and the run row
    /// is inserted from the fresh snapshot. `compute` maps the fresh
    /// schedule to `(next_run_at_ms, catch_up)`; its error is a
    /// per-schedule failure (inner `Err`), not a store failure.
    pub fn materialize<F>(
        &self,
        schedule_id: &ScheduleId,
        wall: i64,
        run_id: RunId,
        runs: &dyn RunSink,
        compute: F,
    ) -> DbResult<Result<MaterializeOutcome, String>>
    where
        F: FnOnce(&ScheduleRow) -> Result<(Option<i64>, bool), String>,
    {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(schedule) = schedule_by_id(&tx, schedule_id)? else {
            return Ok(Ok(MaterializeOutcome::NotDue));
        };
        if !schedule.enabled || schedule.paused {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        let Some(fired) = schedule.next_run_at_ms else {
            return Ok(Ok(MaterializeOutcome::NotDue));
        };
        if fired > wall {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        // Policy bounds (Phase 4), enforced inside this transaction
        // before any run is inserted; every block returns `Skipped`
        // after its guarded schedule UPDATE.
        if let Some(expires) = schedule.policy.expires_at_ms
            && to_i64(expires.get()) <= wall
        {
            let changed = tx.execute(
                "UPDATE schedules SET enabled=0, updated_at_ms=?2 \
                 WHERE id=?1 AND next_run_at_ms=?3",
                params![schedule_id.as_str(), wall, fired],
            )?;
            if changed != 1 {
                return Ok(Ok(MaterializeOutcome::NotDue));
            }
            tx.commit()?;
            return Ok(Ok(MaterializeOutcome::Skipped));
        }
        if let (Some(cooldown), Some(last)) =
            (schedule.policy.cooldown_secs, schedule.last_run_at_ms)
        {
            let cooldown_end = last.saturating_add(to_i64(cooldown.get()).saturating_mul(1_000));
            if wall < cooldown_end {
                let next_slot = fired.max(cooldown_end);
                let changed = tx.execute(
                    "UPDATE schedules SET next_run_at_ms=?2, updated_at_ms=?3 \
                     WHERE id=?1 AND next_run_at_ms=?4",
                    params![schedule_id.as_str(), next_slot, wall, fired],
                )?;
                if changed != 1 {
                    return Ok(Ok(MaterializeOutcome::NotDue));
                }
                tx.commit()?;
                return Ok(Ok(MaterializeOutcome::Skipped));
            }
        }
        let (next, catch_up) = match compute(&schedule) {
            Ok(value) => value,
            Err(error) => return Ok(Err(error)),
        };
        let today = utc_day_key(wall);
        let runs_today = if schedule.runs_day_key.as_deref() == Some(today.as_str()) {
            schedule.runs_today
        } else {
            0
        };
        if let Some(max_runs) = schedule.policy.max_runs_per_day
            && runs_today >= max_runs.get()
        {
            let changed = tx.execute(
                "UPDATE schedules SET next_run_at_ms=?2, runs_today=?3, \
                 runs_day_key=?4, updated_at_ms=?5 WHERE id=?1 AND next_run_at_ms=?6",
                params![
                    schedule_id.as_str(),
                    next,
                    to_i64(runs_today),
                    today,
                    wall,
                    fired,
                ],
            )?;
            if changed != 1 {
                return Ok(Ok(MaterializeOutcome::NotDue));
            }
            tx.commit()?;
            return Ok(Ok(MaterializeOutcome::Skipped));
        }
        if runs.active(&tx, schedule_id)?.is_some() {
            let changed = tx.execute(
                "UPDATE schedules SET next_run_at_ms=?2, skipped_count=?3, \
                 updated_at_ms=?4 WHERE id=?1 AND next_run_at_ms=?5",
                params![
                    schedule_id.as_str(),
                    next,
                    to_i64(schedule.skipped_count + 1),
                    wall,
                    fired,
                ],
            )?;
            if changed != 1 {
                return Ok(Ok(MaterializeOutcome::NotDue));
            }
            tx.commit()?;
            return Ok(Ok(MaterializeOutcome::Skipped));
        }
        let run = schedule.new_run(run_id, fired, catch_up, wall);
        let changed = tx.execute(
            "UPDATE schedules SET next_run_at_ms=?2, run_count=?3, \
             last_run_at_ms=?4, updated_at_ms=?4, runs_today=?6, runs_day_key=?7 \
             WHERE id=?1 AND next_run_at_ms=?5",
            params![
                schedule_id.as_str(),
                next,
                to_i64(schedule.run_count + 1),
                wall,
                fired,
                to_i64(runs_today + 1),
                today,
            ],
        )?;
        if changed != 1 {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        runs.insert(&tx, &run)?;
        tx.commit()?;
        Ok(Ok(MaterializeOutcome::Materialized(Box::new(run))))
    }

    pub fn mark_outcome(
        &self,
        schedule_id: &ScheduleId,
        outcome: RunState,
        at_ms: i64,
    ) -> DbResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE schedules SET last_outcome=?2, last_run_at_ms=?3 WHERE id=?1",
            params![schedule_id.as_str(), enum_text(&outcome)?, at_ms],
        )?;
        Ok(())
    }

    /// Earliest next due time among enabled, unpaused schedules.
    pub fn next_due(&self) -> DbResult<Option<i64>> {
        let conn = self.lock()?;
        let next: Option<i64> = conn.query_row(
            "SELECT MIN(next_run_at_ms) FROM schedules WHERE enabled=1 AND paused=0",
            [],
            |row| row.get(0),
        )?;
        Ok(next)
    }
}
