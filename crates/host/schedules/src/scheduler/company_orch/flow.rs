//! Company work on orchestration: starting a goal, handing ready tasks to
//! workers, and what follows when a worker is done.
//!
//! The rules (who may take a task, what a plan or a verdict leads to) belong
//! to `windagent-company`; here they meet worktrees, sessions and dispatches.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use rusqlite::{Connection, Transaction, params};
use serde_json::json;
use windagent_agent_api::company_review::{
    CompanyReviewService, ReviewOutcome as SubmissionOutcome, SubmittedReview,
};
use windagent_clock::now_ms;
use windagent_company::review::ReviewDecision;
use windagent_company::store::tasks::{self, CompanyRunRow, CompanyTaskMeta};
use windagent_company::submission::{self, Submitter};
use windagent_company::{files, goal, heartbeat, plan, review};
use windagent_company_api::{
    CompanySettings, CompanyStartParams, CompanyTask, EmployeeProfile, Goal, TaskCheckout,
    TaskKind, TaskReview, TaskState,
};
use windagent_gateway_api::Budget;
use windagent_orchestration::store::{
    claim_company_review_approval, fetch_company_review_approval_by_action_key, fetch_orch_task,
    finalize_company_review_claim, insert_company_review_approval_row, insert_orch_task_row,
    new_orch_run_id, new_orch_task_id, release_company_review_claim,
};
use windagent_orchestration_api::{OrchDispatch, OrchOutcome, OrchRun, OrchTask, OrchTaskState};
use windagent_run::RunRow;
use windagent_run_api::ApprovalEntry;
use windagent_schedule_api::Schedule;
use windagent_scm_api::WorktreeState;
use windagent_session_api::SessionMode;
use windagent_setting_api::HostSettings;
use windagent_types::{
    CompanyTaskId, EmployeeId, ErrorCode, Failure, GoalId, ModelRef, OrchDispatchId, OrchRunId,
    OrchTaskId, ProjectId, RunState, SafeU64, ScheduleId, SessionId, WorkspaceId,
};

use super::artifacts::{merge_company_worktree, write_review_diff};
use super::profile::worker_profile;
use crate::scheduler::Schedules;
use windagent_host_base::work::{StoreError, StoreResult, WorkStore};
use windagent_host_machines::vm::Machines;
use windagent_host_orchestration::orchestration::commands;
use windagent_host_orchestration::orchestration::commands::WorkerSpec;
use windagent_host_orchestration::orchestration::events::flush_orch_updates;
use windagent_host_orchestration::orchestration::tokens::WorkerToken;
use windagent_host_orchestration::orchestration::workers;
use windagent_host_orchestration::runs::approvals::emit_approvals_changed;
use windagent_host_orchestration::runs::worktrees::discard_worktree_by_id;
use windagent_host_sessions::sessions::{SessionActor, Sessions};

fn now_i64() -> i64 {
    now_ms().max(0)
}

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn store_msg(error: StoreError) -> String {
    error.to_string()
}

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorCode::Internal, error.to_string())
}

/// Runs `work` in one transaction; an error leaves nothing behind.
fn in_tx<T>(
    store: &WorkStore,
    work: impl FnOnce(&Transaction<'_>) -> Result<T, String>,
) -> Result<T, String> {
    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = work(&tx);
            if outcome.is_ok() {
                tx.commit()?;
            }
            Ok(outcome)
        })
        .map_err(store_msg)?
}

/// Stores the new state of a company task. The caller has nothing better to do
/// when that fails than to say so.
fn mark(state: &Sessions, task: &mut CompanyTaskMeta, next: TaskState, now: i64) {
    let stored = state
        .work
        .with_conn(|conn| tasks::set_state(conn, task, next, now));
    note_failure(state, task, stored);
}

/// Ends a task that cannot go on, for the company and for orchestration.
fn fail(state: &Sessions, task: &mut CompanyTaskMeta, reason: &str, now: i64) {
    let stored = state.work.with_conn(|conn| {
        set_orch_task_state(
            conn,
            &task.orch_id(),
            OrchTaskState::Failed,
            Some(reason),
            now,
        )?;
        tasks::set_state(conn, task, TaskState::Failed, now)
    });
    note_failure(state, task, stored);
}

fn note_failure(state: &Sessions, task: &CompanyTaskMeta, stored: StoreResult<()>) {
    if let Err(error) = stored {
        state.log.log(
            "company_task_update_failed",
            json!({ "company_task_id": task.company_task_id, "error": error.to_string() }),
        );
    }
}

/// Keeps the worktree of a failed task for the owner to look at.
fn leave_worktree(store: &WorkStore, worktree_id: Option<&str>, now: i64) {
    if let Some(worktree_id) = worktree_id {
        let _ = store.runs().update_worktree_state(
            worktree_id,
            WorktreeState::Leftover,
            None,
            Some(now),
        );
    }
}

