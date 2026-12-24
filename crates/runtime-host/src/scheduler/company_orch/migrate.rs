//! One-way migration of legacy company tasks into the orchestration core
//! (PH22 · TASK-ORCH-022).
//!
//! Before any write a consistent SQLite backup is produced with
//! `VACUUM INTO` under `<profile>/backups/` and verified. The migration runs
//! in one transaction and records an `applied` marker in
//! `company_orch_migration`; rollback is restoring that backup file and
//! turning `company.orchestration_core` off.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use windagent_protocol::v3::{
    CompanyTask, CompanyTaskId, Goal, GoalId, OrchRun, OrchRunId, OrchTask, OrchTaskId,
    OrchTaskState, Project, SafeU64, TaskKind, TaskState, WorkspaceId,
};
use windagent_store::ProfileRoot;
use windagent_store::eventlog::now_ms;

use super::projection::{company_task_from, task_kind_to_orch};
use crate::work::company::{
    COMPANY_TASK_COLUMNS, GOAL_COLUMNS, PROJECT_COLUMNS, goal_from_row, project_from_row,
    task_from_row,
};
use crate::work::company_runs::{self, CompanyRunRow, CompanyTaskMeta, MIGRATION_ID, MigrationRow};
use crate::work::orchestration::{
    APPROVAL_KIND_COMPANY_REVIEW, OrchApprovalRow, company_review_action_summary,
    insert_orch_approval_row, insert_orch_run_row, insert_orch_task_row, new_orch_approval_id,
    new_orch_run_id, new_orch_task_id,
};
use crate::work::{StoreError, StoreResult, WorkStore};

/// Keep at most this many `company-orch-*.sqlite` backups in
/// `<profile>/backups/` after a successful migration.
pub(crate) const MAX_COMPANY_ORCH_BACKUPS: usize = 5;
const RESTORE_MARKER_FILE: &str = "company-orch-restore.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    Applied {
        backup_path: String,
        counts: serde_json::Value,
    },
    AlreadyApplied,
}

/// Outcome of the one-time `company_approvals` -> `orch_approvals` backfill
/// (sub-marker `orch_approvals` in `company_orch_migration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsMigrationOutcome {
    /// Main `orch_core` migration has not been applied yet (nothing to do).
    NotRequired,
    AlreadyApplied,
    Applied {
        backup_path: String,
        migrated: u64,
    },
}

fn now_i64() -> i64 {
    now_ms().max(0)
}

/// True when the one-way migration marker exists with status `applied`.
pub(crate) fn migration_applied_conn(conn: &Connection) -> StoreResult<bool> {
    Ok(company_runs::get_migration(conn, MIGRATION_ID)?.is_some_and(|row| row.status == "applied"))
}

/// Refuses the legacy company path after a one-way migration until the
/// backup is restored.
pub(crate) fn old_path_blocked(store: &WorkStore) -> Result<bool, String> {
    store
        .with_conn(migration_applied_conn)
        .map_err(|error| error.to_string())
}

fn active_company_work(conn: &Connection) -> StoreResult<(u64, u64)> {
    // A claimed/in_progress row with an active checkout is work in flight;
    // rows without a checkout are stale projections and migrate normally.
    let tasks: i64 = conn.query_row(
        "SELECT COUNT(*) FROM company_tasks \
         WHERE state IN ('claimed', 'in_progress') \
           AND (checkout_run_id IS NOT NULL OR checkout_claim_token IS NOT NULL)",
        [],
        |row| row.get(0),
    )?;
    let runs: i64 = conn.query_row(
        "SELECT COUNT(*) FROM runs r \
         WHERE r.state IN ('queued', 'running', 'needs_approval') \
           AND (r.schedule_id IN (SELECT id FROM schedules \
                                   WHERE employee_id IS NOT NULL \
                                      OR prompt LIKE 'COMPANY_EMPLOYEE:%') \
                OR r.prompt LIKE 'COMPANY_EMPLOYEE:%')",
        [],
        |row| row.get(0),
    )?;
    Ok((
        u64::try_from(tasks.max(0)).unwrap_or(0),
        u64::try_from(runs.max(0)).unwrap_or(0),
    ))
}

fn backup_path_for(profile_root: &ProfileRoot) -> PathBuf {
    let dir = profile_root.backups_dir();
    let stamp = now_i64();
    let mut candidate = dir.join(format!("company-orch-{stamp}.sqlite"));
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = dir.join(format!("company-orch-{stamp}-{suffix}.sqlite"));
        suffix = suffix.saturating_add(1);
    }
    candidate
}

fn verify_backup(
    path: &Path,
    source_tasks: i64,
    source_deps: i64,
    source_goals: i64,
) -> Result<(), String> {
    let conn = Connection::open(path).map_err(|error| format!("backup open failed: {error}"))?;
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("backup integrity check failed: {error}"))?;
    if check != "ok" {
        return Err(format!("backup integrity check returned {check:?}"));
    }
    let tasks: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_tasks", [], |row| row.get(0))
        .map_err(|error| format!("backup count failed: {error}"))?;
    let deps: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_task_deps", [], |row| {
            row.get(0)
        })
        .map_err(|error| format!("backup count failed: {error}"))?;
    let goals: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_goals", [], |row| row.get(0))
        .map_err(|error| format!("backup count failed: {error}"))?;
    if tasks != source_tasks || deps != source_deps || goals != source_goals {
        return Err(format!(
            "backup counts mismatch (tasks {tasks}/{source_tasks}, deps {deps}/{source_deps}, goals {goals}/{source_goals})"
        ));
    }
    Ok(())
}

