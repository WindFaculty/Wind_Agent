//! One-way migration of legacy company tasks into the orchestration core
//! (PH22 · TASK-ORCH-022).
//!
//! Before any write a consistent SQLite backup is produced with
//! `VACUUM INTO` under `<profile>/backups/` and verified. The migration runs
//! in one transaction and records an `applied` marker in
//! `company_orch_migration`; rollback is restoring that backup file and
//! turning `company.orchestration_core` off.

use std::collections::{BTreeMap, HashMap, HashSet};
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
use super::store::{self, CompanyRunRow, CompanyTaskMeta, MIGRATION_ID, MigrationRow};
use crate::orchestration::store::{
    insert_orch_run_row, insert_orch_task_row, new_orch_run_id, new_orch_task_id,
};
use crate::scheduler::store::{
    COMPANY_TASK_COLUMNS, GOAL_COLUMNS, PROJECT_COLUMNS, SchedulerStore, StoreError, StoreResult,
    goal_from_row, project_from_row, task_from_row,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    Applied {
        backup_path: String,
        counts: serde_json::Value,
    },
    AlreadyApplied,
}

fn now_i64() -> i64 {
    now_ms().max(0)
}

/// True when the one-way migration marker exists with status `applied`.
pub(crate) fn migration_applied_conn(conn: &Connection) -> StoreResult<bool> {
    Ok(store::get_migration(conn, MIGRATION_ID)?.is_some_and(|row| row.status == "applied"))
}

/// Refuses the legacy company path after a one-way migration until the
/// backup is restored.
pub(crate) fn old_path_blocked(store: &SchedulerStore) -> Result<bool, String> {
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

fn run_migration(
    conn: &Connection,
    profile_root: &ProfileRoot,
    fallback_workspace: Option<&WorkspaceId>,
) -> Result<MigrationOutcome, String> {
    if let Some(row) = store::get_migration(conn, MIGRATION_ID).map_err(|e| e.to_string())?
        && row.status == "applied"
    {
        return Ok(MigrationOutcome::AlreadyApplied);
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
        if let Some(row) = store::get_migration(&tx, MIGRATION_ID).map_err(|e| e.to_string())?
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
            store::insert_company_run(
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
                company_state: store::enum_wire(&task.state).map_err(|e| e.to_string())?,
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
            store::insert_meta(&tx, &meta).map_err(|e| e.to_string())?;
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
        let counts = json!({
            "goals": goals.len(),
            "runs": goal_run.len(),
            "tasks": tasks.len(),
            "deps": deps_count,
            "reviews": review_count,
            "projects": projects.len(),
        });
        store::insert_migration(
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
            Ok(MigrationOutcome::Applied {
                backup_path: backup_text,
                counts,
            })
        }
        Err(error) => {
            drop(tx);
            if error != "already applied" {
                let _ = store::insert_migration(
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
    store: &SchedulerStore,
    profile_root: &ProfileRoot,
    fallback_workspace: Option<&WorkspaceId>,
) -> Result<MigrationOutcome, String> {
    let outcome: Result<MigrationOutcome, String> = store
        .with_conn(|conn| Ok(run_migration(conn, profile_root, fallback_workspace)))
        .map_err(|error| error.to_string())?;
    outcome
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
    Ok(())
}

/// Converts a migrated orchestration task back to the legacy projection for
/// tests (kept here so migration tests can compare before/after).
#[allow(dead_code)]
pub(crate) fn migrated_company_task(
    conn: &Connection,
    orch_task_id: &str,
) -> StoreResult<Option<CompanyTask>> {
    let Some(meta) = store::get_meta(conn, orch_task_id)? else {
        return Ok(None);
    };
    let Some(orch) =
        crate::orchestration::store::fetch_orch_task(conn, &OrchTaskId::new(orch_task_id))?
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
