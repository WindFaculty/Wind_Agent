//! SQLite store for schedules and runs (DES-G5-302/303, ADR-G5-010).
//!
//! One WAL database beside the budget ledger. All state changes are short
//! guarded updates; claim and settle match on `claim_token` so a stale
//! attempt can never overwrite a newer one.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_protocol::{
    redaction::redact_secrets,
    v3::{
        ApprovalEntry, ChangeSetId, CompanyTask, CompanyTaskId, ConnectorAccount, Department,
        DepartmentId, EmployeeId, EmployeeProfile, EvalResult, EvalRun, EvalSuite, Goal, GoalId,
        GoalState, MergeState, ModelRef, PendingApproval, Project, ProjectId, RunDetail, RunId,
        RunIsolation, RunState, Schedule, ScheduleId, SchedulePolicy, ScheduleTrigger, SessionId,
        SessionMode, SessionReuse, SkillBinding, SkillVersion, TaskCheckout, TaskKind, TaskReview,
        TaskState, WorkspaceId, WorktreeRegistryEntry, WorktreeState,
    },
};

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
CREATE TABLE IF NOT EXISTS company_departments (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT,
    path TEXT NOT NULL,
    enabled INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS company_employees (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    title TEXT NOT NULL,
    department_id TEXT NOT NULL,
    reports_to TEXT,
    role_template TEXT NOT NULL,
    harness TEXT NOT NULL,
    model_policy TEXT NOT NULL,
    skills TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    acp_agents TEXT NOT NULL,
    connector_accounts TEXT NOT NULL,
    execution TEXT NOT NULL,
    vm TEXT,
    max_parallel_runs INTEGER NOT NULL,
    autonomy TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_employees_department ON company_employees(department_id);
CREATE TABLE IF NOT EXISTS company_goals (
    id TEXT PRIMARY KEY,
    parent_id TEXT,
    title TEXT NOT NULL,
    statement TEXT NOT NULL,
    done_criteria TEXT NOT NULL,
    owner TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_goals_state ON company_goals(state);
CREATE TABLE IF NOT EXISTS company_tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    goal_id TEXT NOT NULL,
    parent_id TEXT,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    brief TEXT NOT NULL,
    acceptance TEXT NOT NULL,
    assignee TEXT,
    department_id TEXT,
    state TEXT NOT NULL,
    depends_on TEXT NOT NULL,
    checkout_run_id TEXT,
    checkout_employee_id TEXT,
    checkout_claim_token TEXT,
    checkout_lease_expires_at_ms INTEGER,
    review_of TEXT,
    worktree_id TEXT,
    changeset_id TEXT,
    review TEXT,
    resolved_model TEXT,
    attempt INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_tasks_goal_state ON company_tasks(goal_id, state);
CREATE INDEX IF NOT EXISTS company_tasks_state ON company_tasks(state);
CREATE INDEX IF NOT EXISTS company_tasks_checkout_token ON company_tasks(checkout_claim_token);
CREATE INDEX IF NOT EXISTS company_tasks_checkout_run ON company_tasks(checkout_run_id);
CREATE TABLE IF NOT EXISTS company_projects (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL,
    name TEXT NOT NULL,
    instructions_path TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_projects_goal ON company_projects(goal_id);
CREATE TABLE IF NOT EXISTS company_task_deps (
    task_id TEXT NOT NULL,
    depends_on_id TEXT NOT NULL,
    PRIMARY KEY (task_id, depends_on_id)
);
CREATE INDEX IF NOT EXISTS company_task_deps_depends_on ON company_task_deps(depends_on_id);
CREATE TABLE IF NOT EXISTS company_approvals (
    action_key TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    session_id TEXT,
    schedule_id TEXT,
    category TEXT NOT NULL,
    reason TEXT NOT NULL,
    details TEXT NOT NULL,
    task_id TEXT,
    review_of TEXT,
    requested_by TEXT,
    since_at_ms INTEGER NOT NULL,
    workspace_id TEXT
);
CREATE INDEX IF NOT EXISTS company_approvals_since ON company_approvals(since_at_ms);
CREATE TABLE IF NOT EXISTS company_connectors (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    credential_target TEXT NOT NULL,
    owner_employee TEXT,
    enabled INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS catalog_teams (
    key TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    installed_ms INTEGER NOT NULL,
    uninstalled_ms INTEGER
);
CREATE TABLE IF NOT EXISTS catalog_members (
    team_key TEXT NOT NULL,
    employee_id TEXT NOT NULL,
    PRIMARY KEY (team_key, employee_id)
);
CREATE TABLE IF NOT EXISTS catalog_schedules (
    team_key TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    PRIMARY KEY (team_key, schedule_id)
);
CREATE TABLE IF NOT EXISTS skill_versions (
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    body TEXT NOT NULL,
    note TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (name, version)
);
CREATE INDEX IF NOT EXISTS skill_versions_name_created ON skill_versions(name, created_ms);
CREATE TABLE IF NOT EXISTS skill_heads (
    name TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_bindings (
    employee_id TEXT NOT NULL,
    skill TEXT NOT NULL,
    version TEXT NOT NULL,
    override_reason TEXT NOT NULL,
    PRIMARY KEY (employee_id, skill)
);
CREATE TABLE IF NOT EXISTS eval_suites (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    cases_json TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_runs (
    id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL,
    skill_version TEXT,
    employee_id TEXT NOT NULL,
    model_ref TEXT NOT NULL,
    state TEXT NOT NULL,
    case_ids_json TEXT NOT NULL DEFAULT '[]',
    results_json TEXT NOT NULL,
    spent_usd TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    created_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS eval_runs_employee_state ON eval_runs(employee_id, state);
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

fn ensure_columns(conn: &Connection, table: &str, columns: &[(&str, &str)]) -> StoreResult<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (name, ddl) in columns {
        if !existing.iter().any(|column| column == name) {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
        }
    }
    Ok(())
}

fn ensure_schedule_columns(conn: &Connection) -> StoreResult<()> {
    ensure_columns(conn, "schedules", PHASE4_SCHEDULE_COLUMNS)
}

fn ensure_company_columns(conn: &Connection) -> StoreResult<()> {
    ensure_columns(
        conn,
        "company_tasks",
        &[("resolved_model", "resolved_model TEXT")],
    )?;
    ensure_columns(
        conn,
        "company_approvals",
        &[("workspace_id", "workspace_id TEXT")],
    )?;
    ensure_columns(
        conn,
        "eval_runs",
        &[
            ("case_ids_json", "case_ids_json TEXT NOT NULL DEFAULT '[]'"),
            ("notes", "notes TEXT NOT NULL DEFAULT ''"),
        ],
    )
}

/// UTC calendar-day key (`YYYY-MM-DD`) for a wall timestamp, used by the
/// per-day run cap. Derived from the cron module's civil conversion.
fn utc_day_key(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000);
    let (year, month, day) = crate::cron::civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

const RUN_COLUMNS: &str = "id, schedule_id, state, due_at_ms, catch_up, session_id, attempt, \
    claim_token, pending_approval, preapproved_keys, queue_order_at_ms, prompt, model_ref, \
    workspace_id, mode, isolation, delegate_agents, mcp_servers, per_run_max_turns, \
    per_run_max_tokens, per_run_timeout_secs, lease_expires_at_ms, heartbeat_at_ms, \
    checkpoint_id, summary_item_id, worktree_id, changeset_id, merge_state, turns_used, \
    tokens_used, spent_usd, stop_reason, error, started_at_ms, finished_at_ms";
pub(crate) const DEPARTMENT_COLUMNS: &str = "id, name, parent_id, path, enabled";
pub(crate) const EMPLOYEE_COLUMNS: &str = "id, name, title, department_id, reports_to, role_template, \
    harness, model_policy, skills, mcp_servers, acp_agents, connector_accounts, execution, vm, \
    max_parallel_runs, autonomy, enabled, created_ms, updated_ms";
pub(crate) const GOAL_COLUMNS: &str = "id, parent_id, title, statement, done_criteria, owner, state, \
    created_ms, updated_ms";
pub(crate) const COMPANY_TASK_COLUMNS: &str = "id, project_id, goal_id, parent_id, kind, title, brief, \
    acceptance, assignee, department_id, state, depends_on, checkout_run_id, \
    checkout_employee_id, checkout_claim_token, checkout_lease_expires_at_ms, review_of, \
    worktree_id, changeset_id, review, attempt, created_ms, updated_ms";
pub(crate) const PROJECT_COLUMNS: &str =
    "id, goal_id, name, instructions_path, state, created_ms, updated_ms";
const CONNECTOR_COLUMNS: &str = "id, label, kind, credential_target, owner_employee, enabled";

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Lock,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "scheduler sqlite: {error}"),
            Self::Json(error) => write!(formatter, "scheduler json: {error}"),
            Self::Io(error) => write!(formatter, "scheduler io: {error}"),
            Self::Lock => formatter.write_str("scheduler store lock poisoned"),
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

fn opt_u64(value: Option<i64>) -> Option<u64> {
    value.map(to_u64)
}

/// Bare snake_case text for enum columns (stored without JSON quotes).
fn enum_text<T: serde::Serialize>(value: &T) -> StoreResult<String> {
    Ok(serde_json::to_string(value)?.trim_matches('"').to_string())
}

fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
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
            next_run_at_ms: self.next_run_at_ms.map(num_i64),
            last_run_at_ms: self.last_run_at_ms.map(num_i64),
            last_outcome: self.last_outcome,
            run_count: num(self.run_count),
            skipped_count: num(self.skipped_count),
            created_at_ms: num_i64(self.created_at_ms),
            updated_at_ms: num_i64(self.updated_at_ms),
            warnings,
            employee_id: self.employee_id.clone(),
            task_kinds: self.task_kinds.clone(),
            policy: self.policy.clone(),
            session_reuse: self.session_reuse,
        }
    }
}

fn num(value: u64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(value)
}

fn num_i64(value: i64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(to_u64(value))
}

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

/// Outcome of an atomic review finalize transition (requeue or escalation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeReviewOutcome {
    Applied,
    /// The review task was no longer owned by the claim token.
    ReviewNotOwned,
    /// The work task was not waiting in review (requeue rolled back).
    WorkNotReview,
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

/// Result of one atomic materialization attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeOutcome {
    Materialized(Box<RunRow>),
    Skipped,
    /// Schedule gone, disabled/paused, not due, or a concurrent edit
    /// changed the expected due time; a later tick re-evaluates it.
    NotDue,
}

/// Result of an atomic run-now insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertRunOutcome {
    Inserted,
    ScheduleMissing,
    Active(Box<RunRow>),
}

fn schedule_by_id(conn: &Connection, id: &ScheduleId) -> StoreResult<Option<ScheduleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], schedule_from_row)
        .optional()
        .map_err(Into::into)
}

fn active_run_in(conn: &Connection, schedule_id: &ScheduleId) -> StoreResult<Option<RunRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM runs \
         WHERE schedule_id=?1 AND state IN ('queued','running','needs_approval') \
         ORDER BY queue_order_at_ms, id LIMIT 1"
    ))?;
    stmt.query_row(params![schedule_id.as_str()], run_from_row)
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

fn json_or<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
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

fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorktreeRow> {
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

fn json_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn parse_company_json<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn parse_company_enum<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    parse_company_json(&format!("\"{text}\""))
}

pub(crate) fn department_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Department> {
    Ok(Department {
        id: DepartmentId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        parent_id: row
            .get::<_, Option<String>>("parent_id")?
            .map(DepartmentId::new),
        path: row.get("path")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
    })
}

pub(crate) fn employee_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EmployeeProfile> {
    Ok(EmployeeProfile {
        id: EmployeeId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        title: row.get("title")?,
        department_id: DepartmentId::new(row.get::<_, String>("department_id")?),
        reports_to: row
            .get::<_, Option<String>>("reports_to")?
            .map(EmployeeId::new),
        role_template: row.get("role_template")?,
        harness: parse_company_json(&row.get::<_, String>("harness")?)?,
        model_policy: parse_company_json(&row.get::<_, String>("model_policy")?)?,
        skills: parse_company_json(&row.get::<_, String>("skills")?)?,
        mcp_servers: parse_company_json(&row.get::<_, String>("mcp_servers")?)?,
        acp_agents: parse_company_json(&row.get::<_, String>("acp_agents")?)?,
        connector_accounts: parse_company_json(&row.get::<_, String>("connector_accounts")?)?,
        execution: parse_company_enum(&row.get::<_, String>("execution")?)?,
        vm: match row.get::<_, Option<String>>("vm")? {
            Some(text) => Some(parse_company_json(&text)?),
            None => None,
        },
        max_parallel_runs: num(to_u64(row.get::<_, i64>("max_parallel_runs")?)),
        autonomy: parse_company_enum(&row.get::<_, String>("autonomy")?)?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn goal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: GoalId::new(row.get::<_, String>("id")?),
        parent_id: row.get::<_, Option<String>>("parent_id")?.map(GoalId::new),
        title: row.get("title")?,
        statement: row.get("statement")?,
        done_criteria: parse_company_json(&row.get::<_, String>("done_criteria")?)?,
        owner: row.get("owner")?,
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId::new(row.get::<_, String>("id")?),
        goal_id: GoalId::new(row.get::<_, String>("goal_id")?),
        name: row.get("name")?,
        instructions_path: row.get("instructions_path")?,
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
    })
}