fn load_goals(conn: &Connection) -> StoreResult<Vec<Goal>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {GOAL_COLUMNS} FROM company_goals ORDER BY created_ms, id"
    ))?;
    let rows = stmt.query_map([], goal_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_projects(conn: &Connection) -> StoreResult<Vec<Project>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {PROJECT_COLUMNS} FROM company_projects ORDER BY created_ms, id"
    ))?;
    let rows = stmt.query_map([], project_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_tasks(conn: &Connection) -> StoreResult<Vec<CompanyTask>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COMPANY_TASK_COLUMNS} FROM company_tasks ORDER BY created_ms, id"
    ))?;
    let rows = stmt.query_map([], task_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_resolved_models(conn: &Connection) -> StoreResult<HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT id, resolved_model FROM company_tasks")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, model) = row?;
        if let Some(model) = model {
            out.insert(id, model);
        }
    }
    Ok(out)
}

fn load_dep_edges(conn: &Connection) -> StoreResult<HashMap<String, Vec<String>>> {
    let mut stmt = conn.prepare("SELECT task_id, depends_on_id FROM company_task_deps")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let (task_id, depends_on_id) = row?;
        out.entry(task_id).or_default().push(depends_on_id);
    }
    Ok(out)
}

fn company_workspace(conn: &Connection) -> StoreResult<Option<String>> {
    conn.query_row(
        "SELECT workspace_id FROM schedules \
         WHERE employee_id IS NOT NULL OR prompt LIKE 'COMPANY_EMPLOYEE:%' \
         ORDER BY created_at_ms, id LIMIT 1",
        [],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn mapped_orch_state(state: TaskState, cancelled: &mut bool) -> OrchTaskState {
    match state {
        TaskState::Backlog | TaskState::Blocked => OrchTaskState::Blocked,
        TaskState::Ready => OrchTaskState::Ready,
        // Active claims are refused before migration; if one slips through
        // map it to ready so it can be re-dispatched rather than stranded.
        TaskState::Claimed | TaskState::InProgress => OrchTaskState::Ready,
        TaskState::Review | TaskState::Done => OrchTaskState::Completed,
        TaskState::Failed => OrchTaskState::Failed,
        TaskState::Cancelled => {
            *cancelled = true;
            OrchTaskState::Failed
        }
    }
}

// -- Company approvals -> orch_approvals (PH22 follow-up) -------------------

struct LegacyApprovalRow {
    action_key: String,
    run_id: String,
    session_id: Option<String>,
    schedule_id: Option<String>,
    category: String,
    reason: String,
    details: String,
    task_id: Option<String>,
    review_of: Option<String>,
    requested_by: Option<String>,
    since_at_ms: i64,
    workspace_id: Option<String>,
}

fn approvals_migration_applied_conn(conn: &Connection) -> StoreResult<bool> {
    Ok(
        company_runs::get_migration(conn, company_runs::APPROVALS_MIGRATION_ID)?
            .is_some_and(|row| row.status == "applied"),
    )
}

fn load_legacy_company_approvals(conn: &Connection) -> StoreResult<Vec<LegacyApprovalRow>> {
    let mut stmt = conn.prepare(
        "SELECT action_key, run_id, session_id, schedule_id, category, reason, details, \
         task_id, review_of, requested_by, since_at_ms, workspace_id \
         FROM company_approvals ORDER BY since_at_ms, action_key",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(LegacyApprovalRow {
            action_key: row.get(0)?,
            run_id: row.get(1)?,
            session_id: row.get(2)?,
            schedule_id: row.get(3)?,
            category: row.get(4)?,
            reason: row.get(5)?,
            details: row.get(6)?,
            task_id: row.get(7)?,
            review_of: row.get(8)?,
            requested_by: row.get(9)?,
            since_at_ms: row.get(10)?,
            workspace_id: row.get(11)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Moves every remaining `company_approvals` row into `orch_approvals`
/// (`kind='company_review'`) and writes the `orch_approvals` sub-marker inside
/// the caller's transaction. The legacy table is left untouched as snapshot.
fn migrate_company_approvals_tx(
    tx: &Connection,
    backup_path: &str,
    now: i64,
) -> Result<u64, String> {
    let rows = load_legacy_company_approvals(tx).map_err(|error| error.to_string())?;
    let before: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM orch_approvals WHERE kind='company_review'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    for legacy in &rows {
        let created_ms =
            SafeU64::saturating(u64::try_from(legacy.since_at_ms.max(0)).unwrap_or(u64::MAX));
        let row = OrchApprovalRow {
            id: new_orch_approval_id(),
            kind: APPROVAL_KIND_COMPANY_REVIEW.to_string(),
            run_id: legacy.run_id.clone(),
            task_id: legacy.task_id.clone(),
            dispatch_id: None,
            session_id: legacy.session_id.clone(),
            workspace_id: legacy.workspace_id.clone(),
            message_id: None,
            schedule_id: legacy.schedule_id.clone(),
            action_key: legacy.action_key.clone(),
            tool: "company_review".to_string(),
            category: legacy.category.clone(),
            reason: legacy.reason.clone(),
            details: legacy.details.clone(),
            action_summary: company_review_action_summary(&legacy.reason),
            scope: "human_only".to_string(),
            scope_reason: Some("company review escalation".to_string()),
            judge_request_json: None,
            state: "pending".to_string(),
            decide_token: None,
            decided_by: None,
            decision_reason: None,
            judge_json: None,
            created_ms,
            decided_ms: None,
            consumed_ms: None,
            review_of: legacy.review_of.clone(),
            requested_by: legacy.requested_by.clone(),
        };
        insert_orch_approval_row(tx, &row).map_err(|error| {
            format!(
                "company_approvals_migration_insert_failed: {}: {error}",
                legacy.action_key
            )
        })?;
    }
    let after: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM orch_approvals WHERE kind='company_review'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let expected = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    if after - before != expected {
        return Err(format!(
            "company_approvals_migration_count_mismatch: {} new rows for {expected} legacy approvals",
            after - before
        ));
    }
    let counts = json!({ "approvals": rows.len() });
    company_runs::insert_migration(
        tx,
        &MigrationRow {
            id: company_runs::APPROVALS_MIGRATION_ID.to_string(),
            status: "applied".to_string(),
            applied_ms: now,
            backup_path: backup_path.to_string(),
            counts_json: counts.to_string(),
            error: None,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(u64::try_from(rows.len()).unwrap_or(u64::MAX))
}

fn approvals_backup_path_for(profile_root: &ProfileRoot) -> PathBuf {
    let dir = profile_root.backups_dir();
    let stamp = now_i64();
    let mut candidate = dir.join(format!("company-orch-approvals-{stamp}.sqlite"));
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = dir.join(format!("company-orch-approvals-{stamp}-{suffix}.sqlite"));
        suffix = suffix.saturating_add(1);
    }
    candidate
}

fn verify_approvals_backup(path: &Path, source_approvals: i64) -> Result<(), String> {
    let conn = Connection::open(path).map_err(|error| format!("backup open failed: {error}"))?;
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("backup integrity check failed: {error}"))?;
    if check != "ok" {
        return Err(format!("backup integrity check returned {check:?}"));
    }
    let approvals: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
            row.get(0)
        })
        .map_err(|error| format!("backup count failed: {error}"))?;
    if approvals != source_approvals {
        return Err(format!(
            "backup approvals count mismatch ({approvals}/{source_approvals})"
        ));
    }
    Ok(())
}

/// One-time backfill for databases migrated by the previous PH22 version
/// (main marker applied, sub-marker missing). Takes its own `VACUUM INTO`
/// backup before the transaction, moves the rows, writes the sub-marker in
/// the same transaction and is idempotent. No-op when the main migration has
/// not been applied or the sub-marker is already applied.
fn run_approvals_migration(
    conn: &Connection,
    profile_root: &ProfileRoot,
) -> Result<ApprovalsMigrationOutcome, String> {
    let main_applied = company_runs::get_migration(conn, MIGRATION_ID)
        .map_err(|error| error.to_string())?
        .is_some_and(|row| row.status == "applied");
    if !main_applied {
        return Ok(ApprovalsMigrationOutcome::NotRequired);
    }
    if approvals_migration_applied_conn(conn).map_err(|error| error.to_string())? {
        return Ok(ApprovalsMigrationOutcome::AlreadyApplied);
    }
    let source_approvals: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
            row.get(0)
        })
        .map_err(|error| error.to_string())?;
    let backups_dir = profile_root.backups_dir();
    fs::create_dir_all(&backups_dir)
        .map_err(|error| format!("cannot create backups dir: {error}"))?;
    let backup_path = approvals_backup_path_for(profile_root);
    let backup_text = backup_path.to_string_lossy().into_owned();
    conn.execute("VACUUM INTO ?1", params![backup_text])
        .map_err(|error| format!("backup VACUUM INTO failed: {error}"))?;
    verify_approvals_backup(&backup_path, source_approvals)?;
    let now = now_i64();
    let tx = conn
        .unchecked_transaction()
        .map_err(|error| format!("approvals migration transaction failed: {error}"))?;
    let result = (|| -> Result<u64, String> {
        if approvals_migration_applied_conn(&tx).map_err(|error| error.to_string())? {
            return Err("already applied".to_string());
        }
        migrate_company_approvals_tx(&tx, &backup_text, now)
    })();
    match result {
        Ok(migrated) => {
            tx.commit()
                .map_err(|error| format!("approvals migration commit failed: {error}"))?;
            Ok(ApprovalsMigrationOutcome::Applied {
                backup_path: backup_text,
                migrated,
            })
        }
        Err(error) if error == "already applied" => {
            drop(tx);
            Ok(ApprovalsMigrationOutcome::AlreadyApplied)
        }
        Err(error) => {
            drop(tx);
            let _ = company_runs::insert_migration(
                conn,
                &MigrationRow {
                    id: company_runs::APPROVALS_MIGRATION_ID.to_string(),
                    status: "failed".to_string(),
                    applied_ms: now,
                    backup_path: backup_text,
                    counts_json: "{}".to_string(),
                    error: Some(error.clone()),
                },
            );
            Err(error)
        }
    }
}

/// Runs the approvals backfill when the main migration is applied and the
/// sub-marker is missing. Idempotent.
pub fn ensure_approvals_migrated(
    store: &WorkStore,
    profile_root: &ProfileRoot,
) -> Result<ApprovalsMigrationOutcome, String> {
    let outcome: Result<ApprovalsMigrationOutcome, String> = store
        .with_conn(|conn| Ok(run_approvals_migration(conn, profile_root)))
        .map_err(|error| error.to_string())?;
    outcome
}

fn run_migration(
    conn: &Connection,
    profile_root: &ProfileRoot,
    fallback_workspace: Option<&WorkspaceId>,
) -> Result<MigrationOutcome, String> {
    if let Some(row) = company_runs::get_migration(conn, MIGRATION_ID).map_err(|e| e.to_string())?
        && row.status == "applied"
    {
        return match run_approvals_migration(conn, profile_root)? {
            ApprovalsMigrationOutcome::Applied {
                backup_path,
                migrated,
            } => Ok(MigrationOutcome::Applied {
                backup_path,
                counts: json!({ "approvals": migrated, "phase": "approvals" }),
            }),
            ApprovalsMigrationOutcome::AlreadyApplied | ApprovalsMigrationOutcome::NotRequired => {
                Ok(MigrationOutcome::AlreadyApplied)
            }
        };
    }
    let (active_tasks, active_runs) = active_company_work(conn).map_err(|e| e.to_string())?;
    if active_tasks > 0 || active_runs > 0 {
        return Err(format!(
            "lifecycle_conflict: company còn {active_tasks} task đang claimed/in_progress và \
             {active_runs} run company đang queued/running/needs_approval; hãy dừng/reconcile \
             company trước khi bật company.orchestration_core"
        ));
    }

    let source_tasks: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_tasks", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    let source_deps: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_task_deps", [], |row| {
            row.get(0)
        })
        .map_err(|e| e.to_string())?;
    let source_goals: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_goals", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;

    // Backup before any write.
    let backups_dir = profile_root.backups_dir();
    std::fs::create_dir_all(&backups_dir)
        .map_err(|error| format!("cannot create backups dir: {error}"))?;
    let backup_path = backup_path_for(profile_root);
    let backup_text = backup_path.to_string_lossy().into_owned();
    conn.execute("VACUUM INTO ?1", params![backup_text])
        .map_err(|error| format!("backup VACUUM INTO failed: {error}"))?;
    verify_backup(&backup_path, source_tasks, source_deps, source_goals)?;

    let now = now_i64();
    let tx = conn
        .unchecked_transaction()
        .map_err(|error| format!("migration transaction failed: {error}"))?;
    let result = (|| -> Result<serde_json::Value, String> {
        if let Some(row) =
            company_runs::get_migration(&tx, MIGRATION_ID).map_err(|e| e.to_string())?
            && row.status == "applied"
        {
            return Err("already applied".to_string());
        }
        let (active_tasks, active_runs) = active_company_work(&tx).map_err(|e| e.to_string())?;
        if active_tasks > 0 || active_runs > 0 {
            return Err(format!(
                "lifecycle_conflict: company còn {active_tasks} task đang claimed/in_progress \
                 và {active_runs} run company đang queued/running/needs_approval"
            ));
        }
        let goals = load_goals(&tx).map_err(|e| e.to_string())?;
        let projects = load_projects(&tx).map_err(|e| e.to_string())?;
        let tasks = load_tasks(&tx).map_err(|e| e.to_string())?;
        let resolved_models = load_resolved_models(&tx).map_err(|e| e.to_string())?;
        let dep_edges = load_dep_edges(&tx).map_err(|e| e.to_string())?;
        let workspace = company_workspace(&tx)
            .map_err(|e| e.to_string())?
            .or_else(|| fallback_workspace.map(|id| id.as_str().to_string()));
        if !goals.is_empty() && workspace.is_none() {
            return Err(
                "invalid_params: company_migration_no_workspace: không tìm thấy workspace cho \
                 company (cần ít nhất một workspace đã đăng ký)"
                    .to_string(),
            );
        }

        let mut goal_run: BTreeMap<String, OrchRunId> = BTreeMap::new();
        for goal in &goals {
            let run_id = new_orch_run_id();
            let project_id = projects
                .iter()
                .find(|project| project.goal_id == goal.id)
                .map(|project| project.id.as_str().to_string());
            let run = OrchRun {
                id: run_id.clone(),
                objective: format!("{}\n{}", goal.title, goal.statement),
                coordinator_session_id: windagent_protocol::v3::SessionId::new(format!(
                    "company-pending-{}",
                    goal.id.as_str()
                )),
                created_ms: goal.created_ms,
                updated_ms: goal.updated_ms,
            };
            insert_orch_run_row(&tx, &run).map_err(|e| e.to_string())?;
            company_runs::insert_company_run(
                &tx,
                &CompanyRunRow {
                    goal_id: goal.id.as_str().to_string(),
                    run_id: run_id.as_str().to_string(),
                    workspace_id: workspace.clone().unwrap_or_default(),
                    project_id,
                    created_ms: i64::try_from(goal.created_ms.get()).unwrap_or(i64::MAX),
                },
            )
            .map_err(|e| e.to_string())?;
            goal_run.insert(goal.id.as_str().to_string(), run_id);
        }

        // First pass: assign orchestration ids and insert tasks + metadata.
        let mut task_map: BTreeMap<String, OrchTaskId> = BTreeMap::new();
        for task in &tasks {
            task_map.insert(task.id.as_str().to_string(), new_orch_task_id());
        }
        let mut created_orch: Vec<(CompanyTaskMeta, OrchTask)> = Vec::new();
        let mut deps_count = 0usize;
        for task in &tasks {
            let company_id = task.id.as_str().to_string();
            let orch_id = task_map
                .get(&company_id)
                .cloned()
                .expect("task id mapped above");
            let run_id = goal_run
                .get(task.goal_id.as_str())
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "invalid_params: company_migration_orphan_task: task {company_id} trỏ tới \
                     goal không tồn tại {}",
                        task.goal_id
                    )
                })?;
            let mut deps: Vec<String> = task
                .depends_on
                .iter()
                .map(|id| id.as_str().to_string())
                .collect();
            if let Some(extra) = dep_edges.get(&company_id) {
                for dep in extra {
                    if !deps.contains(dep) {
                        deps.push(dep.clone());
                    }
                }
            }
            let mut mapped_deps: Vec<OrchTaskId> = Vec::new();
            let mut seen = HashSet::new();
            for dep in &deps {
                let Some(dep_orch) = task_map.get(dep) else {
                    return Err(format!(
                        "invalid_params: company_migration_unknown_dep: task {company_id} phụ \
                         thuộc task không tồn tại {dep}"
                    ));
                };
                if seen.insert(dep_orch.as_str().to_string()) {
                    mapped_deps.push(dep_orch.clone());
                    deps_count += 1;
                }
            }
            let review_of_orch = task
                .review_of
                .as_ref()
                .and_then(|work| task_map.get(work.as_str()).cloned());
            if task.kind == TaskKind::Review
                && let Some(work_id) = &review_of_orch
                && !mapped_deps.iter().any(|dep| dep == work_id)
            {
                mapped_deps.push(work_id.clone());
                deps_count += 1;
            }
            let parent_id = task
                .parent_id
                .as_ref()
                .and_then(|parent| task_map.get(parent.as_str()).cloned());
            let mut cancelled = false;
            let mut orch_state = mapped_orch_state(task.state, &mut cancelled);
            if orch_state == OrchTaskState::Ready {
                let all_done = mapped_deps.iter().all(|dep| {
                    tasks
                        .iter()
                        .find(|candidate| {
                            task_map
                                .get(candidate.id.as_str())
                                .is_some_and(|id| id == dep)
                        })
                        .is_some_and(|candidate| candidate.state == TaskState::Done)
                });
                if !all_done {
                    orch_state = OrchTaskState::Pending;
                }
            }
            let resolved_model = resolved_models
                .get(&company_id)
                .and_then(|text| serde_json::from_str(text).ok());
            let meta = CompanyTaskMeta {
                orch_task_id: orch_id.as_str().to_string(),
                company_task_id: company_id.clone(),
                run_id: run_id.as_str().to_string(),
                goal_id: task.goal_id.as_str().to_string(),
                project_id: task.project_id.as_ref().map(|id| id.as_str().to_string()),
                parent_company_task_id: task.parent_id.as_ref().map(|id| id.as_str().to_string()),
                kind: task.kind,
                assignee: task.assignee.as_ref().map(|id| id.as_str().to_string()),
                department_id: task
                    .department_id
                    .as_ref()
                    .map(|id| id.as_str().to_string()),
                title: task.title.clone(),
                brief: task.brief.clone(),
                acceptance: task.acceptance.clone(),
                company_deps: task
                    .depends_on
                    .iter()
                    .map(|id| id.as_str().to_string())
                    .collect(),
                review_of_company_task_id: task
                    .review_of
                    .as_ref()
                    .map(|id| id.as_str().to_string()),
                company_state: company_runs::enum_wire(&task.state).map_err(|e| e.to_string())?,
                review: task.review.clone(),
                resolved_model,
                worktree_id: task.worktree_id.clone(),
                changeset_id: task.changeset_id.as_ref().map(|id| id.as_str().to_string()),
                checkout: task.checkout.clone(),
                attempt: task.attempt.get(),
                is_current: true,
                created_ms: i64::try_from(task.created_ms.get()).unwrap_or(i64::MAX),
                updated_ms: i64::try_from(task.updated_ms.get()).unwrap_or(i64::MAX),
            };
            let orch_task = OrchTask {
                id: orch_id.clone(),
                run_id: run_id.clone(),
                parent_id,
                kind: task_kind_to_orch(task.kind),
                title: task.title.clone(),
                spec: task.brief.clone(),
                deps: mapped_deps,
                state: orch_state,
                result: if cancelled {
                    Some("cancelled".to_string())
                } else {
                    None
                },
                note: None,
                attempt: task.attempt,
                created_ms: task.created_ms,
                updated_ms: task.updated_ms,
            };
            insert_orch_task_row(&tx, &orch_task).map_err(|e| e.to_string())?;
            company_runs::insert_meta(&tx, &meta).map_err(|e| e.to_string())?;
            created_orch.push((meta, orch_task));
        }

        // Self-check before committing: counts and current pointers.
        let meta_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM orch_company_task_meta", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;
        if meta_count != i64::try_from(tasks.len()).unwrap_or(i64::MAX) {
            return Err(format!(
                "company_migration_count_mismatch: {} meta rows for {} tasks",
                meta_count,
                tasks.len()
            ));
        }
        let current_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM orch_company_task_meta WHERE is_current=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if current_count != meta_count {
            return Err("company_migration_count_mismatch: is_current rows".to_string());
        }
        let review_count = created_orch
            .iter()
            .filter(|(meta, _)| meta.review.is_some())
            .count();
        let approvals_count = migrate_company_approvals_tx(&tx, &backup_text, now)?;
        let counts = json!({
            "goals": goals.len(),
            "runs": goal_run.len(),
            "tasks": tasks.len(),
            "deps": deps_count,
            "reviews": review_count,
            "projects": projects.len(),
            "approvals": approvals_count,
        });
        company_runs::insert_migration(
            &tx,
            &MigrationRow {
                id: MIGRATION_ID.to_string(),
                status: "applied".to_string(),
                applied_ms: now,
                backup_path: backup_text.clone(),
                counts_json: counts.to_string(),
                error: None,
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(counts)
    })();

    match result {
        Ok(counts) => {
            tx.commit()
                .map_err(|error| format!("company migration commit failed: {error}"))?;
            let _ = prune_old_backups(&backups_dir, MAX_COMPANY_ORCH_BACKUPS, Some(&backup_path));
            Ok(MigrationOutcome::Applied {
                backup_path: backup_text,
                counts,
            })
        }
        Err(error) => {
            drop(tx);
            if error != "already applied" {
                let _ = company_runs::insert_migration(
                    conn,
                    &MigrationRow {
                        id: MIGRATION_ID.to_string(),
                        status: "failed".to_string(),
                        applied_ms: now,
                        backup_path: backup_text,
                        counts_json: "{}".to_string(),
                        error: Some(error.clone()),
                    },
                );
            }
            Err(error)
        }
    }
}