/// Removes the worktree of a task and forgets it.
async fn drop_worktree(state: &Machines, task: &mut CompanyTaskMeta) {
    if let Some(worktree_id) = task.worktree_id.take() {
        let _ = discard_worktree_by_id(state, &worktree_id).await;
        let stored = state.work.with_conn(|conn| tasks::update_meta(conn, task));
        note_failure(state, task, stored);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatOutcome {
    Dispatched,
    NoWork,
    MakerCheckerViolation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompanyApprovalError {
    NotFound,
    AlreadyDecided(String),
    Conflict(RunState),
    MergeFailed(String),
    Internal(String),
}

// ---------------------------------------------------------------------------
// Coordinator sessions (host-owned, never woken by mail)
// ---------------------------------------------------------------------------

/// Ensures every company Run has an open host-owned coordinator session (used
/// as the workers' parent/rules owner; no LLM turn is ever run on it).
pub async fn ensure_company_coordinators(state: &Arc<Schedules>) -> Result<(), String> {
    let _guard = state.company_lock.lock().await;
    let rows = state
        .work
        .with_conn(tasks::list_company_runs)
        .map_err(store_msg)?;
    for row in rows {
        let run_id = OrchRunId::new(row.run_id.clone());
        let Some(orch_run) = state.work.get_orch_run(&run_id).map_err(store_msg)? else {
            continue;
        };
        if state.session(&orch_run.coordinator_session_id).is_some() {
            continue;
        }
        let workspace_id = WorkspaceId::new(row.workspace_id.clone());
        let workspace_actor = state
            .ensure_workspace(&workspace_id)
            .await
            .map_err(|code| format!("{}: cannot open company workspace", code.as_str()))?;
        let workspace_root = workspace_actor.workspace.display_root().to_path_buf();
        let actor = SessionActor::create(
            Arc::clone(state),
            workspace_actor,
            ModelRef::auto(),
            Some(format!("Company run {}", row.run_id)),
            Some(SessionMode::Normal),
        )
        .await
        .map_err(|code| {
            format!(
                "{}: cannot create company coordinator session",
                code.as_str()
            )
        })?;
        // Company workers never commit/push or touch git hooks themselves
        // (changes go through the review gate/ChangeSet): the coordinator
        // carries the HookFix rule set and every worker inherits its rules.
        windagent_host_base::ports::scm::apply_git_guard(
            &actor.session,
            &workspace_root,
            windagent_host_base::ports::scm::git_timeout_s(state),
            windagent_policy::GitGuard::CompanyWorker,
        )
        .await;
        let session_id = actor.session.id().clone();
        state.register_session(Arc::clone(&actor));
        state
            .work
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE orch_runs SET coordinator_session_id=?2 WHERE id=?1",
                    params![row.run_id.as_str(), session_id.as_str()],
                )?;
                Ok(())
            })
            .map_err(store_msg)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Company start
// ---------------------------------------------------------------------------

/// Creates the goal with its plan task and one schedule for each employee; an
/// empty company gets the demo people first.
pub async fn company_start(
    state: &Arc<Schedules>,
    workspace_id: &WorkspaceId,
    params: &CompanyStartParams,
    budgets: &[Budget],
    company: Option<&CompanySettings>,
) -> Result<GoalId, Failure> {
    goal::validate_start(&params.goal_title, &params.goal_statement, budgets, company)
        .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
    let scheduler = &state.scheduler;
    let store = scheduler.store();
    let now = now_i64();
    let stamp = now_safe();
    let employees = scheduler.company.staffed()?;
    let (goal_id, project_id) = scheduler
        .company
        .add_goal(&params.goal_title, &params.goal_statement)?;
    let goal = store
        .company()
        .get_goal(&goal_id)
        .map_err(internal)?
        .ok_or_else(|| internal("the new goal is gone"))?;
    start_run(store, &goal, &project_id, workspace_id, now).map_err(internal)?;

    let existing: BTreeMap<EmployeeId, ScheduleId> = store
        .schedules()
        .list(None)
        .map_err(internal)?
        .into_iter()
        .filter_map(|schedule| Some((schedule.employee_id?, schedule.id)))
        .collect();
    for employee in &employees {
        scheduler
            .schedules
            .upsert(Schedule {
                id: existing.get(&employee.id).cloned(),
                ..heartbeat::schedule(employee, workspace_id, stamp)
            })
            .map_err(internal)?;
    }
    if let Err(error) = ensure_company_coordinators(state).await {
        state.log.log(
            "company_coordinator_failed",
            json!({ "goal_id": goal_id.as_str(), "error": error }),
        );
    }
    Ok(goal_id)
}

/// A goal is one orchestration run that starts with the CEO's plan.
fn start_run(
    store: &WorkStore,
    goal: &Goal,
    project: &ProjectId,
    workspace: &WorkspaceId,
    now: i64,
) -> Result<(), String> {
    let run = OrchRun {
        id: new_orch_run_id(),
        objective: format!("{}\n{}", goal.title, goal.statement),
        coordinator_session_id: SessionId::new(format!("company-pending-{}", goal.id)),
        created_ms: goal.created_ms,
        updated_ms: goal.created_ms,
    };
    store.insert_orch_run(&run).map_err(store_msg)?;
    let task = CompanyTaskMeta::for_goal(&new_orch_task_id(), &run.id, goal, project, now);
    in_tx(store, |tx| {
        tasks::insert_company_run(
            tx,
            &CompanyRunRow {
                goal_id: goal.id.to_string(),
                run_id: run.id.to_string(),
                workspace_id: workspace.to_string(),
                project_id: Some(project.to_string()),
                created_ms: now,
            },
        )
        .map_err(store_msg)?;
        insert_task(tx, &task, None, Vec::new(), OrchTaskState::Ready)
    })
}

fn insert_task(
    conn: &Connection,
    task: &CompanyTaskMeta,
    parent: Option<OrchTaskId>,
    deps: Vec<OrchTaskId>,
    state: OrchTaskState,
) -> Result<(), String> {
    insert_orch_task_row(conn, &task.orch_task(parent, deps, state)).map_err(store_msg)?;
    tasks::insert_meta(conn, task).map_err(store_msg)
}

// ---------------------------------------------------------------------------
// Heartbeat dispatch
// ---------------------------------------------------------------------------

fn set_orch_task_state(
    conn: &Connection,
    task_id: &OrchTaskId,
    state: OrchTaskState,
    result: Option<&str>,
    now: i64,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_tasks SET state=?2, result=COALESCE(?3, result), updated_ms=?4 WHERE id=?1",
        params![
            task_id.as_str(),
            windagent_db::enum_text(&state)?,
            result,
            now
        ],
    )?;
    Ok(())
}

/// Dispatches that have not ended yet, of this employee and of the department.
fn count_active_dispatches(
    conn: &Connection,
    employee: &EmployeeProfile,
) -> StoreResult<(u64, u64)> {
    let count = |column: &str, id: &str| -> StoreResult<u64> {
        let count: i64 = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM orch_dispatches d \
                 JOIN orch_company_task_meta m ON m.orch_task_id = d.task_id \
                 WHERE m.is_current=1 AND m.{column}=?1 \
                   AND d.state IN ('pending', 'dispatched')"
            ),
            [id],
            |row| row.get(0),
        )?;
        Ok(windagent_db::to_u64(count))
    };
    Ok((
        count("assignee", employee.id.as_str())?,
        count("department_id", employee.department_id.as_str())?,
    ))
}