pub(crate) fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CompanyTask> {
    let checkout_run: Option<String> = row.get("checkout_run_id")?;
    let checkout_employee: Option<String> = row.get("checkout_employee_id")?;
    let checkout_token: Option<String> = row.get("checkout_claim_token")?;
    let checkout = match (checkout_run, checkout_employee, checkout_token) {
        (Some(run_id), Some(employee_id), Some(claim_token)) => Some(TaskCheckout {
            run_id: RunId::new(run_id),
            employee_id: EmployeeId::new(employee_id),
            claim_token,
            lease_expires_at_ms: num(to_u64(
                row.get::<_, Option<i64>>("checkout_lease_expires_at_ms")?
                    .unwrap_or(0),
            )),
        }),
        _ => None,
    };
    Ok(CompanyTask {
        id: CompanyTaskId::new(row.get::<_, String>("id")?),
        project_id: row
            .get::<_, Option<String>>("project_id")?
            .map(ProjectId::new),
        goal_id: GoalId::new(row.get::<_, String>("goal_id")?),
        parent_id: row
            .get::<_, Option<String>>("parent_id")?
            .map(CompanyTaskId::new),
        kind: parse_company_enum(&row.get::<_, String>("kind")?)?,
        title: row.get("title")?,
        brief: row.get("brief")?,
        acceptance: parse_company_json(&row.get::<_, String>("acceptance")?)?,
        assignee: row
            .get::<_, Option<String>>("assignee")?
            .map(EmployeeId::new),
        department_id: row
            .get::<_, Option<String>>("department_id")?
            .map(DepartmentId::new),
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
        depends_on: parse_company_json(&row.get::<_, String>("depends_on")?)?,
        checkout,
        review_of: row
            .get::<_, Option<String>>("review_of")?
            .map(CompanyTaskId::new),
        worktree_id: row.get("worktree_id")?,
        changeset_id: row
            .get::<_, Option<String>>("changeset_id")?
            .map(ChangeSetId::new),
        review: match row.get::<_, Option<String>>("review")? {
            Some(text) => Some(parse_company_json(&text)?),
            None => None,
        },
        attempt: num(to_u64(row.get::<_, i64>("attempt")?)),
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

fn connector_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConnectorAccount> {
    Ok(ConnectorAccount {
        id: row.get("id")?,
        label: row.get("label")?,
        kind: row.get("kind")?,
        credential_target: row.get("credential_target")?,
        owner_employee: row
            .get::<_, Option<String>>("owner_employee")?
            .map(EmployeeId::new),
        enabled: row.get::<_, i64>("enabled")? != 0,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogTeamRow {
    pub key: String,
    pub version: String,
    pub installed_ms: i64,
    pub uninstalled_ms: Option<i64>,
}

/// Rows written in one catalog install transaction (Phase 8).
#[derive(Debug, Clone, Default)]
pub struct CatalogInstallRows {
    pub departments: Vec<Department>,
    pub employees: Vec<EmployeeProfile>,
    pub connectors: Vec<ConnectorAccount>,
    pub schedules: Vec<ScheduleRow>,
}

pub struct SchedulerStore {
    conn: Mutex<Connection>,
}

impl SchedulerStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(StoreError::Io)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;",
        )?;
        conn.execute_batch(SCHEMA_SQL)?;
        ensure_schedule_columns(&conn)?;
        ensure_company_columns(&conn)?;
        crate::session_config::ensure_schema(&conn)?;
        crate::orchestration::store::ensure_schema(&conn)?;
        crate::scheduler::trigger::ensure_schema(&conn)?;
        crate::scheduler::company_orch::store::ensure_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> StoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::Lock)
    }

    /// Runs `f` on the shared connection under the store lock; used by the
    /// orchestration tables that live in this same SQLite database.
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let conn = self.lock()?;
        f(&conn)
    }

    // -- schedules -------------------------------------------------------

    pub fn insert_schedule(&self, row: &ScheduleRow) -> StoreResult<()> {
        let conn = self.lock()?;
        write_schedule(&conn, row)
    }

    /// Updates only the caller-owned schedule fields (never counters or
    /// last-outcome, which materialize/settle own). With `preserve_next`
    /// the stored `next_run_at_ms` is left untouched, so an edit cannot
    /// revert a next due time a concurrent tick just advanced.
    pub fn update_schedule(&self, row: &ScheduleRow, preserve_next: bool) -> StoreResult<bool> {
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
    pub fn set_schedule_paused(
        &self,
        id: &ScheduleId,
        paused: bool,
        updated_at_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE schedules SET paused=?2, updated_at_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(paused), updated_at_ms],
        )? == 1)
    }

    pub fn get_schedule(&self, id: &ScheduleId) -> StoreResult<Option<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], schedule_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_schedules(
        &self,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<Vec<ScheduleRow>> {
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

    pub fn delete_schedule(&self, id: &ScheduleId) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM schedules WHERE id=?1", params![id.as_str()])? == 1)
    }

    /// Enabled, unpaused schedules whose next due time has arrived.
    pub fn due_schedules(&self, now_ms: i64) -> StoreResult<Vec<ScheduleRow>> {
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
    pub fn materialize_one<F>(
        &self,
        schedule_id: &ScheduleId,
        wall: i64,
        run_id: RunId,
        compute: F,
    ) -> StoreResult<Result<MaterializeOutcome, String>>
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
        if active_run_in(&tx, schedule_id)?.is_some() {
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
        let run = RunRow::from_schedule(&schedule, run_id, fired, catch_up, wall);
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
        insert_run_sql(&tx, &run)?;
        tx.commit()?;
        Ok(Ok(MaterializeOutcome::Materialized(Box::new(run))))
    }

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

    pub fn mark_schedule_outcome(
        &self,
        schedule_id: &ScheduleId,
        outcome: RunState,
        at_ms: i64,
    ) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE schedules SET last_outcome=?2, last_run_at_ms=?3 WHERE id=?1",
            params![schedule_id.as_str(), enum_text(&outcome)?, at_ms],
        )?;
        Ok(())
    }

    // -- runs ------------------------------------------------------------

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

    /// Earliest next due time among enabled, unpaused schedules.
    pub fn next_due_any(&self) -> StoreResult<Option<i64>> {
        let conn = self.lock()?;
        let next: Option<i64> = conn.query_row(
            "SELECT MIN(next_run_at_ms) FROM schedules WHERE enabled=1 AND paused=0",
            [],
            |row| row.get(0),
        )?;
        Ok(next)
    }

    // -- background worktree registry (DES-G5-307) ------------------------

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

    // -- company tier (departments/employees/goals/tasks) ------------------

    pub fn upsert_department(&self, dept: &Department) -> StoreResult<()> {
        let conn = self.lock()?;
        write_department(&conn, dept, true)
    }

    pub fn get_department(&self, id: &DepartmentId) -> StoreResult<Option<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], department_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_departments(&self) -> StoreResult<Vec<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments ORDER BY path, id"
        ))?;
        let rows = stmt.query_map([], department_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_employee(&self, employee: &EmployeeProfile) -> StoreResult<()> {
        let conn = self.lock()?;
        write_employee(&conn, employee, true)
    }

    /// Toggles only `enabled` (+ `updated_ms`); the rest of the profile
    /// row is left untouched.
    pub fn set_employee_enabled(
        &self,
        id: &EmployeeId,
        enabled: bool,
        updated_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_employees SET enabled=?2, updated_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(enabled), updated_ms],
        )? == 1)
    }

    pub fn get_employee(&self, id: &EmployeeId) -> StoreResult<Option<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], employee_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_employees(&self) -> StoreResult<Vec<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], employee_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // -- connector accounts (Phase 8) ------------------------------------

    pub fn upsert_connector(&self, account: &ConnectorAccount) -> StoreResult<()> {
        let conn = self.lock()?;
        write_connector(&conn, account, true)
    }

    pub fn get_connector(&self, id: &str) -> StoreResult<Option<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors WHERE id=?1"
        ))?;
        stmt.query_row(params![id], connector_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_connectors(&self) -> StoreResult<Vec<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors ORDER BY id"
        ))?;
        let rows = stmt.query_map([], connector_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // -- local catalog provenance (Phase 8) ------------------------------

    pub fn install_catalog(
        &self,
        team_key: &str,
        version: &str,
        installed_ms: i64,
        rows: &CatalogInstallRows,
    ) -> StoreResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for department in &rows.departments {
            write_department(&tx, department, false)?;
        }
        for employee in &rows.employees {
            write_employee(&tx, employee, false)?;
        }
        for account in &rows.connectors {
            write_connector(&tx, account, false)?;
        }
        for schedule in &rows.schedules {
            write_schedule(&tx, schedule)?;
        }
        tx.execute(
            "INSERT INTO catalog_teams (key, version, installed_ms, uninstalled_ms) \
             VALUES (?1,?2,?3,NULL) \
             ON CONFLICT(key) DO UPDATE SET version=excluded.version, \
             installed_ms=excluded.installed_ms, uninstalled_ms=NULL",
            params![team_key, version, installed_ms],
        )?;
        tx.execute(
            "DELETE FROM catalog_members WHERE team_key=?1",
            params![team_key],
        )?;
        for employee in &rows.employees {
            tx.execute(
                "INSERT OR IGNORE INTO catalog_members (team_key, employee_id) VALUES (?1,?2)",
                params![team_key, employee.id.as_str()],
            )?;
        }
        tx.execute(
            "DELETE FROM catalog_schedules WHERE team_key=?1",
            params![team_key],
        )?;
        for schedule in &rows.schedules {
            tx.execute(
                "INSERT OR IGNORE INTO catalog_schedules (team_key, schedule_id) VALUES (?1,?2)",
                params![team_key, schedule.id.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_catalog_team(&self, key: &str) -> StoreResult<Option<CatalogTeamRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT key, version, installed_ms, uninstalled_ms FROM catalog_teams WHERE key=?1",
        )?;
        stmt.query_row(params![key], |row| {
            Ok(CatalogTeamRow {
                key: row.get(0)?,
                version: row.get(1)?,
                installed_ms: row.get(2)?,
                uninstalled_ms: row.get(3)?,
            })
        })
        .optional()
        .map_err(Into::into)
    }

    pub fn catalog_members(&self, key: &str) -> StoreResult<Vec<EmployeeId>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT employee_id FROM catalog_members WHERE team_key=?1 ORDER BY employee_id",
        )?;
        let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
        let ids = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().map(EmployeeId::new).collect())
    }

    pub fn catalog_schedules(&self, key: &str) -> StoreResult<Vec<ScheduleId>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT schedule_id FROM catalog_schedules WHERE team_key=?1 ORDER BY schedule_id",
        )?;
        let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
        let ids = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().map(ScheduleId::new).collect())
    }

    pub fn mark_catalog_uninstalled(&self, key: &str, uninstalled_ms: i64) -> StoreResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE catalog_teams SET uninstalled_ms=?2 WHERE key=?1 AND uninstalled_ms IS NULL",
            params![key, uninstalled_ms],
        )?;
        if changed == 1 {
            tx.execute(
                "DELETE FROM catalog_members WHERE team_key=?1",
                params![key],
            )?;
            tx.execute(
                "DELETE FROM catalog_schedules WHERE team_key=?1",
                params![key],
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    // -- company summary counts (Phase 8) ---------------------------------

    pub fn count_tasks_by_state(&self) -> StoreResult<std::collections::BTreeMap<String, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT state, COUNT(*) FROM company_tasks GROUP BY state ORDER BY state")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if serde_json::from_str::<TaskState>(&format!("\"{state_text}\"")).is_ok() {
                counts.insert(state_text, to_u64(count));
            }
        }
        Ok(counts)
    }

    pub fn count_company_runs_by_state(
        &self,
    ) -> StoreResult<std::collections::BTreeMap<String, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT state, COUNT(*) FROM runs \
             WHERE schedule_id IN ( \
                 SELECT id FROM schedules \
                 WHERE employee_id IS NOT NULL OR prompt LIKE 'COMPANY_EMPLOYEE:%' \
             ) OR prompt LIKE 'COMPANY_EMPLOYEE:%' \
             GROUP BY state ORDER BY state",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if serde_json::from_str::<RunState>(&format!("\"{state_text}\"")).is_ok() {
                counts.insert(state_text, to_u64(count));
            }
        }
        Ok(counts)
    }

    pub fn count_employees(&self) -> StoreResult<(u64, u64)> {
        let conn = self.lock()?;
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM company_employees", [], |row| {
            row.get(0)
        })?;
        let enabled: i64 = conn.query_row(
            "SELECT COUNT(*) FROM company_employees WHERE enabled=1",
            [],
            |row| row.get(0),
        )?;
        Ok((to_u64(total), to_u64(enabled)))
    }

    pub fn insert_goal(&self, goal: &Goal) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            &format!(
                "INSERT INTO company_goals ({GOAL_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"
            ),
            params![
                goal.id.as_str(),
                goal.parent_id.as_ref().map(GoalId::as_str),
                goal.title.as_str(),
                goal.statement.as_str(),
                json_text(&goal.done_criteria),
                goal.owner.as_str(),
                enum_text(&goal.state)?,
                to_i64(goal.created_ms.get()),
                to_i64(goal.updated_ms.get()),
            ],
        )?;
        Ok(())
    }

    pub fn get_goal(&self, id: &GoalId) -> StoreResult<Option<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], goal_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_goals(&self) -> StoreResult<Vec<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], goal_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_goal_state(&self, id: &GoalId, state: GoalState) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_goals SET state=?2 WHERE id=?1",
            params![id.as_str(), enum_text(&state)?],
        )? == 1)
    }

    /// Upserts one project. The wire `Project` DTO carries no
    /// timestamps, so `created_ms`/`updated_ms` columns stay 0 and are
    /// preserved across updates.
    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            &format!(
                "INSERT INTO company_projects ({PROJECT_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,0,0) \
                 ON CONFLICT(id) DO UPDATE SET goal_id=excluded.goal_id, \
                 name=excluded.name, instructions_path=excluded.instructions_path, \
                 state=excluded.state"
            ),
            params![
                project.id.as_str(),
                project.goal_id.as_str(),
                project.name.as_str(),
                project.instructions_path.as_str(),
                enum_text(&project.state)?,
            ],
        )?;
        Ok(())
    }

    pub fn get_project(&self, id: &ProjectId) -> StoreResult<Option<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], project_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_projects(&self, goal_id: Option<&GoalId>) -> StoreResult<Vec<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects \
             WHERE (?1 IS NULL OR goal_id=?1) ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map(params![goal_id.map(GoalId::as_str)], project_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn insert_task(&self, task: &CompanyTask) -> StoreResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            &format!(
                "INSERT INTO company_tasks ({COMPANY_TASK_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"
            ),
            params![
                task.id.as_str(),
                task.project_id.as_ref().map(ProjectId::as_str),
                task.goal_id.as_str(),
                task.parent_id.as_ref().map(CompanyTaskId::as_str),
                enum_text(&task.kind)?,
                task.title.as_str(),
                task.brief.as_str(),
                json_text(&task.acceptance),
                task.assignee.as_ref().map(EmployeeId::as_str),
                task.department_id.as_ref().map(DepartmentId::as_str),
                enum_text(&task.state)?,
                json_text(&task.depends_on),
                task.checkout.as_ref().map(|c| c.run_id.as_str()),
                task.checkout.as_ref().map(|c| c.employee_id.as_str()),
                task.checkout
                    .as_ref()
                    .map(|c| c.claim_token.as_str()),
                task.checkout
                    .as_ref()
                    .map(|c| to_i64(c.lease_expires_at_ms.get())),
                task.review_of.as_ref().map(CompanyTaskId::as_str),
                task.worktree_id.as_deref(),
                task.changeset_id.as_ref().map(ChangeSetId::as_str),
                task.review.as_ref().map(json_text),
                to_i64(task.attempt.get()),
                to_i64(task.created_ms.get()),
                to_i64(task.updated_ms.get()),
            ],
        )?;
        // Normalized dep rows are the claim authority alongside the JSON
        // column (kept for round-trip; pre-P3 tasks have no join rows).
        for dependency in &task.depends_on {
            tx.execute(
                "INSERT OR IGNORE INTO company_task_deps (task_id, depends_on_id) \
                 VALUES (?1,?2)",
                params![task.id.as_str(), dependency.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_task(&self, id: &CompanyTaskId) -> StoreResult<Option<CompanyTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMPANY_TASK_COLUMNS} FROM company_tasks WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], task_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_tasks(
        &self,
        goal_id: Option<&GoalId>,
        state: Option<TaskState>,
    ) -> StoreResult<Vec<CompanyTask>> {
        let conn = self.lock()?;
        let state_text = state.map(|value| enum_text(&value)).transpose()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMPANY_TASK_COLUMNS} FROM company_tasks \
             WHERE (?1 IS NULL OR goal_id=?1) AND (?2 IS NULL OR state=?2) \
             ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map(
            params![goal_id.map(GoalId::as_str), state_text],
            task_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Atomic CAS claim in one IMMEDIATE transaction: exactly one caller
    /// wins. Claimable from `ready` or `backlog`; the effective deps are
    /// the union of the JSON `depends_on` list (checked in-transaction
    /// below, which also covers pre-P3 tasks with no join rows) and the
    /// `company_task_deps` join rows (checked by the guarded UPDATE).
    /// Every effective dependency must exist and be `done`
    /// (missing/unfinished dependencies refuse).
    pub fn claim_task(
        &self,
        task_id: &CompanyTaskId,
        employee: &EmployeeId,
        run_id: &RunId,
        claim_token: &str,
        lease_expires_at_ms: i64,
    ) -> StoreResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT state, depends_on FROM company_tasks WHERE id=?1",
                params![task_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((state_text, depends_text)) = row else {
            return Ok(false);
        };
        let state: TaskState = parse_company_enum(&state_text)?;
        if !matches!(state, TaskState::Ready | TaskState::Backlog) {
            return Ok(false);
        }
        let depends_on: Vec<CompanyTaskId> = parse_company_json(&depends_text)?;
        for dependency in &depends_on {
            let dependency_state: Option<String> = tx
                .query_row(
                    "SELECT state FROM company_tasks WHERE id=?1",
                    params![dependency.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(dependency_state) = dependency_state else {
                return Ok(false);
            };
            let dependency_state: TaskState = parse_company_enum(&dependency_state)?;
            if dependency_state != TaskState::Done {
                return Ok(false);
            }
        }
        // Join predicate: no unfinished join dep, and no dangling join
        // row (the second clause also refuses a missing dep task, which
        // the first clause's JOIN alone would silently skip).
        let changed = tx.execute(
            "UPDATE company_tasks SET state='claimed', checkout_run_id=?2, \
             checkout_employee_id=?3, checkout_claim_token=?4, \
             checkout_lease_expires_at_ms=?5 \
             WHERE id=?1 AND state IN ('ready','backlog') \
             AND checkout_claim_token IS NULL \
             AND NOT EXISTS (SELECT 1 FROM company_tasks dep \
               JOIN company_task_deps d ON d.depends_on_id = dep.id \
               WHERE d.task_id = ?1 AND dep.state <> 'done') \
             AND NOT EXISTS (SELECT 1 FROM company_task_deps d \
               WHERE d.task_id = ?1 \
               AND NOT EXISTS (SELECT 1 FROM company_tasks dep \
                 WHERE dep.id = d.depends_on_id AND dep.state = 'done'))",
            params![
                task_id.as_str(),
                run_id.as_str(),
                employee.as_str(),
                claim_token,
                lease_expires_at_ms,
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Extends the task checkout lease, guarded by the claim token and
    /// the owned states (`claimed`/`in_progress`); any mismatch is a
    /// plain `false`, never a partial write.
    pub fn renew_task_lease(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        new_expires_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET checkout_lease_expires_at_ms=?3 \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![task_id.as_str(), claim_token, new_expires_ms],
        )? == 1)
    }

    /// Guarded settle: only when `claim_token` matches the stored checkout
    /// and the task is `claimed`/`in_progress`. `worktree_id`,
    /// `changeset_id` and `review` replace only when provided. Checkout
    /// is kept only when settling to `claimed`/`in_progress` (still
    /// owned); every other state clears it.
    #[allow(clippy::too_many_arguments)]
    pub fn settle_task(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        new_state: TaskState,
        worktree_id: Option<&str>,
        changeset_id: Option<&str>,
        review: Option<&TaskReview>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        let keep_checkout = matches!(new_state, TaskState::Claimed | TaskState::InProgress);
        Ok(conn.execute(
            "UPDATE company_tasks SET state=?3, \
             worktree_id=COALESCE(?4, worktree_id), \
             changeset_id=COALESCE(?5, changeset_id), \
             review=COALESCE(?6, review), \
             checkout_run_id=CASE WHEN ?7 THEN checkout_run_id ELSE NULL END, \
             checkout_employee_id=CASE WHEN ?7 THEN checkout_employee_id ELSE NULL END, \
             checkout_claim_token=CASE WHEN ?7 THEN checkout_claim_token ELSE NULL END, \
             checkout_lease_expires_at_ms=CASE WHEN ?7 THEN checkout_lease_expires_at_ms ELSE NULL END \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![
                task_id.as_str(),
                claim_token,
                enum_text(&new_state)?,
                worktree_id,
                changeset_id,
                review.map(json_text),
                keep_checkout,
            ],
        )? == 1)
    }

    /// Settles a task that is waiting in `review` (its checkout was
    /// cleared when it entered review, so `settle_task` cannot reach
    /// it). Guarded by `state='review'` alone: exactly one review task
    /// owns the decision at a time. `changeset_id`/`review` replace
    /// only when provided.
    pub fn settle_reviewed_task(
        &self,
        task_id: &CompanyTaskId,
        new_state: TaskState,
        changeset_id: Option<&str>,
        review: Option<&TaskReview>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET state=?2, \
             changeset_id=COALESCE(?3, changeset_id), \
             review=COALESCE(?4, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![
                task_id.as_str(),
                enum_text(&new_state)?,
                changeset_id,
                review.map(json_text),
            ],
        )? == 1)
    }

    /// Sends a task waiting in `review` back to `ready` for another work
    /// attempt: replaces the brief (reviewer notes appended by the
    /// caller), bumps `attempt` by one and clears any checkout.
    pub fn requeue_reviewed_task(&self, task_id: &CompanyTaskId, brief: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET state='ready', brief=?2, attempt=attempt+1, \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![task_id.as_str(), brief],
        )? == 1)
    }

    /// Atomically settles the claimed review task Done and requeues the
    /// parked work task to Ready with the reviewer-annotated brief. Either
    /// both rows change or neither does.
    pub fn settle_review_and_requeue(
        &self,
        review_task_id: &CompanyTaskId,
        claim_token: &str,
        review: &TaskReview,
        work_task_id: &CompanyTaskId,
        brief: &str,
    ) -> StoreResult<FinalizeReviewOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settled = tx.execute(
            "UPDATE company_tasks SET state='done', review=COALESCE(?3, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![review_task_id.as_str(), claim_token, json_text(review)],
        )? == 1;
        if !settled {
            return Ok(FinalizeReviewOutcome::ReviewNotOwned);
        }
        let requeued = tx.execute(
            "UPDATE company_tasks SET state='ready', brief=?2, attempt=attempt+1, \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![work_task_id.as_str(), brief],
        )? == 1;
        if !requeued {
            return Ok(FinalizeReviewOutcome::WorkNotReview);
        }
        tx.commit()?;
        Ok(FinalizeReviewOutcome::Applied)
    }

    /// Atomically settles the claimed review task Done and inserts the
    /// owner escalation approval row (one IMMEDIATE transaction).
    pub fn settle_review_and_insert_approval(
        &self,
        review_task_id: &CompanyTaskId,
        claim_token: &str,
        review: &TaskReview,
        entry: &ApprovalEntry,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<FinalizeReviewOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settled = tx.execute(
            "UPDATE company_tasks SET state='done', review=COALESCE(?3, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![review_task_id.as_str(), claim_token, json_text(review)],
        )? == 1;
        if !settled {
            return Ok(FinalizeReviewOutcome::ReviewNotOwned);
        }
        tx.execute(
            "INSERT OR REPLACE INTO company_approvals \
             (action_key, run_id, session_id, schedule_id, category, reason, details, \
              task_id, review_of, requested_by, since_at_ms, workspace_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                entry.action_key.as_str(),
                entry.run_id.as_str(),
                entry.session_id.as_ref().map(SessionId::as_str),
                entry.schedule_id.as_ref().map(ScheduleId::as_str),
                enum_text(&entry.category)?,
                entry.reason.as_str(),
                entry.details.as_str(),
                entry.task_id.as_ref().map(CompanyTaskId::as_str),
                entry.review_of.as_ref().map(CompanyTaskId::as_str),
                entry.requested_by.as_ref().map(EmployeeId::as_str),
                to_i64(entry.since_at_ms.get()),
                workspace_id.map(WorkspaceId::as_str),
            ],
        )?;
        tx.commit()?;
        Ok(FinalizeReviewOutcome::Applied)
    }

    /// Stores the concrete model resolved for one work attempt (None clears
    /// any prior attempt's value).
    pub fn set_task_resolved_model(
        &self,
        task_id: &CompanyTaskId,
        model: Option<&ModelRef>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET resolved_model=?2 WHERE id=?1",
            params![task_id.as_str(), model.map(json_text)],
        )? == 1)
    }

    pub fn task_resolved_model(&self, task_id: &CompanyTaskId) -> StoreResult<Option<ModelRef>> {
        let conn = self.lock()?;
        let text: Option<Option<String>> = conn
            .query_row(
                "SELECT resolved_model FROM company_tasks WHERE id=?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        match text {
            Some(Some(text)) => Ok(Some(parse_company_json(&text)?)),
            _ => Ok(None),
        }
    }

    /// Guarded review recording for the claimed reviewer run: only when the
    /// review task is still owned by `(claim_token, reviewer)` and no verdict
    /// was recorded yet. A second submit matches zero rows.
    pub fn record_task_review(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        reviewer: &EmployeeId,
        review: &TaskReview,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET review=?4 \
             WHERE id=?1 AND state IN ('claimed','in_progress') \
             AND checkout_claim_token=?2 AND checkout_employee_id=?3 \
             AND review IS NULL",
            params![
                task_id.as_str(),
                claim_token,
                reviewer.as_str(),
                json_text(review),
            ],
        )? == 1)
    }

    /// Stores one owner-facing company approval entry (review escalation).
    pub fn insert_company_approval(
        &self,
        entry: &ApprovalEntry,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR REPLACE INTO company_approvals \
             (action_key, run_id, session_id, schedule_id, category, reason, details, \
              task_id, review_of, requested_by, since_at_ms, workspace_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                entry.action_key.as_str(),
                entry.run_id.as_str(),
                entry.session_id.as_ref().map(SessionId::as_str),
                entry.schedule_id.as_ref().map(ScheduleId::as_str),
                enum_text(&entry.category)?,
                entry.reason.as_str(),
                entry.details.as_str(),
                entry.task_id.as_ref().map(CompanyTaskId::as_str),
                entry.review_of.as_ref().map(CompanyTaskId::as_str),
                entry.requested_by.as_ref().map(EmployeeId::as_str),
                to_i64(entry.since_at_ms.get()),
                workspace_id.map(WorkspaceId::as_str),
            ],
        )?;
        Ok(())
    }

    fn approval_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalEntry> {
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

    /// Lists company approvals; `workspace_id` filters out rows belonging to
    /// other workspaces. Legacy rows with NULL workspace_id are shown only
    /// when no filter is given.
    pub fn list_company_approvals(
        &self,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<Vec<ApprovalEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT action_key, run_id, session_id, schedule_id, category, reason, details, \
             task_id, review_of, requested_by, since_at_ms \
             FROM company_approvals \
             WHERE (?1 IS NULL OR workspace_id=?1) \
             ORDER BY since_at_ms, action_key",
        )?;
        let rows = stmt.query_map(
            params![workspace_id.map(WorkspaceId::as_str)],
            Self::approval_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_company_approval(&self, action_key: &str) -> StoreResult<Option<ApprovalEntry>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT action_key, run_id, session_id, schedule_id, category, reason, details, \
             task_id, review_of, requested_by, since_at_ms \
             FROM company_approvals WHERE action_key=?1",
            params![action_key],
            Self::approval_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_company_approval(&self, action_key: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM company_approvals WHERE action_key=?1",
            params![action_key],
        )? == 1)
    }

    /// Tasks in `claimed`/`in_progress` whose checkout run row is missing
    /// or no longer queued/running/needs_approval return to `ready` with
    /// checkout cleared and `attempt + 1`.
    pub fn reconcile_tasks(&self) -> StoreResult<u64> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE company_tasks SET state='ready', checkout_run_id=NULL, \
             checkout_employee_id=NULL, checkout_claim_token=NULL, \
             checkout_lease_expires_at_ms=NULL, attempt=attempt+1 \
             WHERE state IN ('claimed','in_progress') AND checkout_run_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM runs \
               WHERE runs.id=company_tasks.checkout_run_id \
               AND runs.state IN ('queued','running','needs_approval'))",
            [],
        )?;
        tx.commit()?;
        Ok(to_u64(i64::try_from(changed).unwrap_or(0)))
    }

    // -- skill versions / bindings ----------------------------------------

    /// Records an immutable skill snapshot and makes it the current head.
    /// `version` is the caller-computed SHA-256 hex of `body`; an existing
    /// `(name, version)` row is kept unchanged while the head pointer moves.
    pub fn record_skill_version(
        &self,
        name: &str,
        version: &str,
        body: &str,
        note: &str,
        created_ms: i64,
    ) -> StoreResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO skill_versions (name, version, body, note, created_ms) \
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT(name, version) DO NOTHING",
            params![name, version, body, note, created_ms],
        )?;
        tx.execute(
            "INSERT INTO skill_heads (name, version, updated_ms) VALUES (?1,?2,?3) \
             ON CONFLICT(name) DO UPDATE SET version=excluded.version, \
             updated_ms=excluded.updated_ms",
            params![name, version, created_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_skill_version(
        &self,
        name: &str,
        version: &str,
    ) -> StoreResult<Option<(SkillVersion, String)>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT name, version, body, note, created_ms FROM skill_versions \
             WHERE name=?1 AND version=?2",
            params![name, version],
            |row| {
                let body: String = row.get("body")?;
                let skill_version = SkillVersion {
                    name: row.get("name")?,
                    version: row.get("version")?,
                    created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                    note: row.get("note")?,
                };
                Ok((skill_version, body))
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// All versions of `name`, newest first (`created_ms`, then insertion
    /// order for same-millisecond writes).
    pub fn list_skill_versions(&self, name: &str) -> StoreResult<Vec<SkillVersion>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT name, version, note, created_ms FROM skill_versions \
             WHERE name=?1 ORDER BY created_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![name], |row| {
            Ok(SkillVersion {
                name: row.get("name")?,
                version: row.get("version")?,
                created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                note: row.get("note")?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_skill_head(&self, name: &str) -> StoreResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT version FROM skill_heads WHERE name=?1",
            params![name],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// CAS restore: moves the head pointer to `version` only when the stored
    /// head equals `expected_head`. Restoring identical content reuses the
    /// hash's existing version row and still moves the head pointer.
    pub fn restore_skill_head(
        &self,
        name: &str,
        version: &str,
        expected_head: &str,
        updated_ms: i64,
    ) -> StoreResult<SkillRestoreOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = tx
            .query_row(
                "SELECT name, version, body, note, created_ms FROM skill_versions \
                 WHERE name=?1 AND version=?2",
                params![name, version],
                |row| {
                    let body: String = row.get("body")?;
                    let skill_version = SkillVersion {
                        name: row.get("name")?,
                        version: row.get("version")?,
                        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                        note: row.get("note")?,
                    };
                    Ok((skill_version, body))
                },
            )
            .optional()?;
        let Some((skill_version, body)) = found else {
            return Ok(SkillRestoreOutcome::NotFound);
        };
        let head: Option<String> = tx
            .query_row(
                "SELECT version FROM skill_heads WHERE name=?1",
                params![name],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if head.as_deref() != Some(expected_head) {
            return Ok(SkillRestoreOutcome::StaleHead { head });
        }
        tx.execute(
            "INSERT INTO skill_heads (name, version, updated_ms) VALUES (?1,?2,?3) \
             ON CONFLICT(name) DO UPDATE SET version=excluded.version, \
             updated_ms=excluded.updated_ms",
            params![name, version, updated_ms],
        )?;
        tx.commit()?;
        Ok(SkillRestoreOutcome::Restored {
            version: skill_version,
            body,
        })
    }

    pub fn upsert_skill_binding(&self, binding: &SkillBinding) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO skill_bindings (employee_id, skill, version, override_reason) \
             VALUES (?1,?2,?3,?4) \
             ON CONFLICT(employee_id, skill) DO UPDATE SET version=excluded.version, \
             override_reason=excluded.override_reason",
            params![
                binding.employee_id.as_str(),
                binding.skill.as_str(),
                binding.version.as_str(),
                binding.override_reason.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn get_skill_binding(
        &self,
        employee_id: &EmployeeId,
        skill: &str,
    ) -> StoreResult<Option<SkillBinding>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT employee_id, skill, version, override_reason FROM skill_bindings \
             WHERE employee_id=?1 AND skill=?2",
            params![employee_id.as_str(), skill],
            |row| {
                Ok(SkillBinding {
                    employee_id: EmployeeId::new(row.get::<_, String>("employee_id")?),
                    skill: row.get("skill")?,
                    version: row.get("version")?,
                    override_reason: row.get("override_reason")?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Promotion gate: a completed (`done`) eval run for `(employee_id,
    /// skill_version)` whose snapshotted case ids are all covered exactly
    /// once by passed results. Runs without the snapshot (older rows) fail.
    pub fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        skill_version: &str,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        let done = bare(&RunState::Done);
        let mut stmt = conn.prepare(
            "SELECT case_ids_json, results_json FROM eval_runs \
             WHERE employee_id=?1 AND skill_version=?2 AND state=?3",
        )?;
        let rows = stmt.query_map(
            params![employee_id.as_str(), skill_version, done.as_str()],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (case_ids_json, results_json) = row?;
            let Some(case_ids_json) = case_ids_json else {
                continue;
            };
            let Ok(case_ids) = serde_json::from_str::<Vec<String>>(&case_ids_json) else {
                continue;
            };
            if case_ids.is_empty() {
                continue;
            }
            let Ok(results) = serde_json::from_str::<Vec<EvalResult>>(&results_json) else {
                continue;
            };
            if results.len() != case_ids.len() {
                continue;
            }
            let expected: HashSet<&str> = case_ids.iter().map(String::as_str).collect();
            if expected.len() != case_ids.len() {
                continue;
            }
            let mut seen = HashSet::with_capacity(results.len());
            if results.iter().all(|result| {
                result.passed
                    && expected.contains(result.case_id.as_str())
                    && seen.insert(result.case_id.as_str())
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // -- eval suites / runs ------------------------------------------------

    pub fn upsert_eval_suite(&self, suite: &EvalSuite, created_ms: i64) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO eval_suites (id, name, workspace_id, cases_json, created_ms) \
             VALUES (?1,?2,?3,?4,?5) \
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, \
             workspace_id=excluded.workspace_id, cases_json=excluded.cases_json",
            params![
                suite.id.as_str(),
                suite.name.as_str(),
                suite.workspace_id.as_str(),
                json_text(&suite.cases),
                created_ms,
            ],
        )?;
        Ok(())
    }

    pub fn get_eval_suite(&self, id: &str) -> StoreResult<Option<EvalSuite>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, workspace_id, cases_json FROM eval_suites WHERE id=?1",
            params![id],
            |row| {
                Ok(EvalSuite {
                    id: row.get("id")?,
                    name: row.get("name")?,
                    workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
                    cases: parse_company_json(&row.get::<_, String>("cases_json")?)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn insert_eval_run(&self, run: &EvalRun) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO eval_runs (id, suite_id, skill_version, employee_id, model_ref, \
             state, case_ids_json, results_json, spent_usd, notes, created_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                run.id.as_str(),
                run.suite_id.as_str(),
                run.skill_version.as_deref(),
                run.employee_id.as_str(),
                json_text(&run.model_ref),
                enum_text(&run.state)?,
                json_text(&run.case_ids),
                json_text(&run.results),
                run.spent_usd.as_str(),
                run.notes.as_str(),
                to_i64(run.created_ms.get()),
            ],
        )?;
        Ok(())
    }

    pub fn save_eval_run(&self, run: &EvalRun) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE eval_runs SET state=?2, results_json=?3, spent_usd=?4, notes=?5 WHERE id=?1",
            params![
                run.id.as_str(),
                enum_text(&run.state)?,
                json_text(&run.results),
                run.spent_usd.as_str(),
                run.notes.as_str(),
            ],
        )? == 1)
    }

    pub fn get_eval_run(&self, id: &str) -> StoreResult<Option<EvalRun>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, suite_id, skill_version, employee_id, model_ref, state, \
             case_ids_json, results_json, spent_usd, notes, created_ms \
             FROM eval_runs WHERE id=?1",
            params![id],
            |row| {
                let state_text: String = row.get("state")?;
                let model_text: String = row.get("model_ref")?;
                Ok(EvalRun {
                    id: row.get("id")?,
                    suite_id: row.get("suite_id")?,
                    skill_version: row.get("skill_version")?,
                    employee_id: EmployeeId::new(row.get::<_, String>("employee_id")?),
                    model_ref: parse_company_json(&model_text)?,
                    state: parse_company_enum(&state_text)?,
                    case_ids: parse_company_json(&row.get::<_, String>("case_ids_json")?)?,
                    results: parse_company_json(&row.get::<_, String>("results_json")?)?,
                    spent_usd: row.get("spent_usd")?,
                    notes: row.get("notes")?,
                    created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Host-start recovery: eval runs left `running` by a previous host
    /// become `failed` with `note`.
    pub fn reconcile_eval_runs(&self, note: &str) -> StoreResult<u64> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE eval_runs SET state=?1, notes=?2 WHERE state=?3",
            params![bare(&RunState::Failed), note, bare(&RunState::Running)],
        )?;
        Ok(to_u64(changed as i64))
    }
}

/// Result of the CAS head move in `skills/restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillRestoreOutcome {
    Restored { version: SkillVersion, body: String },
    StaleHead { head: Option<String> },
    NotFound,
}

fn write_department(conn: &Connection, dept: &Department, upsert: bool) -> StoreResult<()> {
    let sql = if upsert {
        "INSERT INTO company_departments (id, name, parent_id, path, enabled) \
         VALUES (?1,?2,?3,?4,?5) \
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, \
         parent_id=excluded.parent_id, path=excluded.path, enabled=excluded.enabled"
    } else {
        "INSERT INTO company_departments (id, name, parent_id, path, enabled) \
         VALUES (?1,?2,?3,?4,?5)"
    };
    conn.execute(
        sql,
        params![
            dept.id.as_str(),
            dept.name.as_str(),
            dept.parent_id.as_ref().map(DepartmentId::as_str),
            dept.path.as_str(),
            i64::from(dept.enabled),
        ],
    )?;
    Ok(())
}

fn write_employee(conn: &Connection, employee: &EmployeeProfile, upsert: bool) -> StoreResult<()> {
    let conflict = if upsert {
        " ON CONFLICT(id) DO UPDATE SET name=excluded.name, title=excluded.title, \
         department_id=excluded.department_id, reports_to=excluded.reports_to, \
         role_template=excluded.role_template, harness=excluded.harness, \
         model_policy=excluded.model_policy, skills=excluded.skills, \
         mcp_servers=excluded.mcp_servers, acp_agents=excluded.acp_agents, \
         connector_accounts=excluded.connector_accounts, execution=excluded.execution, \
         vm=excluded.vm, max_parallel_runs=excluded.max_parallel_runs, \
         autonomy=excluded.autonomy, enabled=excluded.enabled, \
         created_ms=excluded.created_ms, updated_ms=excluded.updated_ms"
    } else {
        ""
    };
    let sql = format!(
        "INSERT INTO company_employees ({EMPLOYEE_COLUMNS}) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19){conflict}"
    );
    conn.execute(
        &sql,
        params![
            employee.id.as_str(),
            employee.name.as_str(),
            employee.title.as_str(),
            employee.department_id.as_str(),
            employee.reports_to.as_ref().map(EmployeeId::as_str),
            employee.role_template.as_str(),
            json_text(&employee.harness),
            json_text(&employee.model_policy),
            json_text(&employee.skills),
            json_text(&employee.mcp_servers),
            json_text(&employee.acp_agents),
            json_text(&employee.connector_accounts),
            enum_text(&employee.execution)?,
            employee.vm.as_ref().map(json_text),
            to_i64(employee.max_parallel_runs.get()),
            enum_text(&employee.autonomy)?,
            i64::from(employee.enabled),
            to_i64(employee.created_ms.get()),
            to_i64(employee.updated_ms.get()),
        ],
    )?;
    Ok(())
}

fn write_connector(conn: &Connection, account: &ConnectorAccount, upsert: bool) -> StoreResult<()> {
    let sql = if upsert {
        "INSERT INTO company_connectors \
         (id, label, kind, credential_target, owner_employee, enabled) \
         VALUES (?1,?2,?3,?4,?5,?6) \
         ON CONFLICT(id) DO UPDATE SET label=excluded.label, kind=excluded.kind, \
         credential_target=excluded.credential_target, \
         owner_employee=excluded.owner_employee, enabled=excluded.enabled"
    } else {
        "INSERT INTO company_connectors \
         (id, label, kind, credential_target, owner_employee, enabled) \
         VALUES (?1,?2,?3,?4,?5,?6)"
    };
    conn.execute(
        sql,
        params![
            account.id.as_str(),
            account.label.as_str(),
            account.kind.as_str(),
            account.credential_target.as_str(),
            account.owner_employee.as_ref().map(EmployeeId::as_str),
            i64::from(account.enabled),
        ],
    )?;
    Ok(())
}

fn write_schedule(conn: &Connection, row: &ScheduleRow) -> StoreResult<()> {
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

fn insert_run_sql(conn: &Connection, run: &RunRow) -> StoreResult<()> {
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

#[cfg(test)]
mod company_tests {
    use super::*;
    use std::sync::Arc;
    use windagent_protocol::v3::{
        AutonomyLevel, EmployeeHarness, ModelId, ModelPolicy, PermissionCategory, ProjectState,
        ProviderId, ReviewVerdict, ReviewedCriterion, SafeU64, SessionExecution, TaskKind,
        VmSettings,
    };

    fn open_store() -> (SchedulerStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        (SchedulerStore::open(&path).unwrap(), dir)
    }

    fn model(provider: &str, model: &str) -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        }
    }

    fn sample_review() -> TaskReview {
        TaskReview {
            reviewer: EmployeeId::from("emp-2"),
            reviewer_model: Some(model("openai", "gpt-5.2")),
            verdict: ReviewVerdict::ChangesRequested,
            criteria: vec![ReviewedCriterion {
                criterion: "types round-trip".to_string(),
                met: false,
                evidence: "missing test".to_string(),
            }],
            blocking: vec!["add the round-trip test".to_string()],
            non_blocking: vec!["rename a field".to_string()],
            decided_ms: SafeU64::new(1_800_000_001_000),
        }
    }

    fn sample_employee() -> EmployeeProfile {
        EmployeeProfile {
            id: EmployeeId::from("emp-1"),
            name: "An Nguyen".to_string(),
            title: "Senior Engineer".to_string(),
            department_id: DepartmentId::from("dept-eng"),
            reports_to: Some(EmployeeId::from("emp-0")),
            role_template: "engineer".to_string(),
            harness: EmployeeHarness::Acp {
                agent_id: "opencode".to_string(),
            },
            model_policy: ModelPolicy {
                free_first: true,
                default_model: Some(ModelRef::auto()),
                light: vec![model("ollama", "qwen3:4b")],
                standard: vec![model("openrouter", "flint")],
                strong: vec![model("openai", "gpt-5.2")],
            },
            skills: vec!["rust".to_string(), "sql".to_string()],
            mcp_servers: vec!["fs".to_string()],
            acp_agents: vec!["opencode".to_string()],
            connector_accounts: vec!["github-work".to_string()],
            execution: SessionExecution::Vm,
            vm: Some(VmSettings::default()),
            max_parallel_runs: SafeU64::new(2),
            autonomy: AutonomyLevel::AutoInsidePolicy,
            enabled: true,
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_task(id: &str) -> CompanyTask {
        CompanyTask {
            id: CompanyTaskId::from(id),
            project_id: None,
            goal_id: GoalId::from("goal-1"),
            parent_id: None,
            kind: TaskKind::Work,
            title: format!("Task {id}"),
            brief: "brief".to_string(),
            acceptance: vec!["done when tested".to_string()],
            assignee: None,
            department_id: None,
            state: TaskState::Ready,
            depends_on: Vec::new(),
            checkout: None,
            review_of: None,
            worktree_id: None,
            changeset_id: None,
            review: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    #[test]
    fn company_round_trips() {
        let (store, _dir) = open_store();

        let root = Department {
            id: DepartmentId::from("dept-eng"),
            name: "Engineering".to_string(),
            parent_id: None,
            path: "/engineering".to_string(),
            enabled: true,
        };
        let child = Department {
            id: DepartmentId::from("dept-backend"),
            name: "Backend".to_string(),
            parent_id: Some(DepartmentId::from("dept-eng")),
            path: "/engineering/backend".to_string(),
            enabled: false,
        };
        store.upsert_department(&root).unwrap();
        store.upsert_department(&child).unwrap();
        assert_eq!(store.list_departments().unwrap(), vec![root.clone(), child]);
        let mut renamed = root.clone();
        renamed.name = "Platform".to_string();
        renamed.enabled = false;
        store.upsert_department(&renamed).unwrap();
        let departments = store.list_departments().unwrap();
        assert_eq!(departments.len(), 2);
        assert_eq!(departments[0], renamed);

        let employee = sample_employee();
        let mut native = sample_employee();
        native.id = EmployeeId::from("emp-2");
        native.harness = EmployeeHarness::Native;
        native.vm = None;
        native.reports_to = None;
        native.execution = SessionExecution::Host;
        native.autonomy = AutonomyLevel::Unsupervised;
        native.skills = Vec::new();
        native.created_ms = SafeU64::new(1_699_000_000_000);
        store.upsert_employee(&employee).unwrap();
        store.upsert_employee(&native).unwrap();
        assert_eq!(
            store.get_employee(&employee.id).unwrap(),
            Some(employee.clone())
        );
        assert_eq!(
            store.get_employee(&native.id).unwrap(),
            Some(native.clone())
        );
        assert_eq!(
            store.get_employee(&EmployeeId::from("missing")).unwrap(),
            None
        );
        let mut updated = employee.clone();
        updated.title = "Staff Engineer".to_string();
        updated.enabled = false;
        store.upsert_employee(&updated).unwrap();
        assert_eq!(
            store.list_employees().unwrap(),
            vec![native.clone(), updated.clone()]
        );

        let goal = Goal {
            id: GoalId::from("goal-1"),
            parent_id: Some(GoalId::from("goal-0")),
            title: "Ship the company tier".to_string(),
            statement: "Deliver the AI company layer".to_string(),
            done_criteria: vec!["protocol types land".to_string(), "tests pass".to_string()],
            owner: "emp-0".to_string(),
            state: GoalState::Paused,
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        };
        store.insert_goal(&goal).unwrap();
        assert_eq!(store.get_goal(&goal.id).unwrap(), Some(goal.clone()));
        assert_eq!(store.list_goals().unwrap(), vec![goal.clone()]);
        assert!(store.set_goal_state(&goal.id, GoalState::Done).unwrap());
        assert!(
            !store
                .set_goal_state(&GoalId::from("missing"), GoalState::Done)
                .unwrap()
        );
        let mut done_goal = goal.clone();
        done_goal.state = GoalState::Done;
        assert_eq!(store.get_goal(&goal.id).unwrap(), Some(done_goal));

        let mut full = sample_task("task-1");
        full.project_id = Some(windagent_protocol::v3::ProjectId::from("proj-1"));
        full.parent_id = Some(CompanyTaskId::from("task-0"));
        full.kind = TaskKind::Review;
        full.assignee = Some(EmployeeId::from("emp-1"));
        full.department_id = Some(DepartmentId::from("dept-eng"));
        full.state = TaskState::InProgress;
        full.depends_on = vec![CompanyTaskId::from("task-0")];
        full.checkout = Some(TaskCheckout {
            run_id: RunId::from("run-1"),
            employee_id: EmployeeId::from("emp-1"),
            claim_token: "claim-1".to_string(),
            lease_expires_at_ms: SafeU64::new(1_800_000_000_000),
        });
        full.review_of = Some(CompanyTaskId::from("task-0"));
        full.worktree_id = Some("wt-1".to_string());
        full.changeset_id = Some(ChangeSetId::from("cs-1"));
        full.review = Some(sample_review());
        full.attempt = SafeU64::new(3);
        store.insert_task(&full).unwrap();
        assert_eq!(store.get_task(&full.id).unwrap(), Some(full.clone()));

        let minimal = sample_task("task-2");
        store.insert_task(&minimal).unwrap();
        assert_eq!(store.get_task(&minimal.id).unwrap(), Some(minimal.clone()));
        assert_eq!(
            store.get_task(&CompanyTaskId::from("missing")).unwrap(),
            None
        );
        assert_eq!(
            store
                .list_tasks(Some(&full.goal_id), Some(TaskState::InProgress))
                .unwrap(),
            vec![full.clone()]
        );
        assert_eq!(
            store.list_tasks(None, Some(TaskState::Ready)).unwrap(),
            vec![minimal.clone()]
        );
        assert_eq!(store.list_tasks(None, None).unwrap().len(), 2);
    }

    #[test]
    fn claim_task_cas_one_winner_among_eight_threads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        let store = Arc::new(SchedulerStore::open(&path).unwrap());
        let task = sample_task("task-1");
        store.insert_task(&task).unwrap();
        let winners = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|index| {
                    let store = Arc::clone(&store);
                    let task_id = task.id.clone();
                    scope.spawn(move || {
                        let won = store
                            .claim_task(
                                &task_id,
                                &EmployeeId::from(format!("emp-{index}")),
                                &RunId::from(format!("run-{index}")),
                                &format!("token-{index}"),
                                1_800_000_000_000,
                            )
                            .unwrap();
                        won.then(|| format!("token-{index}"))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        let won: Vec<_> = winners.into_iter().flatten().collect();
        assert_eq!(won.len(), 1, "exactly one claim may win");
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.state, TaskState::Claimed);
        let checkout = stored.checkout.expect("checkout stored");
        assert_eq!(checkout.claim_token, won[0]);
    }

    #[test]
    fn claim_refused_until_dependency_done() {
        let (store, _dir) = open_store();
        let dependency = sample_task("task-0");
        let mut dependent = sample_task("task-1");
        dependent.depends_on = vec![CompanyTaskId::from("task-0")];
        let mut orphan = sample_task("task-orphan");
        orphan.depends_on = vec![CompanyTaskId::from("missing")];
        let mut backlog = sample_task("task-backlog");
        backlog.state = TaskState::Backlog;
        for task in [&dependency, &dependent, &orphan, &backlog] {
            store.insert_task(task).unwrap();
        }
        let employee = EmployeeId::from("emp-1");
        let run = RunId::from("run-1");
        assert!(
            !store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
        assert!(
            !store
                .claim_task(&orphan.id, &employee, &run, "t2", 100)
                .unwrap()
        );
        // Backlog is claimable when it has no dependencies.
        assert!(
            store
                .claim_task(&backlog.id, &employee, &run, "tb", 100)
                .unwrap()
        );

        assert!(
            store
                .claim_task(&dependency.id, &employee, &run, "t0", 100)
                .unwrap()
        );
        assert!(
            store
                .settle_task(
                    &dependency.id,
                    "t0",
                    TaskState::Done,
                    Some("wt-0"),
                    Some("cs-0"),
                    None,
                )
                .unwrap()
        );
        let settled = store.get_task(&dependency.id).unwrap().unwrap();
        assert_eq!(settled.state, TaskState::Done);
        assert_eq!(settled.checkout, None);
        assert_eq!(settled.worktree_id.as_deref(), Some("wt-0"));

        assert!(
            store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
    }

    #[test]
    fn settle_task_guard_and_checkout_retention() {
        let (store, _dir) = open_store();
        let task = sample_task("task-1");
        store.insert_task(&task).unwrap();
        let employee = EmployeeId::from("emp-1");
        assert!(
            store
                .claim_task(&task.id, &employee, &RunId::from("run-1"), "good", 100)
                .unwrap()
        );

        assert!(
            !store
                .settle_task(&task.id, "wrong", TaskState::Done, None, None, None)
                .unwrap()
        );
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.state, TaskState::Claimed);
        assert_eq!(stored.checkout.expect("checkout kept").claim_token, "good");

        // Settling to InProgress keeps the checkout (still owned).
        assert!(
            store
                .settle_task(
                    &task.id,
                    "good",
                    TaskState::InProgress,
                    Some("wt-1"),
                    None,
                    None,
                )
                .unwrap()
        );
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.state, TaskState::InProgress);
        assert!(stored.checkout.is_some());
        assert_eq!(stored.worktree_id.as_deref(), Some("wt-1"));

        // Settling out of an owned state clears checkout; omitted
        // worktree/change-set keep prior values, provided review replaces.
        let review = sample_review();
        assert!(
            store
                .settle_task(
                    &task.id,
                    "good",
                    TaskState::Review,
                    None,
                    None,
                    Some(&review)
                )
                .unwrap()
        );
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.state, TaskState::Review);
        assert_eq!(stored.checkout, None);
        assert_eq!(stored.worktree_id.as_deref(), Some("wt-1"));
        assert_eq!(stored.review, Some(review));
        // Token is spent: a second settle is refused.
        assert!(
            !store
                .settle_task(&task.id, "good", TaskState::Done, None, None, None)
                .unwrap()
        );
    }

    #[test]
    fn reconcile_returns_task_to_ready_when_run_finished() {
        let (store, _dir) = open_store();
        let schedule = ScheduleRow {
            id: ScheduleId::new("sched-1"),
            name: "nightly".to_string(),
            enabled: true,
            paused: false,
            trigger: ScheduleTrigger::Every {
                every_seconds: SafeU64::new(60),
            },
            workspace_id: WorkspaceId::new("ws-1"),
            prompt: "do the work".to_string(),
            model_ref: None,
            mode: Default::default(),
            isolation: RunIsolation::Worktree,
            delegate_agents: Vec::new(),
            mcp_servers: Vec::new(),
            per_run_max_turns: None,
            per_run_max_tokens: None,
            per_run_timeout_secs: None,
            next_run_at_ms: None,
            last_run_at_ms: None,
            last_outcome: None,
            run_count: 0,
            skipped_count: 0,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            employee_id: None,
            task_kinds: vec![TaskKind::Work],
            policy: SchedulePolicy::default(),
            session_reuse: SessionReuse::Fresh,
            runs_today: 0,
            runs_day_key: None,
        };
        let run = RunRow::from_schedule(&schedule, RunId::new("run-1"), 1_000, false, 1_000);
        store.insert_schedule(&schedule).unwrap();
        store.insert_run(&run).unwrap();

        let task = sample_task("task-1");
        store.insert_task(&task).unwrap();
        assert!(
            store
                .claim_task(
                    &task.id,
                    &EmployeeId::from("emp-1"),
                    &RunId::from("run-1"),
                    "task-token",
                    9_999,
                )
                .unwrap()
        );
        // Queued (then running) runs are active: nothing reconciles.
        assert_eq!(store.reconcile_tasks().unwrap(), 0);
        assert!(store.claim_run(&run.id, "run-token", 1_000, 9_999).unwrap());
        assert_eq!(store.reconcile_tasks().unwrap(), 0);

        assert!(
            store
                .settle_run(
                    &run.id,
                    "run-token",
                    &SettleFields {
                        state: RunState::Failed,
                        ..SettleFields::default()
                    },
                    2_000,
                )
                .unwrap()
        );
        assert_eq!(store.reconcile_tasks().unwrap(), 1);
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.state, TaskState::Ready);
        assert_eq!(stored.checkout, None);
        assert_eq!(stored.attempt, SafeU64::new(1));
        assert_eq!(store.reconcile_tasks().unwrap(), 0);
    }

    fn project(id: &str, goal_id: &str) -> Project {
        Project {
            id: ProjectId::from(id),
            goal_id: GoalId::from(goal_id),
            name: format!("Project {id}"),
            instructions_path: String::new(),
            state: ProjectState::Active,
        }
    }

    #[test]
    fn project_crud_round_trip_and_goal_filter() {
        let (store, _dir) = open_store();
        let p1 = project("proj-1", "goal-1");
        let mut p2 = project("proj-2", "goal-2");
        p2.instructions_path = "AGENTS.md".to_string();
        p2.state = ProjectState::Paused;
        store.upsert_project(&p1).unwrap();
        store.upsert_project(&p2).unwrap();
        assert_eq!(store.get_project(&p1.id).unwrap(), Some(p1.clone()));
        assert_eq!(
            store.get_project(&ProjectId::from("missing")).unwrap(),
            None
        );
        assert_eq!(
            store.list_projects(None).unwrap(),
            vec![p1.clone(), p2.clone()]
        );
        assert_eq!(
            store.list_projects(Some(&p2.goal_id)).unwrap(),
            vec![p2.clone()]
        );
        assert!(
            store
                .list_projects(Some(&GoalId::from("goal-9")))
                .unwrap()
                .is_empty()
        );

        let mut renamed = p1.clone();
        renamed.name = "Alpha renamed".to_string();
        renamed.state = ProjectState::Done;
        store.upsert_project(&renamed).unwrap();
        assert_eq!(store.get_project(&p1.id).unwrap(), Some(renamed.clone()));
        assert_eq!(store.list_projects(None).unwrap().len(), 2);
    }

    fn raw_sql(store: &SchedulerStore, sql: &str, task_id: &str) {
        let conn = store.conn.lock().unwrap();
        conn.execute(sql, rusqlite::params![task_id]).unwrap();
    }

    #[test]
    fn claim_honours_join_deps_when_json_cleared() {
        let (store, _dir) = open_store();
        let dependency = sample_task("task-0");
        let mut dependent = sample_task("task-1");
        dependent.depends_on = vec![CompanyTaskId::from("task-0")];
        let mut orphan = sample_task("task-orphan");
        orphan.depends_on = vec![CompanyTaskId::from("missing")];
        for task in [&dependency, &dependent, &orphan] {
            store.insert_task(task).unwrap();
        }
        // Join rows are the claim authority: clearing the JSON column
        // must not unblock dependent tasks.
        raw_sql(
            &store,
            "UPDATE company_tasks SET depends_on='[]' WHERE id=?1",
            dependent.id.as_str(),
        );
        raw_sql(
            &store,
            "UPDATE company_tasks SET depends_on='[]' WHERE id=?1",
            orphan.id.as_str(),
        );
        let employee = EmployeeId::from("emp-1");
        let run = RunId::from("run-1");
        assert!(
            !store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
        // A dangling join row (missing dep task) also blocks.
        assert!(
            !store
                .claim_task(&orphan.id, &employee, &run, "t2", 100)
                .unwrap()
        );

        assert!(
            store
                .claim_task(&dependency.id, &employee, &run, "t0", 100)
                .unwrap()
        );
        assert!(
            store
                .settle_task(&dependency.id, "t0", TaskState::Done, None, None, None)
                .unwrap()
        );
        assert!(
            store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
        assert!(
            !store
                .claim_task(&orphan.id, &employee, &run, "t2", 100)
                .unwrap()
        );

        let missing = sample_task("missing");
        store.insert_task(&missing).unwrap();
        assert!(
            store
                .claim_task(&missing.id, &employee, &run, "tm", 100)
                .unwrap()
        );
        assert!(
            store
                .settle_task(&missing.id, "tm", TaskState::Done, None, None, None)
                .unwrap()
        );
        assert!(
            store
                .claim_task(&orphan.id, &employee, &run, "t2", 100)
                .unwrap()
        );
    }

    #[test]
    fn claim_honours_json_deps_when_join_rows_absent() {
        let (store, _dir) = open_store();
        let dependency = sample_task("task-0");
        let mut dependent = sample_task("task-1");
        dependent.depends_on = vec![CompanyTaskId::from("task-0")];
        store.insert_task(&dependency).unwrap();
        store.insert_task(&dependent).unwrap();
        // Task inserted before the join table existed: no join rows, so
        // the JSON list must still block the claim.
        raw_sql(
            &store,
            "DELETE FROM company_task_deps WHERE task_id=?1",
            dependent.id.as_str(),
        );
        let employee = EmployeeId::from("emp-1");
        let run = RunId::from("run-1");
        assert!(
            !store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
        assert!(
            store
                .claim_task(&dependency.id, &employee, &run, "t0", 100)
                .unwrap()
        );
        assert!(
            store
                .settle_task(&dependency.id, "t0", TaskState::Done, None, None, None)
                .unwrap()
        );
        assert!(
            store
                .claim_task(&dependent.id, &employee, &run, "t1", 100)
                .unwrap()
        );
    }

    #[test]
    fn renew_task_lease_guard() {
        let (store, _dir) = open_store();
        let task = sample_task("task-1");
        store.insert_task(&task).unwrap();
        assert!(
            !store.renew_task_lease(&task.id, "good", 555).unwrap(),
            "unclaimed task has no lease to renew"
        );

        let employee = EmployeeId::from("emp-1");
        assert!(
            store
                .claim_task(&task.id, &employee, &RunId::from("run-1"), "good", 100)
                .unwrap()
        );
        assert!(!store.renew_task_lease(&task.id, "wrong", 555).unwrap());
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(
            stored.checkout.expect("checkout").lease_expires_at_ms.get(),
            100
        );

        assert!(store.renew_task_lease(&task.id, "good", 555).unwrap());
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(
            stored.checkout.expect("checkout").lease_expires_at_ms.get(),
            555
        );

        assert!(
            store
                .settle_task(&task.id, "good", TaskState::InProgress, None, None, None)
                .unwrap()
        );
        assert!(store.renew_task_lease(&task.id, "good", 777).unwrap());
        let stored = store.get_task(&task.id).unwrap().unwrap();
        assert_eq!(
            stored.checkout.expect("checkout").lease_expires_at_ms.get(),
            777
        );

        // Settling out of an owned state clears the checkout: no renewal.
        assert!(
            store
                .settle_task(&task.id, "good", TaskState::Review, None, None, None)
                .unwrap()
        );
        assert!(!store.renew_task_lease(&task.id, "good", 999).unwrap());
    }

    // -- Phase 4 schedules: employee/policy columns + materialize policy --

    /// 2026-01-01T00:00:00Z.
    const DAY0: i64 = 1_767_225_600_000;

    fn sample_schedule(id: &str) -> ScheduleRow {
        ScheduleRow {
            id: ScheduleId::new(id),
            name: "routine".to_string(),
            enabled: true,
            paused: false,
            trigger: ScheduleTrigger::Every {
                every_seconds: SafeU64::new(60),
            },
            workspace_id: WorkspaceId::new("ws-1"),
            prompt: "do the work".to_string(),
            model_ref: None,
            mode: Default::default(),
            isolation: RunIsolation::Worktree,
            delegate_agents: Vec::new(),
            mcp_servers: Vec::new(),
            per_run_max_turns: None,
            per_run_max_tokens: None,
            per_run_timeout_secs: None,
            next_run_at_ms: Some(DAY0),
            last_run_at_ms: None,
            last_outcome: None,
            run_count: 0,
            skipped_count: 0,
            created_at_ms: DAY0,
            updated_at_ms: DAY0,
            employee_id: None,
            task_kinds: vec![TaskKind::Work],
            policy: SchedulePolicy::default(),
            session_reuse: SessionReuse::Fresh,
            runs_today: 0,
            runs_day_key: None,
        }
    }

    fn materialize(
        store: &SchedulerStore,
        schedule: &ScheduleRow,
        wall: i64,
    ) -> MaterializeOutcome {
        store
            .materialize_one(
                &schedule.id,
                wall,
                RunId::new(format!("run-{}-{wall}", schedule.id.as_str())),
                |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 60_000), false)),
            )
            .unwrap()
            .unwrap()
    }

    #[test]
    fn schedule_phase4_fields_round_trip() {
        let (store, _dir) = open_store();
        let mut schedule = sample_schedule("sched-p4");
        schedule.employee_id = Some(EmployeeId::from("eng-1"));
        schedule.task_kinds = vec![TaskKind::Work, TaskKind::Review];
        schedule.policy = SchedulePolicy {
            max_runs_per_day: Some(SafeU64::new(3)),
            cooldown_secs: Some(SafeU64::new(120)),
            expires_at_ms: Some(SafeU64::new(1_900_000_000_000)),
        };
        schedule.session_reuse = SessionReuse::Thread;
        schedule.runs_today = 2;
        schedule.runs_day_key = Some("2026-01-01".to_string());
        store.insert_schedule(&schedule).unwrap();
        assert_eq!(
            store.get_schedule(&schedule.id).unwrap(),
            Some(schedule.clone())
        );
        let dto = schedule.to_dto();
        assert_eq!(
            dto.employee_id.as_ref().map(|id| id.as_str()),
            Some("eng-1")
        );
        assert_eq!(dto.task_kinds, vec![TaskKind::Work, TaskKind::Review]);
        assert_eq!(dto.policy, schedule.policy);
        assert_eq!(dto.session_reuse, SessionReuse::Thread);
    }

    #[test]
    fn schedule_columns_migrate_pre_phase4_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schedules (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL,
                    paused INTEGER NOT NULL, trigger_kind TEXT NOT NULL,
                    trigger_params TEXT NOT NULL, workspace_id TEXT NOT NULL,
                    prompt TEXT NOT NULL, model_ref TEXT, mode TEXT NOT NULL,
                    isolation TEXT NOT NULL, delegate_agents TEXT NOT NULL,
                    mcp_servers TEXT NOT NULL, per_run_max_turns INTEGER,
                    per_run_max_tokens INTEGER, per_run_timeout_secs INTEGER,
                    next_run_at_ms INTEGER, last_run_at_ms INTEGER, last_outcome TEXT,
                    run_count INTEGER NOT NULL, skipped_count INTEGER NOT NULL,
                    created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO schedules VALUES \
                 ('sched-old','old',1,0,'every',\
                 '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,\
                 'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1)",
                [],
            )
            .unwrap();
        }
        let store = SchedulerStore::open(&path).unwrap();
        let migrated = store
            .get_schedule(&ScheduleId::new("sched-old"))
            .unwrap()
            .expect("pre-phase4 row survives migration");
        assert_eq!(migrated.employee_id, None);
        assert_eq!(migrated.task_kinds, vec![TaskKind::Work]);
        assert_eq!(migrated.policy, SchedulePolicy::default());
        assert_eq!(migrated.session_reuse, SessionReuse::Fresh);
        assert_eq!(migrated.runs_today, 0);
        assert_eq!(migrated.runs_day_key, None);
    }

    #[test]
    fn materialize_expiry_disables_and_skips() {
        let (store, _dir) = open_store();
        let mut schedule = sample_schedule("sched-exp");
        schedule.policy.expires_at_ms = Some(SafeU64::new(DAY0 as u64));
        store.insert_schedule(&schedule).unwrap();
        // expires_at_ms == now counts as expired.
        assert_eq!(
            materialize(&store, &schedule, DAY0),
            MaterializeOutcome::Skipped
        );
        let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
        assert!(!stored.enabled, "expired schedule disables itself");
        assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
    }

    #[test]
    fn materialize_cooldown_boundary_before_at_after() {
        let (store, _dir) = open_store();
        let mut schedule = sample_schedule("sched-cd");
        schedule.policy.cooldown_secs = Some(SafeU64::new(180));
        schedule.last_run_at_ms = Some(DAY0 - 120_000);
        store.insert_schedule(&schedule).unwrap();
        // Before the boundary (last + 180s = DAY0 + 60s): blocked, the
        // slot moves to the cooldown end instead of being lost.
        assert_eq!(
            materialize(&store, &schedule, DAY0),
            MaterializeOutcome::Skipped
        );
        let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
        assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000));
        assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
        // At the boundary exactly: allowed.
        let outcome = materialize(&store, &stored, DAY0 + 60_000);
        assert!(matches!(outcome, MaterializeOutcome::Materialized(_)));
        // After: a fresh schedule whose cooldown ended long ago runs.
        let mut later = sample_schedule("sched-cd2");
        later.policy.cooldown_secs = Some(SafeU64::new(180));
        later.last_run_at_ms = Some(DAY0 - 3_600_000);
        later.next_run_at_ms = Some(DAY0);
        store.insert_schedule(&later).unwrap();
        assert!(matches!(
            materialize(&store, &later, DAY0),
            MaterializeOutcome::Materialized(_)
        ));
    }

    #[test]
    fn materialize_daily_cap_blocks_and_day_rollover_resets() {
        let (store, _dir) = open_store();
        let mut schedule = sample_schedule("sched-cap");
        schedule.policy.max_runs_per_day = Some(SafeU64::new(2));
        schedule.runs_today = 2;
        schedule.runs_day_key = Some("2026-01-01".to_string());
        store.insert_schedule(&schedule).unwrap();
        assert_eq!(
            materialize(&store, &schedule, DAY0),
            MaterializeOutcome::Skipped
        );
        let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
        assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000), "cap advances");
        assert_eq!(stored.runs_today, 2);
        assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
        // Next UTC day: the counter resets and the run materializes,
        // counting as the first run of the new day.
        let next_day = DAY0 + 86_400_000;
        assert!(matches!(
            materialize(&store, &stored, next_day),
            MaterializeOutcome::Materialized(_)
        ));
        let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
        assert_eq!(stored.runs_today, 1);
        assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-02"));
    }

    #[test]
    fn materialize_allowed_path_still_collapses_catch_up() {
        let (store, _dir) = open_store();
        let schedule = sample_schedule("sched-cu");
        store.insert_schedule(&schedule).unwrap();
        // The caller-side advance logic collapses missed slots; the
        // store trusts the computed next slot verbatim on the allowed
        // path (here: an hour of missed minute slots at once).
        let outcome = store
            .materialize_one(
                &schedule.id,
                DAY0 + 3_600_000,
                RunId::new("run-cu"),
                |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 3_600_000), true)),
            )
            .unwrap()
            .unwrap();
        let MaterializeOutcome::Materialized(run) = outcome else {
            panic!("expected materialized, got {outcome:?}");
        };
        assert!(run.catch_up);
        let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
        assert_eq!(stored.next_run_at_ms, Some(DAY0 + 3_600_000));
        assert_eq!(stored.last_run_at_ms, Some(DAY0 + 3_600_000));
        assert_eq!(stored.runs_today, 1);
        assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-01"));
    }

    fn review_pair(prefix: &str) -> (CompanyTask, CompanyTask) {
        let work_id = format!("{prefix}-work");
        let review_id = format!("{prefix}-review");
        let mut work = sample_task(&work_id);
        work.state = TaskState::Review;
        let mut review = sample_task(&review_id);
        review.kind = TaskKind::Review;
        review.state = TaskState::Claimed;
        review.checkout = Some(TaskCheckout {
            run_id: RunId::from("run-1"),
            employee_id: EmployeeId::from("reviewer"),
            claim_token: "tok".to_string(),
            lease_expires_at_ms: SafeU64::new(9_999),
        });
        (work, review)
    }

    fn approval_entry(action_key: &str) -> ApprovalEntry {
        ApprovalEntry {
            run_id: RunId::from("company-review-review-1"),
            session_id: None,
            schedule_id: None,
            category: PermissionCategory::ExternalAgent,
            reason: "Review escalated".to_string(),
            details: "stuck".to_string(),
            action_key: action_key.to_string(),
            since_at_ms: SafeU64::new(10),
            dispatch_id: None,
            task_id: Some(CompanyTaskId::from("review-1")),
            review_of: Some(CompanyTaskId::from("work-1")),
            requested_by: Some(EmployeeId::from("reviewer")),
        }
    }

    #[test]
    fn settle_review_and_requeue_is_atomic() {
        let (store, _dir) = open_store();
        let (work, review) = review_pair("first");
        store.insert_task(&work).unwrap();
        store.insert_task(&review).unwrap();
        let task_review = sample_review();
        let outcome = store
            .settle_review_and_requeue(&review.id, "tok", &task_review, &work.id, "new brief")
            .unwrap();
        assert_eq!(outcome, FinalizeReviewOutcome::Applied);
        let stored_review = store.get_task(&review.id).unwrap().unwrap();
        assert_eq!(stored_review.state, TaskState::Done);
        assert_eq!(stored_review.review.as_ref(), Some(&task_review));
        assert!(stored_review.checkout.is_none());
        let stored_work = store.get_task(&work.id).unwrap().unwrap();
        assert_eq!(stored_work.state, TaskState::Ready);
        assert_eq!(stored_work.attempt, SafeU64::new(1));
        assert_eq!(stored_work.brief, "new brief");

        // A non-review work task makes the whole transition roll back.
        let (work2, review2) = review_pair("second");
        let mut work2 = work2;
        work2.state = TaskState::Done;
        store.insert_task(&work2).unwrap();
        store.insert_task(&review2).unwrap();
        let outcome = store
            .settle_review_and_requeue(&review2.id, "tok", &task_review, &work2.id, "brief")
            .unwrap();
        assert_eq!(outcome, FinalizeReviewOutcome::WorkNotReview);
        let stored_review2 = store.get_task(&review2.id).unwrap().unwrap();
        assert_eq!(stored_review2.state, TaskState::Claimed);
        assert!(stored_review2.review.is_none());
        assert_eq!(
            stored_review2.checkout.expect("checkout kept").claim_token,
            "tok"
        );

        // Wrong claim token changes neither row.
        let outcome = store
            .settle_review_and_requeue(&review2.id, "wrong", &task_review, &work2.id, "brief")
            .unwrap();
        assert_eq!(outcome, FinalizeReviewOutcome::ReviewNotOwned);
        let stored_review2 = store.get_task(&review2.id).unwrap().unwrap();
        assert_eq!(stored_review2.state, TaskState::Claimed);
        assert_eq!(
            store.get_task(&work2.id).unwrap().unwrap().state,
            TaskState::Done
        );
    }

    #[test]
    fn settle_review_and_insert_approval_is_atomic() {
        let (store, _dir) = open_store();
        let (work, review) = review_pair("first");
        store.insert_task(&work).unwrap();
        store.insert_task(&review).unwrap();
        let entry = approval_entry("company-review-review-1");
        let outcome = store
            .settle_review_and_insert_approval(
                &review.id,
                "tok",
                &sample_review(),
                &entry,
                Some(&WorkspaceId::from("ws-1")),
            )
            .unwrap();
        assert_eq!(outcome, FinalizeReviewOutcome::Applied);
        assert_eq!(
            store.get_task(&review.id).unwrap().unwrap().state,
            TaskState::Done
        );
        assert_eq!(
            store.get_company_approval(&entry.action_key).unwrap(),
            Some(entry.clone())
        );

        let (work2, review2) = review_pair("second");
        store.insert_task(&work2).unwrap();
        store.insert_task(&review2).unwrap();
        let entry2 = approval_entry("company-review-review-2");
        let outcome = store
            .settle_review_and_insert_approval(
                &review2.id,
                "wrong",
                &sample_review(),
                &entry2,
                Some(&WorkspaceId::from("ws-1")),
            )
            .unwrap();
        assert_eq!(outcome, FinalizeReviewOutcome::ReviewNotOwned);
        assert_eq!(
            store.get_task(&review2.id).unwrap().unwrap().state,
            TaskState::Claimed
        );
        assert_eq!(
            store.get_company_approval(&entry2.action_key).unwrap(),
            None
        );
    }

    #[test]
    fn company_approvals_filter_by_workspace_and_legacy_null() {
        let (store, _dir) = open_store();
        let first = approval_entry("key-1");
        let mut second = approval_entry("key-2");
        second.since_at_ms = SafeU64::new(11);
        let legacy = approval_entry("key-legacy");
        let ws1 = WorkspaceId::from("ws-1");
        let ws2 = WorkspaceId::from("ws-2");
        store.insert_company_approval(&first, Some(&ws1)).unwrap();
        store.insert_company_approval(&second, Some(&ws2)).unwrap();
        store.insert_company_approval(&legacy, None).unwrap();
        let all = store.list_company_approvals(None).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            store.list_company_approvals(Some(&ws1)).unwrap(),
            vec![first]
        );
        assert_eq!(
            store.list_company_approvals(Some(&ws2)).unwrap(),
            vec![second]
        );
        assert!(store.delete_company_approval("key-1").unwrap());
        assert!(!store.delete_company_approval("key-1").unwrap());
        assert_eq!(store.get_company_approval("key-1").unwrap(), None);
    }

    #[test]
    fn task_resolved_model_round_trips_and_clears() {
        let (store, _dir) = open_store();
        let task = sample_task("task-model");
        store.insert_task(&task).unwrap();
        assert_eq!(store.task_resolved_model(&task.id).unwrap(), None);
        let resolved = model("mock", "resolved-same");
        assert!(
            store
                .set_task_resolved_model(&task.id, Some(&resolved))
                .unwrap()
        );
        assert_eq!(store.task_resolved_model(&task.id).unwrap(), Some(resolved));
        assert!(store.set_task_resolved_model(&task.id, None).unwrap());
        assert_eq!(store.task_resolved_model(&task.id).unwrap(), None);
    }

    #[test]
    fn skill_version_store_records_heads_orders_and_cas_restores() {
        let (store, _dir) = open_store();
        store
            .record_skill_version("rust", "v1", "body-1", "upsert", 100)
            .unwrap();
        store
            .record_skill_version("rust", "v2", "body-2", "upsert", 200)
            .unwrap();
        store
            .record_skill_version("rust", "v3", "body-3", "install", 200)
            .unwrap();
        let versions = store.list_skill_versions("rust").unwrap();
        assert_eq!(
            versions
                .iter()
                .map(|version| version.version.as_str())
                .collect::<Vec<_>>(),
            vec!["v3", "v2", "v1"]
        );
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v3"));
        let (meta, body) = store.get_skill_version("rust", "v1").unwrap().unwrap();
        assert_eq!((meta.version.as_str(), body.as_str()), ("v1", "body-1"));

        assert_eq!(
            store.restore_skill_head("rust", "v1", "v2", 300).unwrap(),
            SkillRestoreOutcome::StaleHead {
                head: Some("v3".to_string())
            }
        );
        match store.restore_skill_head("rust", "v1", "v3", 300).unwrap() {
            SkillRestoreOutcome::Restored { version, body } => {
                assert_eq!(version.version, "v1");
                assert_eq!(body, "body-1");
            }
            other => panic!("expected restored, got {other:?}"),
        }
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
        // Same-hash content keeps the immutable row and still moves the head.
        store
            .record_skill_version("rust", "v1", "body-1", "ignored", 400)
            .unwrap();
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
        let versions = store.list_skill_versions("rust").unwrap();
        assert_eq!(versions.len(), 3);
        let v1 = versions
            .iter()
            .find(|version| version.version == "v1")
            .unwrap();
        assert_eq!(v1.created_ms, SafeU64::new(100));
        assert_eq!(v1.note, "upsert");
        assert_eq!(
            store
                .restore_skill_head("rust", "missing", "v1", 500)
                .unwrap(),
            SkillRestoreOutcome::NotFound
        );
    }

    #[test]
    fn skill_binding_round_trips_and_eval_runs_track_passing_gate() {
        let (store, _dir) = open_store();
        let binding = SkillBinding {
            employee_id: EmployeeId::from("emp-1"),
            skill: "rust".to_string(),
            version: "v1".to_string(),
            override_reason: "owner".to_string(),
        };
        store.upsert_skill_binding(&binding).unwrap();
        assert_eq!(
            store
                .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
                .unwrap(),
            Some(binding.clone())
        );
        let mut updated = binding.clone();
        updated.version = "v2".to_string();
        updated.override_reason = String::new();
        store.upsert_skill_binding(&updated).unwrap();
        assert_eq!(
            store
                .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
                .unwrap(),
            Some(updated.clone())
        );

        let suite = EvalSuite {
            id: "suite-1".to_string(),
            name: "Smoke".to_string(),
            workspace_id: WorkspaceId::from("ws-1"),
            cases: Vec::new(),
        };
        store.upsert_eval_suite(&suite, 10).unwrap();
        store
            .upsert_eval_suite(
                &EvalSuite {
                    name: "Smoke v2".to_string(),
                    ..suite.clone()
                },
                20,
            )
            .unwrap();
        let loaded = store.get_eval_suite("suite-1").unwrap().unwrap();
        assert_eq!(loaded.name, "Smoke v2");
        assert_eq!(loaded.cases, suite.cases);

        let mut run = EvalRun {
            id: "eval-1".to_string(),
            suite_id: "suite-1".to_string(),
            skill_version: Some("v2".to_string()),
            employee_id: EmployeeId::from("emp-1"),
            model_ref: model("mock", "mock"),
            state: RunState::Running,
            case_ids: vec!["c1".to_string()],
            results: Vec::new(),
            spent_usd: "0".to_string(),
            notes: String::new(),
            created_ms: SafeU64::new(1),
        };
        store.insert_eval_run(&run).unwrap();
        assert_eq!(store.get_eval_run("eval-1").unwrap(), Some(run.clone()));
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
                .unwrap()
        );
        run.state = RunState::Done;
        run.results = vec![EvalResult {
            case_id: "c1".to_string(),
            passed: true,
            score: None,
            notes: "ok".to_string(),
            changeset_id: None,
        }];
        assert!(store.save_eval_run(&run).unwrap());
        assert!(
            store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
                .unwrap()
        );
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v1")
                .unwrap()
        );
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-2"), "v2")
                .unwrap()
        );
        run.results.push(EvalResult {
            case_id: "c2".to_string(),
            passed: false,
            score: None,
            notes: "no".to_string(),
            changeset_id: None,
        });
        store.save_eval_run(&run).unwrap();
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
                .unwrap()
        );
        // A failed run does not satisfy the gate even when every result passed.
        run.state = RunState::Failed;
        run.results.pop();
        store.save_eval_run(&run).unwrap();
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
                .unwrap()
        );
        // An empty result list never passes.
        run.state = RunState::Done;
        run.results.clear();
        store.save_eval_run(&run).unwrap();
        assert!(
            !store
                .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
                .unwrap()
        );
    }

    #[test]
    fn promotion_gate_requires_exact_snapshotted_case_coverage() {
        let (store, _dir) = open_store();
        let employee = EmployeeId::from("emp-1");
        let passing = |case_id: &str| EvalResult {
            case_id: case_id.to_string(),
            passed: true,
            score: None,
            notes: "ok".to_string(),
            changeset_id: None,
        };
        let mut run = EvalRun {
            id: "eval-gate".to_string(),
            suite_id: "suite-1".to_string(),
            skill_version: Some("v1".to_string()),
            employee_id: employee.clone(),
            model_ref: model("mock", "mock"),
            state: RunState::Done,
            case_ids: vec!["c1".to_string(), "c2".to_string()],
            results: Vec::new(),
            spent_usd: "0".to_string(),
            notes: String::new(),
            created_ms: SafeU64::new(1),
        };
        store.insert_eval_run(&run).unwrap();

        // Partial results (one of two snapshotted cases) must not pass.
        run.results = vec![passing("c1")];
        store.save_eval_run(&run).unwrap();
        assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

        // A duplicate result covering only one id must not pass.
        run.results = vec![passing("c1"), passing("c1")];
        store.save_eval_run(&run).unwrap();
        assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

        // An extra/unknown case id must not pass.
        run.results = vec![passing("c1"), passing("c3")];
        store.save_eval_run(&run).unwrap();
        assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

        // Exact coverage, all passed, no duplicates passes.
        run.results = vec![passing("c1"), passing("c2")];
        store.save_eval_run(&run).unwrap();
        assert!(store.has_passing_eval_run(&employee, "v1").unwrap());

        // Legacy rows without the case-id snapshot never pass.
        {
            let conn = store.lock().unwrap();
            conn.execute(
                "INSERT INTO eval_runs (id, suite_id, skill_version, employee_id, model_ref, \
                 state, results_json, spent_usd, created_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    "eval-legacy",
                    "suite-1",
                    "v2",
                    "emp-1",
                    json_text(&model("mock", "mock")),
                    bare(&RunState::Done),
                    json_text(&vec![passing("c1")]),
                    "0",
                    1_i64,
                ],
            )
            .unwrap();
        }
        assert!(!store.has_passing_eval_run(&employee, "v2").unwrap());
    }

    #[test]
    fn consume_preapproved_keys_removes_only_consumed_keys_of_claimed_run() {
        let (store, _dir) = open_store();
        let schedule = sample_schedule("sched-budget");
        store.insert_schedule(&schedule).unwrap();
        let mut run =
            RunRow::from_schedule(&schedule, RunId::new("run-budget"), 1_000, false, 1_000);
        run.preapproved_keys = vec!["budget-key".to_string(), "perm-key".to_string()];
        store.insert_run(&run).unwrap();
        assert!(store.claim_run(&run.id, "tok", 1_000, 9_999).unwrap());

        let consumed = vec!["budget-key".to_string()];
        assert!(
            !store
                .consume_preapproved_keys(&run.id, "wrong", &consumed)
                .unwrap()
        );
        assert_eq!(
            store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
            vec!["budget-key", "perm-key"]
        );

        assert!(
            store
                .consume_preapproved_keys(&run.id, "tok", &consumed)
                .unwrap()
        );
        assert_eq!(
            store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
            vec!["perm-key"]
        );
        // A future attempt sees the permission approval but not the budget one.
        assert!(
            store
                .consume_preapproved_keys(&run.id, "tok", &consumed)
                .unwrap()
        );
        assert_eq!(
            store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
            vec!["perm-key"]
        );
    }
}