/// Runs the one-way migration when `company.orchestration_core` is enabled
/// and no applied marker exists. Idempotent.
pub fn ensure_migrated(
    store: &WorkStore,
    profile_root: &ProfileRoot,
    fallback_workspace: Option<&WorkspaceId>,
) -> Result<MigrationOutcome, String> {
    let outcome: Result<MigrationOutcome, String> = store
        .with_conn(|conn| Ok(run_migration(conn, profile_root, fallback_workspace)))
        .map_err(|error| error.to_string())?;
    outcome
}

// ---------------------------------------------------------------------------
// Backup retention + controlled rollback (PH22 follow-up)
// ---------------------------------------------------------------------------

/// Parses `company-orch-<digits>[-<digits>].sqlite`; returns `(stamp, suffix)`
/// used to order backups oldest → newest.
fn parse_company_orch_backup_name(name: &str) -> Option<(u64, u64)> {
    let rest = name
        .strip_prefix("company-orch-")?
        .strip_suffix(".sqlite")?;
    let (stamp_part, suffix_part) = match rest.split_once('-') {
        Some((stamp, suffix)) => (stamp, Some(suffix)),
        None => (rest, None),
    };
    if stamp_part.is_empty() || !stamp_part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let stamp: u64 = stamp_part.parse().ok()?;
    let suffix = match suffix_part {
        None => 0,
        Some(suffix) => {
            if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            suffix.parse().ok()?
        }
    };
    Some((stamp, suffix))
}