enum Picked {
    Nothing,
    OwnWorkToReview,
    Dispatched {
        dispatch: Box<OrchDispatch>,
        token: WorkerToken,
    },
}

/// Starts a dispatch for the oldest ready task the employee may take.
fn pick(
    tx: &Transaction<'_>,
    run: &RunRow,
    employee: &EmployeeProfile,
    kinds: Option<&[TaskKind]>,
    claim_token: &str,
    settings: &HostSettings,
) -> Result<Picked, String> {
    let now = now_i64();
    let mut next = None;
    for task in tasks::ready_for(tx, employee, kinds).map_err(store_msg)? {
        let orch = fetch_orch_task(tx, &task.orch_id()).map_err(store_msg)?;
        if orch.is_some_and(|orch| orch.state == OrchTaskState::Ready) {
            next = Some(task);
            break;
        }
    }
    let Some(mut task) = next else {
        return Ok(Picked::Nothing);
    };
    let mut work = tasks::reviewed_work(tx, &task).map_err(store_msg)?;
    if let Some(work) = work.as_mut().filter(|work| work.made_by(&employee.id)) {
        for task in [&mut task, work] {
            set_orch_task_state(
                tx,
                &task.orch_id(),
                OrchTaskState::Failed,
                Some("maker_checker_violation"),
                now,
            )
            .and_then(|()| tasks::set_state(tx, task, TaskState::Failed, now))
            .map_err(store_msg)?;
        }
        return Ok(Picked::OwnWorkToReview);
    }
    let worktree_id = match task.kind {
        TaskKind::Synthesis => None,
        TaskKind::Work => task.worktree_id.clone(),
        TaskKind::Review => Some(
            work.and_then(|work| work.worktree_id)
                .ok_or("company_worktree_missing: review task has no worktree")?,
        ),
    };
    let profile = worker_profile(employee, settings, task.kind, run.model_ref.as_ref());
    let department_cap = settings
        .company
        .as_ref()
        .and_then(|company| company.max_parallel_department_runs)
        .map(SafeU64::get)
        .filter(|cap| *cap > 0);
    let (own, department) = count_active_dispatches(tx, employee).map_err(store_msg)?;
    if own >= profile.max_parallel_runs || department_cap.is_some_and(|cap| department >= cap) {
        return Ok(Picked::Nothing);
    }
    let spec = WorkerSpec {
        agent: profile.agent,
        model_ref: profile.model_ref,
        effort: None,
        kind: None,
        isolation: profile.isolation,
        worktree_id,
        vm_name: None,
    };
    let (dispatch, token) =
        commands::start_dispatch_tx(tx, &task.orch_id(), spec, 1, None, now_safe())
            .map_err(|error| error.to_string())?;
    task.checkout = Some(TaskCheckout {
        run_id: run.id.clone(),
        employee_id: employee.id.clone(),
        claim_token: claim_token.to_string(),
        lease_expires_at_ms: SafeU64::new(u64::try_from(now + 30 * 60 * 1000).unwrap_or(0)),
    });
    tasks::set_state(tx, &mut task, TaskState::Claimed, now).map_err(store_msg)?;
    Ok(Picked::Dispatched {
        dispatch: Box::new(dispatch),
        token,
    })
}