/// True only for files named exactly like migration backups.
pub(crate) fn is_company_orch_backup_name(name: &str) -> bool {
    parse_company_orch_backup_name(name).is_some()
}

/// Deletes older `company-orch-*.sqlite` files in `dir`, keeping the newest
/// `keep` matching files (and never the current `keep_path`). Only files
/// whose names match the exact backup pattern are touched; other files and
/// directories are left alone. Returns the deleted file names.
pub(crate) fn prune_old_backups(dir: &Path, keep: usize, keep_path: Option<&Path>) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let keep_name = keep_path.and_then(|path| path.file_name().map(|name| name.to_os_string()));
    let mut candidates: Vec<((u64, u64), String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(key) = parse_company_orch_backup_name(&name) {
            candidates.push((key, name, entry.path()));
        }
    }
    candidates.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let protected_index = keep_name.as_ref().and_then(|protected| {
        candidates
            .iter()
            .position(|(_, _, path)| path.file_name() == Some(protected.as_os_str()))
    });
    let mut keep_indices: Vec<usize> = (0..candidates.len().min(keep)).collect();
    if let Some(protected) = protected_index
        && !keep_indices.contains(&protected)
    {
        // Never delete the backup recorded by the applied migration marker;
        // it takes the oldest kept slot so the total stays at most `keep`.
        if let Some(last) = keep_indices.last_mut() {
            *last = protected;
        } else {
            keep_indices.push(protected);
        }
    }
    let mut deleted = Vec::new();
    for (index, (_, name, path)) in candidates.into_iter().enumerate() {
        if keep_indices.contains(&index) {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            deleted.push(name);
        }
    }
    deleted
}

pub(crate) fn restore_marker_path(profile_root: &ProfileRoot) -> PathBuf {
    profile_root.config_dir().join(RESTORE_MARKER_FILE)
}

pub(crate) fn clear_pending_restore(profile_root: &ProfileRoot) {
    let _ = fs::remove_file(restore_marker_path(profile_root));
}

fn write_restore_marker(profile_root: &ProfileRoot, backup_path: &str) -> Result<(), String> {
    let dir = profile_root.config_dir();
    fs::create_dir_all(&dir).map_err(|error| format!("cannot create config dir: {error}"))?;
    let path = restore_marker_path(profile_root);
    let payload = json!({
        "backup_path": backup_path,
        "requested_ms": now_i64(),
    });
    let temp = path.with_extension("json.tmp");
    let encoded = serde_json::to_vec_pretty(&payload).map_err(|error| error.to_string())?;
    fs::write(&temp, encoded).map_err(|error| format!("cannot write restore marker: {error}"))?;
    fs::rename(&temp, &path).map_err(|error| format!("cannot install restore marker: {error}"))
}

/// Validates a rollback backup: must be an existing file directly inside
/// `<profile>/backups/` whose name matches the exact migration backup pattern
/// and which passes `integrity_check` with the company tables present.
fn validate_backup_path(profile_root: &ProfileRoot, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid_params: backup path rỗng".to_string());
    }
    let backups_dir = profile_root.backups_dir();
    fs::create_dir_all(&backups_dir)
        .map_err(|error| format!("internal: cannot create backups dir: {error}"))?;
    let backups_canon = backups_dir
        .canonicalize()
        .map_err(|error| format!("internal: backups dir: {error}"))?;
    let candidate = Path::new(trimmed);
    let candidate = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        backups_canon.join(candidate)
    };
    let canon = candidate
        .canonicalize()
        .map_err(|_| format!("not_found: backup {trimmed} không tồn tại"))?;
    if canon.parent() != Some(backups_canon.as_path()) {
        return Err(
            "invalid_params: backup phải nằm trực tiếp trong thư mục backups của profile"
                .to_string(),
        );
    }
    let name = canon
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if !is_company_orch_backup_name(name) {
        return Err(format!("invalid_params: tên backup không hợp lệ: {name}"));
    }
    if !canon.is_file() {
        return Err(format!("not_found: backup {name} không phải tệp"));
    }
    verify_backup_file(&canon).map_err(|error| format!("invalid_params: {error}"))?;
    Ok(canon)
}