/// The run of an employee's schedule: hands one ready task to a worker
/// instead of asking a model.
pub async fn dispatch_from_heartbeat(
    state: &Arc<Schedules>,
    run: &RunRow,
    employee: &EmployeeProfile,
    task_kinds: Option<&[TaskKind]>,
    claim_token: &str,
) -> Result<HeartbeatOutcome, String> {
    if !employee.enabled {
        return Ok(HeartbeatOutcome::NoWork);
    }
    ensure_company_coordinators(state).await?;
    // Nothing new may start once the company is switched off.
    let _dispatch_lock = state.company_lock.lock().await;
    if !state.company_enabled() {
        return Ok(HeartbeatOutcome::NoWork);
    }
    let settings = state.settings_snapshot();
    let picked = in_tx(&state.work, |tx| {
        pick(tx, run, employee, task_kinds, claim_token, &settings)
    })?;
    let outcome = match picked {
        Picked::Nothing => return Ok(HeartbeatOutcome::NoWork),
        Picked::OwnWorkToReview => {
            state.log.log(
                "company_maker_checker_violation",
                json!({ "employee_id": employee.id.as_str() }),
            );
            HeartbeatOutcome::MakerCheckerViolation
        }
        Picked::Dispatched { dispatch, token } => {
            state.orchestration_tokens.store(dispatch.id.clone(), token);
            workers::enqueue(state, dispatch.id.clone(), None);
            HeartbeatOutcome::Dispatched
        }
    };
    flush_orch_updates(state).await;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Review submission service
// ---------------------------------------------------------------------------

pub struct ReviewService {
    pub state: Weak<Schedules>,
    pub company_task_id: CompanyTaskId,
    pub reviewer: EmployeeId,
    pub claim_token: String,
    pub reviewer_model: Option<ModelRef>,
    pub session_id: Option<SessionId>,
}

impl CompanyReviewService for ReviewService {
    fn submit_review(&self, submitted: SubmittedReview) -> Result<SubmissionOutcome, String> {
        let Some(state) = self.state.upgrade() else {
            return Err("runtime host đã đóng".to_string());
        };
        let settings = state.settings_snapshot();
        let company = settings.company.clone().unwrap_or_default();
        let now = now_safe();
        let reviewer_model = self
            .session_id
            .as_ref()
            .and_then(|session_id| state.session(session_id))
            .and_then(|actor| actor.session.last_model_call_model())
            .filter(|model| !model.is_auto())
            .or_else(|| self.reviewer_model.clone().filter(|model| !model.is_auto()));
        let submitter = Submitter {
            review_task: self.company_task_id.clone(),
            reviewer: self.reviewer.clone(),
            claim_token: self.claim_token.clone(),
            model: reviewer_model,
        };
        state
            .work
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let outcome = submission::record(&tx, &company, &submitter, submitted, now)?;
                tx.commit()?;
                Ok(outcome)
            })
            .map_err(store_msg)
    }
}

// ---------------------------------------------------------------------------
// Post-dispatch hooks
// ---------------------------------------------------------------------------

/// Runs the company post-processing for a finished dispatch (called after the
/// orchestration dispatch/task transition has been committed).
pub async fn after_dispatch(
    state: &Arc<Schedules>,
    dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    executor: Option<&Arc<workers::WorkerExecutor>>,
    final_text: Option<&str>,
) {
    let store = &state.work;
    let Some(mut meta) = store
        .with_conn(|conn| tasks::get_meta(conn, dispatch.task_id.as_str()))
        .ok()
        .flatten()
    else {
        return;
    };
    let now = now_i64();
    // Refresh worktree id and resolved model from the durable dispatch/session.
    let fresh_dispatch = store
        .get_orch_dispatch(&dispatch.id)
        .ok()
        .flatten()
        .unwrap_or_else(|| dispatch.clone());
    if let Some(worktree_id) = fresh_dispatch.worker.worktree_id.clone() {
        meta.worktree_id = Some(worktree_id);
    }
    if let Some(session_id) = fresh_dispatch.worker.session_id.as_ref()
        && let Some(actor) = state.session(session_id)
        && let Some(model) = actor
            .session
            .last_model_call_model()
            .filter(|m| !m.is_auto())
    {
        meta.resolved_model = Some(model);
    } else if meta.resolved_model.is_none() {
        meta.resolved_model = fresh_dispatch
            .worker
            .model_ref
            .clone()
            .filter(|model| !model.is_auto());
    }
    if let Err(error) = store.with_conn(|conn| tasks::update_meta(conn, &meta)) {
        state.log.log(
            "company_meta_update_failed",
            json!({ "error": error.to_string() }),
        );
    }
    match meta.kind {
        TaskKind::Synthesis => {
            handle_synthesis_done(state, meta, outcome, now).await;
        }
        TaskKind::Work => {
            handle_work_done(state, meta, &fresh_dispatch, outcome, executor, now).await;
        }
        TaskKind::Review => {
            handle_review_done(state, meta, &fresh_dispatch, outcome, final_text, now).await;
        }
    }
    flush_orch_updates(state).await;
}