/// Schedules a controlled rollback: validates the migration marker, refuses
/// while any company task/run/dispatch is active, validates the backup and
/// writes `<profile>/config/company-orch-restore.json`. The actual restore
/// runs on the next host start before the scheduler database is opened.
pub(crate) fn schedule_rollback(
    store: &WorkStore,
    profile_root: &ProfileRoot,
    backup: Option<&str>,
) -> Result<String, String> {
    if restore_marker_path(profile_root).exists() {
        return Err(
            "lifecycle_conflict: rollback đã được lên lịch; khởi động lại host để hoàn tất"
                .to_string(),
        );
    }
    store
        .with_conn(|conn| {
            let Some(row) = company_runs::get_migration(conn, MIGRATION_ID)? else {
                return Ok(Err(
                    "lifecycle_conflict: chưa chạy migration company.orchestration_core"
                        .to_string(),
                ));
            };
            if row.status != "applied" {
                return Ok(Err(
                    "lifecycle_conflict: migration company.orchestration_core chưa applied"
                        .to_string(),
                ));
            }
            let (legacy_tasks, legacy_runs) = active_company_work(conn)?;
            let orch_active: i64 = conn.query_row(
                "SELECT COUNT(*) FROM orch_dispatches d                  JOIN orch_company_task_meta m ON m.orch_task_id = d.task_id                  WHERE m.is_current=1 AND d.state IN ('pending', 'dispatched')",
                [],
                |row| row.get(0),
            )?;
            let orch_active = u64::try_from(orch_active.max(0)).unwrap_or(0);
            if legacy_tasks > 0 || legacy_runs > 0 || orch_active > 0 {
                return Ok(Err(format!(
                    "lifecycle_conflict: còn {legacy_tasks} task, {legacy_runs} run và                      {orch_active} dispatch company đang chạy; hãy dừng/đợi xong trước khi rollback"
                )));
            }
            let raw = backup
                .map(str::to_string)
                .unwrap_or_else(|| row.backup_path.clone());
            let validated = match validate_backup_path(profile_root, &raw) {
                Ok(path) => path,
                Err(error) => return Ok(Err(error)),
            };
            let text = validated.to_string_lossy().into_owned();
            match write_restore_marker(profile_root, &text) {
                Ok(()) => Ok(Ok(text)),
                Err(error) => Ok(Err(format!("internal: {error}"))),
            }
        })
        .map_err(|error| format!("internal: {error}"))?
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingRestoreOutcome {
    None,
    Restored {
        backup_path: String,
    },
    Failed {
        backup_path: Option<String>,
        error: String,
    },
}

fn restore_backup_file(profile_root: &ProfileRoot, backup: &Path) -> Result<(), String> {
    let target = profile_root.schedules_path();
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("cannot create usage dir: {error}"))?;
    }
    let temp = target.with_extension("sqlite.restore.tmp");
    fs::copy(backup, &temp).map_err(|error| format!("restore copy failed: {error}"))?;
    if let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&temp) {
        let _ = file.sync_all();
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = target.clone().into_os_string();
        sidecar.push(suffix);
        let _ = fs::remove_file(PathBuf::from(sidecar));
    }
    match fs::rename(&temp, &target) {
        Ok(()) => {}
        Err(rename_error) => {
            fs::copy(&temp, &target).map_err(|error| {
                format!("restore replace failed: {error} (rename: {rename_error})")
            })?;
            let _ = fs::remove_file(&temp);
        }
    }
    Ok(())
}

/// Applies a pending rollback marker before the scheduler database is opened.
/// Idempotent: a missing marker returns [`PendingRestoreOutcome::None`]. On
/// failure the marker is kept for a later retry.
pub fn apply_pending_restore(profile_root: &ProfileRoot) -> PendingRestoreOutcome {
    let marker_path = restore_marker_path(profile_root);
    if !marker_path.exists() {
        return PendingRestoreOutcome::None;
    }
    let raw = match fs::read_to_string(&marker_path) {
        Ok(raw) => raw,
        Err(error) => {
            return PendingRestoreOutcome::Failed {
                backup_path: None,
                error: format!("cannot read restore marker: {error}"),
            };
        }
    };
    let marker: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => {
            return PendingRestoreOutcome::Failed {
                backup_path: None,
                error: format!("invalid restore marker: {error}"),
            };
        }
    };
    let backup_raw = marker
        .get("backup_path")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let validated = match validate_backup_path(profile_root, &backup_raw) {
        Ok(path) => path,
        Err(error) => {
            return PendingRestoreOutcome::Failed {
                backup_path: Some(backup_raw),
                error,
            };
        }
    };
    match restore_backup_file(profile_root, &validated) {
        Ok(()) => {
            let _ = fs::remove_file(&marker_path);
            PendingRestoreOutcome::Restored {
                backup_path: validated.to_string_lossy().into_owned(),
            }
        }
        Err(error) => PendingRestoreOutcome::Failed {
            backup_path: Some(validated.to_string_lossy().into_owned()),
            error,
        },
    }
}

/// Verifies a backup file opens and passes `integrity_check` (used by tests
/// and rollback helpers).
#[allow(dead_code)]
pub(crate) fn verify_backup_file(path: &Path) -> Result<(), String> {
    let conn = Connection::open(path).map_err(|error| format!("backup open failed: {error}"))?;
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("backup integrity check failed: {error}"))?;
    if check != "ok" {
        return Err(format!("backup integrity check returned {check:?}"));
    }
    let has_company_tasks: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='company_tasks'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| format!("backup schema check failed: {error}"))?;
    if has_company_tasks == 0 {
        return Err("backup không chứa bảng company_tasks".to_string());
    }
    Ok(())
}

/// Converts a migrated orchestration task back to the legacy projection for
/// tests (kept here so migration tests can compare before/after).
#[allow(dead_code)]
pub(crate) fn migrated_company_task(
    conn: &Connection,
    orch_task_id: &str,
) -> StoreResult<Option<CompanyTask>> {
    let Some(meta) = company_runs::get_meta(conn, orch_task_id)? else {
        return Ok(None);
    };
    let Some(orch) =
        crate::work::orchestration::fetch_orch_task(conn, &OrchTaskId::new(orch_task_id))?
    else {
        return Ok(None);
    };
    Ok(Some(company_task_from(&meta, &orch)))
}