async fn handle_synthesis_done(
    state: &windagent_host_orchestration::orchestration::Orchestrator,
    mut meta: CompanyTaskMeta,
    outcome: OrchOutcome,
    now: i64,
) {
    if outcome != OrchOutcome::Succeeded {
        fail(state, &mut meta, "ceo worker failed", now);
        return;
    }
    let company = state.work.company();
    let plan_text = worktree_path(&state.work, &meta)
        .as_deref()
        .map(files::read_ceo_plan)
        .unwrap_or_default();
    let departments = company.list_departments().unwrap_or_default();
    let doc = match plan::validate_plan(&plan_text, &meta.goal_id, &departments) {
        Ok(doc) => doc,
        Err(error) => {
            fail(state, &mut meta, &error, now);
            state.log.log(
                "company_ceo_plan_invalid",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
            return;
        }
    };
    let employees = company.list_employees().unwrap_or_default();
    let current = state
        .work
        .with_conn(|conn| tasks::list_current_meta(conn, None, None))
        .unwrap_or_default();
    let assignments = match plan::route_tasks(&employees, &current, &doc.tasks) {
        Ok(assignments) => assignments,
        Err(error) => {
            let error = error.to_string();
            fail(state, &mut meta, &error, now);
            state.log.log(
                "company_ceo_route_failed",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
            return;
        }
    };
    let applied = in_tx(&state.work, |tx| {
        apply_plan(tx, &mut meta, &doc.tasks, &assignments, now)
    });
    match applied {
        Ok(()) => {
            drop_worktree(state, &mut meta).await;
            state.log.log(
                "company_ceo_plan_applied",
                json!({ "company_task_id": meta.company_task_id, "tasks": doc.tasks.len() }),
            );
        }
        Err(error) => {
            fail(state, &mut meta, &error, now);
            leave_worktree(&state.work, meta.worktree_id.as_deref(), now);
            state.log.log(
                "company_ceo_plan_apply_failed",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
        }
    }
}

fn worktree_path(store: &WorkStore, task: &CompanyTaskMeta) -> Option<PathBuf> {
    let row = store
        .runs()
        .get_worktree(task.worktree_id.as_deref()?)
        .ok()??;
    Some(PathBuf::from(row.path))
}

/// Stores the planned tasks and closes the task that planned them.
fn apply_plan(
    tx: &Connection,
    ceo: &mut CompanyTaskMeta,
    planned: &[plan::PlanTask],
    assignments: &[plan::Assignment],
    now: i64,
) -> Result<(), String> {
    let mut by_key: BTreeMap<&str, CompanyTaskMeta> = BTreeMap::new();
    for (plan_task, assignment) in planned.iter().zip(assignments) {
        let needs: Vec<&CompanyTaskMeta> = plan_task
            .depends_on
            .iter()
            .filter_map(|key| by_key.get(key.as_str()))
            .collect();
        let deps: Vec<OrchTaskId> = needs.iter().map(|task| task.orch_id()).collect();
        let state = if deps.is_empty() {
            OrchTaskState::Ready
        } else {
            OrchTaskState::Pending
        };
        let task = ceo.planned(
            &new_orch_task_id(),
            plan_task,
            &assignment.employee_id,
            needs
                .iter()
                .map(|task| task.company_task_id.clone())
                .collect(),
            now,
        );
        insert_task(tx, &task, Some(ceo.orch_id()), deps, state)?;
        by_key.insert(plan_task.key.as_str(), task);
    }
    tasks::set_state(tx, ceo, TaskState::Done, now).map_err(store_msg)?;
    set_orch_task_state(
        tx,
        &ceo.orch_id(),
        OrchTaskState::Completed,
        Some(&format!("CEO plan created {} task(s).", planned.len())),
        now,
    )
    .map_err(store_msg)
}

async fn handle_work_done(
    state: &windagent_host_orchestration::orchestration::Orchestrator,
    mut meta: CompanyTaskMeta,
    dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    executor: Option<&Arc<workers::WorkerExecutor>>,
    now: i64,
) {
    let store = &state.work;
    match orch_state(store, &meta) {
        OrchTaskState::Completed if outcome == OrchOutcome::Succeeded => {}
        OrchTaskState::Ready => {
            // Stopped before finishing: a fresh attempt starts clean.
            mark(state, &mut meta, TaskState::Ready, now);
            drop_worktree(state, &mut meta).await;
            return;
        }
        _ => {
            mark(state, &mut meta, TaskState::Failed, now);
            leave_worktree(store, meta.worktree_id.as_deref(), now);
            return;
        }
    }
    // The worktree stays for the reviewer, with a diff to read.
    let worktree_id = meta
        .worktree_id
        .clone()
        .or_else(|| dispatch.worker.worktree_id.clone());
    let Some(worktree_id) = worktree_id else {
        fail(state, &mut meta, "company_requires_worktree", now);
        return;
    };
    meta.worktree_id = Some(worktree_id);
    let diff = match executor {
        Some(executor) => match executor.worktree.lock().await.as_ref() {
            Some(slot) => write_review_diff(&slot.worktree, &meta.id()).await,
            None => Err("company_worktree_missing".to_string()),
        },
        None => Err("company_worktree_missing".to_string()),
    };
    if let Err(error) = diff {
        fail(state, &mut meta, &error, now);
        leave_worktree(store, meta.worktree_id.as_deref(), now);
        state.log.log(
            "company_diff_failed",
            json!({ "company_task_id": meta.company_task_id, "error": error }),
        );
        return;
    }
    let employees = store.company().list_employees().unwrap_or_default();
    let Some(reviewer) = review::choose_reviewer(&employees, meta.assignee.as_deref()) else {
        fail(state, &mut meta, "company_review_failed", now);
        return;
    };
    let review_task = meta.review_by(&new_orch_task_id(), reviewer, now);
    let created = in_tx(store, |tx| {
        tasks::set_state(tx, &mut meta, TaskState::Review, now).map_err(store_msg)?;
        let work = meta.orch_id();
        insert_task(
            tx,
            &review_task,
            Some(work.clone()),
            vec![work],
            OrchTaskState::Ready,
        )
    });
    if let Err(error) = created {
        state.log.log(
            "company_review_create_failed",
            json!({ "company_task_id": meta.company_task_id, "error": error }),
        );
        mark(state, &mut meta, TaskState::Failed, now);
    }
}

/// Where orchestration sees the task; a task without a row has failed.
fn orch_state(store: &WorkStore, task: &CompanyTaskMeta) -> OrchTaskState {
    store
        .get_orch_task(&task.orch_id())
        .ok()
        .flatten()
        .map_or(OrchTaskState::Failed, |task| task.state)
}

/// Replaces reviewed work with its next attempt.
fn create_revision(
    store: &WorkStore,
    work: &CompanyTaskMeta,
    review: &TaskReview,
    brief: String,
    now: i64,
) -> Result<(), String> {
    let next = work.revision(&new_orch_task_id(), brief, now);
    in_tx(store, |tx| {
        let mut deps = Vec::new();
        let mut state = OrchTaskState::Ready;
        for dependency in &work.company_deps {
            let current =
                tasks::get_current_meta_by_company_id(tx, dependency).map_err(store_msg)?;
            let Some(current) = current else { continue };
            let orch = fetch_orch_task(tx, &current.orch_id()).map_err(store_msg)?;
            if orch.is_some_and(|orch| orch.state != OrchTaskState::Completed) {
                state = OrchTaskState::Pending;
            }
            deps.push(current.orch_id());
        }
        tasks::retire(tx, &work.company_task_id).map_err(store_msg)?;
        let task = OrchTask {
            note: Some(format!("revision after review: {:?}", review.verdict)),
            ..next.orch_task(None, deps, state)
        };
        insert_orch_task_row(tx, &task).map_err(store_msg)?;
        tasks::insert_meta(tx, &next).map_err(store_msg)
    })
}

fn revise(
    state: &Sessions,
    review_task: &CompanyTaskMeta,
    work: &CompanyTaskMeta,
    review: &TaskReview,
    brief: String,
    now: i64,
) {
    if let Err(error) = create_revision(&state.work, work, review, brief, now) {
        state.log.log(
            "company_review_requeue_failed",
            json!({ "company_task_id": review_task.company_task_id, "error": error }),
        );
    }
}

/// The verdict of a reviewer who never handed one in: read from what they
/// wrote, unless the tool was called and refused.
fn read_verdict(
    state: &Sessions,
    task: &CompanyTaskMeta,
    work: &CompanyTaskMeta,
    dispatch: &OrchDispatch,
    final_text: Option<&str>,
    now: SafeU64,
) -> TaskReview {
    let session = dispatch
        .worker
        .session_id
        .as_ref()
        .and_then(|session_id| state.session(session_id));
    let tool_called = session
        .as_ref()
        .is_some_and(|actor| actor.session.submit_review_called());
    let model = session
        .and_then(|actor| actor.session.last_model_call_model())
        .filter(|model| !model.is_auto())
        .or_else(|| dispatch.worker.model_ref.clone())
        .filter(|model| !model.is_auto());
    let text = match final_text.filter(|text| !text.trim().is_empty()) {
        Some(text) => text.to_string(),
        None => worktree_path(&state.work, work)
            .map(|path| {
                let since = i64::try_from(dispatch.created_ms.get()).unwrap_or(0);
                files::read_review_output(&path, &task.id(), since)
            })
            .unwrap_or_default(),
    };
    let reviewer = EmployeeId::new(task.assignee.as_deref().unwrap_or("reviewer"));
    review::resolve_review_for_run(None, tool_called, &reviewer, model, &text, now.get())
}

async fn handle_review_done(
    state: &Arc<Schedules>,
    mut meta: CompanyTaskMeta,
    dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    final_text: Option<&str>,
    now: i64,
) {
    let store = &state.work;
    if orch_state(store, &meta) == OrchTaskState::Ready {
        mark(state, &mut meta, TaskState::Ready, now);
        return;
    }
    let work = store
        .with_conn(|conn| tasks::reviewed_work(conn, &meta))
        .ok()
        .flatten();
    let Some(mut work) = work else {
        mark(state, &mut meta, TaskState::Failed, now);
        return;
    };
    let stamp = SafeU64::new(u64::try_from(now).unwrap_or(0));
    if meta.review.is_none() && outcome == OrchOutcome::Succeeded {
        let review = read_verdict(state, &meta, &work, dispatch, final_text, stamp);
        meta.review = Some(review);
        meta.updated_ms = now;
        let stored = store.with_conn(|conn| tasks::update_meta(conn, &meta));
        note_failure(state, &meta, stored);
    }
    let Some(review) = meta.review.clone() else {
        mark(state, &mut meta, TaskState::Failed, now);
        let missing = review::missing_review(stamp);
        revise(state, &meta, &work, &missing, work.brief.clone(), now);
        return;
    };
    let settings = state
        .settings_snapshot()
        .company
        .clone()
        .unwrap_or_default();
    // The submission was checked already; a verdict read from a file was not.
    if settings.require_independent_reviewer && work.made_by(&review.reviewer) {
        mark(state, &mut meta, TaskState::Failed, now);
        mark(state, &mut work, TaskState::Failed, now);
        return;
    }
    let decision = review::review_decision(
        review.verdict,
        work.attempt,
        settings.review_rounds_before_escalation.get(),
    );
    match decision {
        ReviewDecision::Merge => merge_reviewed(state, meta, work, now).await,
        ReviewDecision::Requeue => {
            mark(state, &mut meta, TaskState::Done, now);
            let brief = review::revised_brief(&work.brief, &review);
            revise(state, &meta, &work, &review, brief, now);
        }
        ReviewDecision::Escalate => escalate(state, meta, work, &review, now).await,
    }
}

async fn merge_reviewed(
    state: &Arc<Schedules>,
    mut meta: CompanyTaskMeta,
    mut work: CompanyTaskMeta,
    now: i64,
) {
    let merged = match work.worktree_id.as_deref() {
        Some(worktree_id) => merge_company_worktree(state, worktree_id, &work.id()).await,
        None => Err("company_requires_worktree".to_string()),
    };
    mark(state, &mut meta, TaskState::Done, now);
    match merged {
        Ok(changeset_id) => {
            work.changeset_id = changeset_id.map(|id| id.to_string());
            mark(state, &mut work, TaskState::Done, now);
            if let Some(worktree_id) = work.worktree_id.as_deref() {
                let _ = discard_worktree_by_id(state, worktree_id).await;
            }
        }
        Err(error) => {
            mark(state, &mut work, TaskState::Failed, now);
            leave_worktree(&state.work, work.worktree_id.as_deref(), now);
            state.log.log(
                "company_review_merge_failed",
                json!({ "company_task_id": work.company_task_id, "error": error }),
            );
        }
    }
}

/// Leaves the decision to the owner.
async fn escalate(
    state: &Arc<Schedules>,
    mut meta: CompanyTaskMeta,
    mut work: CompanyTaskMeta,
    review: &TaskReview,
    now: i64,
) {
    let entry = review::escalation_approval_entry(&meta.view(), &work.view(), review);
    let stored = in_tx(&state.work, |tx| {
        let run = tasks::get_company_run_by_run(tx, &meta.run_id).map_err(store_msg)?;
        let workspace_id = run.as_ref().map(|run| run.workspace_id.as_str());
        tasks::set_state(tx, &mut meta, TaskState::Done, now)
            .and_then(|()| tasks::set_state(tx, &mut work, TaskState::Review, now))
            .and_then(|()| insert_company_review_approval_row(tx, &entry, workspace_id))
            .map_err(store_msg)
    });
    match stored {
        Ok(_) => emit_approvals_changed(state).await,
        Err(error) => state.log.log(
            "company_review_escalation_failed",
            json!({ "company_task_id": meta.company_task_id, "error": error }),
        ),
    }
}

/// Reconciles a company metadata row after a dispatch ended without running
/// the async post-dispatch hook (launch failure, pending stop).
pub fn sync_meta_after_settlement(
    state: &windagent_host_sessions::sessions::Sessions,
    dispatch_id: &OrchDispatchId,
) {
    let store = &state.work;
    let Ok(Some(dispatch)) = store.get_orch_dispatch(dispatch_id) else {
        return;
    };
    let Ok(Some(mut meta)) =
        store.with_conn(|conn| tasks::get_meta(conn, dispatch.task_id.as_str()))
    else {
        return;
    };
    if !matches!(meta.state(), TaskState::Claimed | TaskState::InProgress) {
        return;
    }
    let Ok(Some(task)) = store.get_orch_task(&dispatch.task_id) else {
        return;
    };
    let next = match task.state {
        OrchTaskState::Ready => TaskState::Ready,
        OrchTaskState::Failed => TaskState::Failed,
        _ => return,
    };
    let now = now_i64();
    if let Some(worktree_id) = dispatch.worker.worktree_id.clone() {
        meta.worktree_id = Some(worktree_id);
    }
    mark(state, &mut meta, next, now);
}

// ---------------------------------------------------------------------------
// RPC projections / pause / approval decisions
// ---------------------------------------------------------------------------

pub fn list_company_tasks(
    store: &WorkStore,
    goal_id: Option<&GoalId>,
    state: Option<TaskState>,
) -> StoreResult<Vec<CompanyTask>> {
    let state = state
        .map(|state| windagent_db::enum_text(&state))
        .transpose()?;
    let mut found = store.with_conn(|conn| {
        tasks::list_current_meta(conn, goal_id.map(GoalId::as_str), state.as_deref())
    })?;
    found.sort_by(|a, b| {
        (a.created_ms, &a.company_task_id).cmp(&(b.created_ms, &b.company_task_id))
    });
    Ok(found.iter().map(CompanyTaskMeta::view).collect())
}

/// Pauses company schedules/runs and stops active company dispatches.
pub async fn pause_company(state: &Arc<Schedules>) -> Result<u64, String> {
    let cancelled_runs = state
        .scheduler
        .company
        .pause()
        .map_err(|error| error.to_string())?;
    let store = &state.work;
    let settings = state.settings_snapshot();
    let threshold = settings.effective_circuit_breaker_failures();
    let now = now_safe();
    let active: Vec<OrchDispatchId> = store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT d.id FROM orch_dispatches d \
                 JOIN orch_company_task_meta m ON m.orch_task_id = d.task_id \
                 WHERE m.is_current=1 AND d.state IN ('pending', 'dispatched') \
                 ORDER BY d.created_ms, d.id",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(store_msg)?
        .into_iter()
        .map(OrchDispatchId::new)
        .collect();
    let mut stopped = 0u64;
    for dispatch_id in active {
        let initial: Result<OrchDispatch, String> = store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let result = commands::stop_dispatch_tx(
                    &tx,
                    &dispatch_id,
                    threshold,
                    now,
                    windagent_orchestration::store::StopCause::Other,
                )
                .map_err(|error| error.to_string());
                match result {
                    Ok(dispatch) => {
                        tx.commit()?;
                        Ok(Ok(dispatch))
                    }
                    Err(error) => Ok(Err(error)),
                }
            })
            .map_err(store_msg)?;
        let initial = match initial {
            Ok(dispatch) => dispatch,
            Err(error) => {
                state.log.log(
                    "company_pause_stop_failed",
                    json!({ "dispatch_id": dispatch_id.as_str(), "error": error }),
                );
                continue;
            }
        };
        let _ = workers::finish_stop(
            state,
            initial,
            now,
            threshold,
            windagent_orchestration::store::StopCause::Other,
        )
        .await;
        sync_meta_after_settlement(state, &dispatch_id);
        stopped = stopped.saturating_add(1);
    }
    flush_orch_updates(state).await;
    Ok(cancelled_runs.saturating_add(stopped))
}

/// Decides an escalated company review approval stored in `orch_approvals`
/// (`kind='company_review'`): claims the row, merges/discards the parked
/// worktree, updates the work task metadata and finalizes the approval with
/// its decided history (`allowed`/`denied`). A merge failure marks both the
/// work task failed and the approval denied with the merge error as reason.
pub async fn decide_company_approval(
    state: &Arc<Schedules>,
    entry: &ApprovalEntry,
    allow: bool,
    comment: Option<&str>,
) -> Result<RunState, CompanyApprovalError> {
    let store = &state.work;
    let work_id = entry
        .review_of
        .clone()
        .ok_or_else(|| CompanyApprovalError::Internal("approval missing review_of".to_string()))?;
    let mut work = store
        .with_conn(|conn| tasks::get_current_meta_by_company_id(conn, work_id.as_str()))
        .map_err(|error| CompanyApprovalError::Internal(error.to_string()))?
        .ok_or(CompanyApprovalError::NotFound)?;
    if work.state() != TaskState::Review {
        let state_wire = match work.state() {
            TaskState::Done => RunState::Done,
            TaskState::Failed => RunState::Failed,
            TaskState::Ready | TaskState::Claimed | TaskState::InProgress => RunState::Queued,
            _ => RunState::Failed,
        };
        return Err(CompanyApprovalError::Conflict(state_wire));
    }
    if allow && work.worktree_id.is_none() {
        return Err(CompanyApprovalError::MergeFailed(
            "company_requires_worktree".to_string(),
        ));
    }
    let row = store
        .with_conn(|conn| fetch_company_review_approval_by_action_key(conn, &entry.action_key))
        .map_err(|error| CompanyApprovalError::Internal(error.to_string()))?
        .ok_or(CompanyApprovalError::NotFound)?;
    if row.state != "pending" {
        return Err(CompanyApprovalError::AlreadyDecided(row.state));
    }
    let now = now_i64();
    let now_safe = SafeU64::new(u64::try_from(now).unwrap_or(0));
    let token = format!("dec_{}", uuid::Uuid::new_v4());
    let claimed = store
        .with_conn(|conn| claim_company_review_approval(conn, &row.id, &token, now_safe))
        .map_err(|error| CompanyApprovalError::Internal(error.to_string()))?;
    if !claimed {
        let current = store
            .with_conn(|conn| fetch_company_review_approval_by_action_key(conn, &entry.action_key))
            .ok()
            .flatten()
            .map(|item| item.state)
            .unwrap_or_else(|| "deciding".to_string());
        return Err(CompanyApprovalError::AlreadyDecided(current));
    }
    match allow {
        true => {
            let worktree_id = work
                .worktree_id
                .clone()
                .expect("worktree presence checked before claim");
            let changeset_id = match merge_company_worktree(state, &worktree_id, &work.id()).await {
                Ok(changeset_id) => changeset_id,
                Err(error) => {
                    let reason = format!("merge failed: {error}");
                    let settled = store.with_conn(|conn| {
                        let tx = conn.unchecked_transaction()?;
                        tasks::set_state(&tx, &mut work, TaskState::Failed, now)?;
                        let finalized = finalize_company_review_claim(
                            &tx,
                            &row.id,
                            &token,
                            "denied",
                            Some(&reason),
                            now_safe,
                        )?;
                        if !finalized {
                            return Err(StoreError::Rejected(
                                "company approval claim was lost before finalize".to_owned(),
                            ));
                        }
                        tx.commit()?;
                        Ok(())
                    });
                    if let Err(store_error) = settled {
                        let _ = store
                            .with_conn(|conn| release_company_review_claim(conn, &row.id, &token));
                        return Err(CompanyApprovalError::Internal(store_error.to_string()));
                    }
                    emit_approvals_changed(state).await;
                    return Err(CompanyApprovalError::MergeFailed(error));
                }
            };
            work.changeset_id = changeset_id.as_ref().map(|id| id.as_str().to_string());
            let settled = store.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tasks::set_state(&tx, &mut work, TaskState::Done, now)?;
                let finalized = finalize_company_review_claim(
                    &tx,
                    &row.id,
                    &token,
                    "allowed",
                    Some(comment.unwrap_or("approved by human")),
                    now_safe,
                )?;
                if !finalized {
                    return Err(StoreError::Rejected(
                        "company approval claim was lost before finalize".to_owned(),
                    ));
                }
                tx.commit()?;
                Ok(())
            });
            if let Err(error) = settled {
                let _ = store.with_conn(|conn| release_company_review_claim(conn, &row.id, &token));
                return Err(CompanyApprovalError::Internal(error.to_string()));
            }
            let _ = discard_worktree_by_id(state, &worktree_id).await;
            emit_approvals_changed(state).await;
            flush_orch_updates(state).await;
            state.log.log(
                "company_approval_decided",
                json!({
                    "action_key": entry.action_key,
                    "decision": "allowed",
                    "comment": comment,
                }),
            );
            Ok(RunState::Done)
        }
        false => {
            let settled = store.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tasks::set_state(&tx, &mut work, TaskState::Failed, now)?;
                let finalized = finalize_company_review_claim(
                    &tx,
                    &row.id,
                    &token,
                    "denied",
                    Some(comment.unwrap_or("denied by human")),
                    now_safe,
                )?;
                if !finalized {
                    return Err(StoreError::Rejected(
                        "company approval claim was lost before finalize".to_owned(),
                    ));
                }
                tx.commit()?;
                Ok(())
            });
            if let Err(error) = settled {
                let _ = store.with_conn(|conn| release_company_review_claim(conn, &row.id, &token));
                return Err(CompanyApprovalError::Internal(error.to_string()));
            }
            if let Some(worktree_id) = work.worktree_id.as_deref() {
                let _ = discard_worktree_by_id(state, worktree_id).await;
            }
            emit_approvals_changed(state).await;
            flush_orch_updates(state).await;
            state.log.log(
                "company_approval_decided",
                json!({
                    "action_key": entry.action_key,
                    "decision": "denied",
                    "comment": comment,
                }),
            );
            Ok(RunState::Failed)
        }
    }
}