#[allow(dead_code)]
pub(crate) fn goal_ids(conn: &Connection) -> StoreResult<Vec<GoalId>> {
    Ok(load_goals(conn)?.into_iter().map(|goal| goal.id).collect())
}

#[allow(dead_code)]
pub(crate) fn count_meta(conn: &Connection) -> StoreResult<u64> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM orch_company_task_meta", [], |row| {
        row.get(0)
    })?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

#[allow(dead_code)]
pub(crate) fn company_task_ids(tasks: &[CompanyTask]) -> Vec<CompanyTaskId> {
    tasks.iter().map(|task| task.id.clone()).collect()
}

#[allow(dead_code)]
pub(crate) fn safe_now() -> SafeU64 {
    SafeU64::new(u64::try_from(now_i64()).unwrap_or(0))
}

#[allow(dead_code)]
pub(crate) fn unused_store_error(_: StoreError) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_name_pattern_matches_only_expected_names() {
        for good in [
            "company-orch-1.sqlite",
            "company-orch-1797866555157.sqlite",
            "company-orch-1797866555157-2.sqlite",
        ] {
            assert!(is_company_orch_backup_name(good), "{good}");
        }
        for bad in [
            "company-orch-.sqlite",
            "company-orch-abc.sqlite",
            "company-orch-123.sqlite.bak",
            "company-orch-123-2-3.sqlite",
            "company-orch-123",
            "other-123.sqlite",
            "company-orch-123.sqlite ",
            "company-orch-123.json",
        ] {
            assert!(!is_company_orch_backup_name(bad), "{bad}");
        }
    }

    #[test]
    fn prune_keeps_newest_five_and_ignores_other_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for name in [
            "company-orch-1000.sqlite",
            "company-orch-1001.sqlite",
            "company-orch-1002.sqlite",
            "company-orch-1003.sqlite",
            "company-orch-1004.sqlite",
            "company-orch-1005.sqlite",
            "company-orch-1006-1.sqlite",
            "company-orch-note.sqlite",
            "company-orch-999.sqlite.bak",
            "other.sqlite",
        ] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        fs::create_dir(dir.join("company-orch-1007.sqlite")).unwrap();
        let protected = dir.join("company-orch-1000.sqlite");
        let deleted = prune_old_backups(dir, MAX_COMPANY_ORCH_BACKUPS, Some(&protected));
        assert_eq!(deleted.len(), 2, "{deleted:?}");
        for gone in ["company-orch-1001.sqlite", "company-orch-1002.sqlite"] {
            assert!(!dir.join(gone).exists(), "{gone}");
        }
        for kept in [
            "company-orch-1000.sqlite",
            "company-orch-1003.sqlite",
            "company-orch-1004.sqlite",
            "company-orch-1005.sqlite",
            "company-orch-1006-1.sqlite",
        ] {
            assert!(dir.join(kept).exists(), "{kept}");
        }
        for untouched in [
            "company-orch-note.sqlite",
            "company-orch-999.sqlite.bak",
            "other.sqlite",
        ] {
            assert!(dir.join(untouched).exists(), "{untouched}");
        }
        assert!(dir.join("company-orch-1007.sqlite").is_dir());
    }

    #[test]
    fn pending_restore_replaces_db_removes_wal_and_marker() {
        let temp = tempfile::tempdir().unwrap();
        let root = ProfileRoot::new(temp.path().to_path_buf());
        fs::create_dir_all(root.backups_dir()).unwrap();
        let backup = root.backups_dir().join("company-orch-100.sqlite");
        {
            let store = WorkStore::open(&backup).unwrap();
            store
                .insert_goal(&Goal {
                    id: GoalId::from("goal-backup"),
                    parent_id: None,
                    title: "Backup".to_string(),
                    statement: "Statement".to_string(),
                    done_criteria: Vec::new(),
                    owner: "owner".to_string(),
                    state: windagent_protocol::v3::GoalState::Active,
                    created_ms: SafeU64::new(1),
                    updated_ms: SafeU64::new(1),
                })
                .unwrap();
        }
        let target = root.schedules_path();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"junk").unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = target.clone().into_os_string();
            sidecar.push(suffix);
            fs::write(PathBuf::from(sidecar), b"stale").unwrap();
        }
        write_restore_marker(&root, &backup.to_string_lossy()).unwrap();
        let outcome = apply_pending_restore(&root);
        assert_eq!(
            outcome,
            PendingRestoreOutcome::Restored {
                backup_path: backup
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            }
        );
        assert!(!restore_marker_path(&root).exists());
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = target.clone().into_os_string();
            sidecar.push(suffix);
            assert!(!PathBuf::from(sidecar).exists(), "{suffix}");
        }
        let store = WorkStore::open(&target).unwrap();
        assert!(
            store
                .get_goal(&GoalId::from("goal-backup"))
                .unwrap()
                .is_some()
        );
        assert_eq!(apply_pending_restore(&root), PendingRestoreOutcome::None);
    }

    #[test]
    fn pending_restore_rejects_backup_outside_backups_dir_and_keeps_marker() {
        let temp = tempfile::tempdir().unwrap();
        let root = ProfileRoot::new(temp.path().join("profile"));
        fs::create_dir_all(root.backups_dir()).unwrap();
        let outside = temp.path().join("company-orch-1.sqlite");
        {
            let _store = WorkStore::open(&outside).unwrap();
        }
        write_restore_marker(&root, &outside.to_string_lossy()).unwrap();
        let outcome = apply_pending_restore(&root);
        assert!(
            matches!(outcome, PendingRestoreOutcome::Failed { .. }),
            "{outcome:?}"
        );
        assert!(restore_marker_path(&root).exists());
    }
}
