//! PH22 company tier on the orchestration core: host-driven dispatch of
//! company heartbeat runs, post-dispatch hooks (CEO plan, review gate),
//! company RPC projections, pause/approval helpers.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use rusqlite::params;
use serde_json::json;
use windagent_agent::company_review::{
    CompanyReviewService, ReviewOutcome as SubmissionOutcome, SubmittedReview,
};
use windagent_company_api::{
    CompanySettings, CompanyStartParams, CompanyTask, Goal, Project, ProjectState, ReviewVerdict,
    TaskCheckout, TaskKind, TaskReview, TaskState,
};
use windagent_gateway_api::Budget;
use windagent_orchestration_api::{
    OrchDispatch, OrchOutcome, OrchRun, OrchTask, OrchTaskKind, OrchTaskState,
};
use windagent_run_api::{ApprovalEntry, RunIsolation};
use windagent_schedule_api::{Schedule, ScheduleTrigger, SessionReuse};
use windagent_scm_api::WorktreeState;
use windagent_session_api::SessionMode;
use windagent_store::eventlog::now_ms;
use windagent_types::{
    CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelRef, OrchDispatchId, OrchRunId,
    OrchTaskId, ProjectId, RunState, SafeU64, ScheduleId, SessionId, WorkspaceId,
};

use super::profile::{
    agent_for_employee, company_context_for_task, profile_from_employee, prompt_for_task,
    worker_profile_for,
};
use super::projection::{company_task_view, new_company_task_id, task_kind_to_orch};
use crate::orchestration::commands::{self, WorkerSpec};
use crate::orchestration::company::CompanyWorkerProfile;
use crate::orchestration::events::flush_orch_updates;
use crate::orchestration::tokens::WorkerToken;
use crate::orchestration::workers;
use crate::runs::approvals::emit_approvals_changed;
use crate::runs::worktrees::discard_worktree_by_id;
use crate::scheduler::Schedules;
use crate::scheduler::company::{self, ReviewDecision};
use crate::scheduler::executor::{
    merge_company_worktree, read_ceo_plan, read_review_output, write_review_diff,
};
use crate::sessions::SessionActor;
use crate::work::company_runs::{self, CompanyRunRow, CompanyTaskMeta};
use crate::work::{StoreError, WorkStore};
use windagent_orchestration::store::{
    claim_company_review_approval, fetch_company_review_approval_by_action_key, fetch_orch_task,
    finalize_company_review_claim, insert_company_review_approval_row, insert_orch_task_row,
    new_orch_run_id, new_orch_task_id, release_company_review_claim,
};
use windagent_run::RunRow;

fn now_i64() -> i64 {
    now_ms().max(0)
}

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn store_msg(error: StoreError) -> String {
    error.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeartbeatOutcome {
    Dispatched,
    NoWork,
    MakerCheckerViolation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompanyApprovalError {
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
pub(crate) async fn ensure_company_coordinators(state: &Arc<Schedules>) -> Result<(), String> {
    let _guard = state.company_lock.lock().await;
    let rows = state
        .work
        .with_conn(company_runs::list_company_runs)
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
        crate::ports::scm::apply_git_guard(
            &actor.session,
            &workspace_root,
            crate::ports::scm::git_timeout_s(state),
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
// Company start (core path)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn company_start_core(
    state: &Arc<Schedules>,
    workspace_id: &WorkspaceId,
    params: &CompanyStartParams,
    budgets: &[Budget],
    company: Option<&CompanySettings>,
) -> Result<GoalId, String> {
    let scheduler = &state.scheduler;
    company::validate_company_start(&params.goal_title, &params.goal_statement, budgets, company)
        .map_err(|message| format!("invalid_params: {message}"))?;
    let store = scheduler.store();
    let now = now_i64();
    let now_u64 = u64::try_from(now).unwrap_or(0);
    let stored_departments = store.list_departments().map_err(store_msg)?;
    let stored_employees = store.list_employees().map_err(store_msg)?;
    let employees = if stored_departments.is_empty() && stored_employees.is_empty() {
        let mut departments: Vec<windagent_company_api::Department> = Vec::new();
        for department in company::demo_departments() {
            let validated = company::validated_department(&department, &departments)
                .map_err(|message| format!("invalid_params: {message}"))?;
            store.upsert_department(&validated).map_err(store_msg)?;
            departments.push(validated);
        }
        let demo = company::demo_employees(now);
        let mut seeded = Vec::new();
        for employee in &demo {
            company::validate_employee(employee, &departments, &seeded, &[], &[], &[])
                .map_err(|message| format!("invalid_params: {message}"))?;
            store.upsert_employee(employee).map_err(store_msg)?;
            seeded.push(employee.clone());
        }
        demo
    } else {
        stored_employees
    };
    let goal_id = GoalId::new(format!("goal-{}", uuid::Uuid::new_v4()));
    let stamp = SafeU64::saturating(now_u64);
    store
        .insert_goal(&Goal {
            id: goal_id.clone(),
            parent_id: None,
            title: params.goal_title.clone(),
            statement: params.goal_statement.clone(),
            done_criteria: vec![params.goal_statement.clone()],
            owner: "owner".to_string(),
            state: windagent_company_api::GoalState::Active,
            created_ms: stamp,
            updated_ms: stamp,
        })
        .map_err(store_msg)?;
    let project_id = ProjectId::new(format!("project-{}", goal_id.as_str()));
    store
        .upsert_project(&Project {
            id: project_id.clone(),
            goal_id: goal_id.clone(),
            name: params.goal_title.clone(),
            instructions_path: String::new(),
            state: ProjectState::Active,
        })
        .map_err(store_msg)?;
    let run_id = new_orch_run_id();
    let orch_task_id = new_orch_task_id();
    let company_task_id = new_company_task_id();
    let run = OrchRun {
        id: run_id.clone(),
        objective: format!("{}\n{}", params.goal_title, params.goal_statement),
        coordinator_session_id: SessionId::new(format!("company-pending-{}", goal_id.as_str())),
        created_ms: stamp,
        updated_ms: stamp,
    };
    store.insert_orch_run(&run).map_err(store_msg)?;
    let task_title = format!("Plan: {}", params.goal_title);
    let task_brief = params.goal_statement.clone();
    let acceptance = vec!["A valid plan with at least one task was produced".to_string()];
    let orch_task = OrchTask {
        id: orch_task_id.clone(),
        run_id: run_id.clone(),
        parent_id: None,
        kind: OrchTaskKind::Synthesis,
        title: task_title.clone(),
        spec: task_brief.clone(),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: stamp,
        updated_ms: stamp,
    };
    let meta = CompanyTaskMeta {
        orch_task_id: orch_task_id.as_str().to_string(),
        company_task_id: company_task_id.as_str().to_string(),
        run_id: run_id.as_str().to_string(),
        goal_id: goal_id.as_str().to_string(),
        project_id: Some(project_id.as_str().to_string()),
        parent_company_task_id: None,
        kind: TaskKind::Synthesis,
        assignee: Some("ceo".to_string()),
        department_id: Some("exec".to_string()),
        title: task_title,
        brief: task_brief,
        acceptance,
        company_deps: Vec::new(),
        review_of_company_task_id: None,
        company_state: "ready".to_string(),
        review: None,
        resolved_model: None,
        worktree_id: None,
        changeset_id: None,
        checkout: None,
        attempt: 0,
        is_current: true,
        created_ms: now,
        updated_ms: now,
    };
    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            company_runs::insert_company_run(
                &tx,
                &CompanyRunRow {
                    goal_id: goal_id.as_str().to_string(),
                    run_id: run_id.as_str().to_string(),
                    workspace_id: workspace_id.as_str().to_string(),
                    project_id: Some(project_id.as_str().to_string()),
                    created_ms: now,
                },
            )?;
            insert_orch_task_row(&tx, &orch_task)?;
            company_runs::insert_meta(&tx, &meta)?;
            tx.commit()?;
            Ok(())
        })
        .map_err(store_msg)?;

    // Idempotent employee schedules (same shape as the legacy path): they act
    // as heartbeat ticks that dispatch ready orchestration tasks.
    let existing_ids: BTreeMap<String, ScheduleId> = store
        .schedules()
        .list(None)
        .map_err(store_msg)?
        .into_iter()
        .filter_map(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .map(|id| id.as_str().to_string())
                .or_else(|| company::parse_employee_marker(&schedule.prompt).map(|(id, _)| id))
                .map(|employee_id| (employee_id, schedule.id.clone()))
        })
        .collect();
    for employee in &employees {
        let (trigger, prompt, mode) = if employee.id.as_str() == "ceo" {
            (
                ScheduleTrigger::At { at_ms: stamp },
                "Plan the goal in your company context.".to_string(),
                SessionMode::Plan,
            )
        } else {
            (
                ScheduleTrigger::Every {
                    every_seconds: SafeU64::new(60),
                },
                company::heartbeat_prompt(employee),
                if employee.role_template == "reviewer" {
                    SessionMode::Plan
                } else {
                    SessionMode::Normal
                },
            )
        };
        scheduler
            .schedules
            .upsert(Schedule {
                id: existing_ids.get(employee.id.as_str()).cloned(),
                name: format!("Company: {}", employee.id),
                enabled: true,
                paused: false,
                trigger,
                workspace_id: workspace_id.clone(),
                prompt,
                model_ref: None,
                mode,
                isolation: RunIsolation::Worktree,
                delegate_agents: Vec::new(),
                mcp_servers: Vec::new(),
                per_run_max_turns: None,
                per_run_max_tokens: None,
                per_run_timeout_secs: None,
                next_run_at_ms: None,
                last_run_at_ms: None,
                last_outcome: None,
                run_count: SafeU64::new(0),
                skipped_count: SafeU64::new(0),
                created_at_ms: SafeU64::new(0),
                updated_at_ms: SafeU64::new(0),
                warnings: Vec::new(),
                employee_id: Some(employee.id.clone()),
                task_kinds: schedule_task_kinds(employee),
                policy: Default::default(),
                session_reuse: SessionReuse::Fresh,
            })
            .map_err(|error| error.to_string())?;
    }
    if let Err(error) = ensure_company_coordinators(state).await {
        state.log.log(
            "company_coordinator_failed",
            json!({ "goal_id": goal_id.as_str(), "error": error }),
        );
    }
    Ok(goal_id)
}

fn schedule_task_kinds(employee: &windagent_company_api::EmployeeProfile) -> Vec<TaskKind> {
    if employee.id.as_str() == "ceo" || employee.role_template == "ceo" {
        vec![TaskKind::Synthesis]
    } else if employee.role_template == "reviewer" {
        vec![TaskKind::Review]
    } else {
        vec![TaskKind::Work]
    }
}

// ---------------------------------------------------------------------------
// Heartbeat dispatch
// ---------------------------------------------------------------------------

fn set_orch_task_state_direct(
    conn: &rusqlite::Connection,
    task_id: &OrchTaskId,
    state: OrchTaskState,
    result: Option<&str>,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE orch_tasks SET state=?2, result=COALESCE(?3, result), updated_ms=?4 WHERE id=?1",
        params![
            task_id.as_str(),
            company_runs::enum_wire(&state)?,
            result,
            now,
        ],
    )?;
    Ok(())
}

fn set_meta_state(
    conn: &rusqlite::Connection,
    meta: &mut CompanyTaskMeta,
    state: TaskState,
    now: i64,
) -> Result<(), StoreError> {
    meta.set_state(state);
    meta.updated_ms = now;
    if !matches!(state, TaskState::Claimed | TaskState::InProgress) {
        meta.checkout = None;
    }
    company_runs::update_meta(conn, meta)
}

enum TxDispatch {
    NoWork,
    MakerCheckerViolation,
    Dispatched {
        dispatch: Box<OrchDispatch>,
        token: WorkerToken,
    },
}

/// Called by the background executor for a company heartbeat run when the
/// orchestration core is active: picks one ready company task for `employee`
/// and starts an orchestration dispatch instead of running a model turn.
pub(crate) async fn dispatch_from_heartbeat(
    state: &Arc<Schedules>,
    run: &RunRow,
    employee: &windagent_company_api::EmployeeProfile,
    task_kinds: Option<&[TaskKind]>,
    claim_token: &str,
) -> Result<HeartbeatOutcome, String> {
    if !employee.enabled {
        return Ok(HeartbeatOutcome::NoWork);
    }
    ensure_company_coordinators(state).await?;
    // Serialize with a scheduled rollback: after the flag flips false no new
    // company dispatch may start.
    let _dispatch_lock = state.company_lock.lock().await;
    if !state.company_core_enabled() {
        return Ok(HeartbeatOutcome::NoWork);
    }
    let settings = state.settings_snapshot();
    let store = &state.work;
    let now = now_i64();
    let now_s = now_safe();
    let dept_cap = settings
        .company
        .as_ref()
        .and_then(|company| company.max_parallel_department_runs)
        .map(|value| value.get());
    let tx_outcome: Result<TxDispatch, String> = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = (|| -> Result<TxDispatch, String> {
                let mut candidates: Vec<(CompanyTaskMeta, OrchTask)> = Vec::new();
                for mut meta in
                    company_runs::list_current_meta(&tx, None, Some("ready")).map_err(store_msg)?
                {
                    let task_id = OrchTaskId::new(meta.orch_task_id.clone());
                    let Some(task) = fetch_orch_task(&tx, &task_id).map_err(store_msg)? else {
                        continue;
                    };
                    if task.state != OrchTaskState::Ready {
                        continue;
                    }
                    let is_reviewer = employee.role_template == "reviewer";
                    let kind_matches = if is_reviewer {
                        meta.kind == TaskKind::Review
                    } else {
                        meta.kind != TaskKind::Review
                    };
                    if !kind_matches {
                        continue;
                    }
                    if let Some(kinds) = task_kinds
                        && !kinds.contains(&meta.kind)
                    {
                        continue;
                    }
                    let assigned = meta.assignee.as_deref() == Some(employee.id.as_str());
                    let department_open = meta.assignee.is_none()
                        && meta.department_id.as_deref() == Some(employee.department_id.as_str());
                    if !assigned && !department_open {
                        continue;
                    }
                    meta.checkout = None;
                    candidates.push((meta, task));
                }
                candidates.sort_by(|(a, _), (b, _)| {
                    (a.created_ms, a.company_task_id.as_str())
                        .cmp(&(b.created_ms, b.company_task_id.as_str()))
                });
                if candidates.is_empty() {
                    return Ok(TxDispatch::NoWork);
                }
                let (active_assignee, active_department) =
                    company_runs::count_active_company_dispatches(
                        &tx,
                        employee.id.as_str(),
                        Some(employee.department_id.as_str()),
                    )
                    .map_err(store_msg)?;
                if let Some((mut meta, task)) = candidates.into_iter().next() {
                    if meta.kind == TaskKind::Review {
                        let work_meta = meta
                            .review_of_company_task_id
                            .as_deref()
                            .map(|id| company_runs::get_current_meta_by_company_id(&tx, id))
                            .transpose()
                            .map_err(store_msg)?
                            .flatten();
                        if let Some(work) = &work_meta
                            && (work.assignee.as_deref() == Some(employee.id.as_str())
                                || work.checkout.as_ref().is_some_and(|checkout| {
                                    checkout.employee_id.as_str() == employee.id.as_str()
                                }))
                        {
                            let _ = set_orch_task_state_direct(
                                &tx,
                                &task.id,
                                OrchTaskState::Failed,
                                Some("maker_checker_violation"),
                                now,
                            );
                            let _ = set_meta_state(&tx, &mut meta, TaskState::Failed, now);
                            if let Some(mut work) = work_meta.clone() {
                                let work_task_id = OrchTaskId::new(work.orch_task_id.clone());
                                let _ = set_orch_task_state_direct(
                                    &tx,
                                    &work_task_id,
                                    OrchTaskState::Failed,
                                    Some("maker_checker_violation"),
                                    now,
                                );
                                let _ = set_meta_state(&tx, &mut work, TaskState::Failed, now);
                            }
                            return Ok(TxDispatch::MakerCheckerViolation);
                        }
                    }
                    let worktree_id = match meta.kind {
                        TaskKind::Review => meta
                            .review_of_company_task_id
                            .as_deref()
                            .map(|id| company_runs::get_current_meta_by_company_id(&tx, id))
                            .transpose()
                            .map_err(store_msg)?
                            .flatten()
                            .and_then(|work| work.worktree_id),
                        TaskKind::Work => meta.worktree_id.clone(),
                        TaskKind::Synthesis => None,
                    };
                    if meta.kind == TaskKind::Review && worktree_id.is_none() {
                        return Err(
                            "company_worktree_missing: review task has no worktree".to_string()
                        );
                    }
                    let profile = profile_from_employee(
                        employee,
                        &settings,
                        meta.kind,
                        run.model_ref.as_ref(),
                    );
                    if active_assignee >= profile.max_parallel_runs {
                        return Ok(TxDispatch::NoWork);
                    }
                    if let Some(cap) = dept_cap
                        && cap > 0
                        && active_department >= cap
                    {
                        return Ok(TxDispatch::NoWork);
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
                        commands::start_dispatch_tx(&tx, &task.id, spec, 1, None, now_s)
                            .map_err(|error| error.to_string())?;
                    meta.set_state(TaskState::Claimed);
                    meta.checkout = Some(TaskCheckout {
                        run_id: run.id.clone(),
                        employee_id: employee.id.clone(),
                        claim_token: claim_token.to_string(),
                        lease_expires_at_ms: SafeU64::new(
                            u64::try_from(now + 30 * 60 * 1000).unwrap_or(0),
                        ),
                    });
                    meta.updated_ms = now;
                    company_runs::update_meta(&tx, &meta).map_err(store_msg)?;
                    return Ok(TxDispatch::Dispatched {
                        dispatch: Box::new(dispatch),
                        token,
                    });
                }
                Ok(TxDispatch::NoWork)
            })();
            match outcome {
                Ok(value) => {
                    tx.commit()?;
                    Ok(Ok(value))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(store_msg)?;
    match tx_outcome? {
        TxDispatch::NoWork => Ok(HeartbeatOutcome::NoWork),
        TxDispatch::MakerCheckerViolation => {
            state.log.log(
                "company_maker_checker_violation",
                json!({ "employee_id": employee.id.as_str() }),
            );
            flush_orch_updates(state).await;
            Ok(HeartbeatOutcome::MakerCheckerViolation)
        }
        TxDispatch::Dispatched { dispatch, token } => {
            state.orchestration_tokens.store(dispatch.id.clone(), token);
            workers::enqueue(state, dispatch.id.clone(), None);
            flush_orch_updates(state).await;
            Ok(HeartbeatOutcome::Dispatched)
        }
    }
}

// ---------------------------------------------------------------------------
// Review submission service (core path)
// ---------------------------------------------------------------------------

pub(crate) struct CoreCompanyReviewService {
    pub state: Weak<Schedules>,
    pub company_task_id: CompanyTaskId,
    pub reviewer: EmployeeId,
    pub claim_token: String,
    pub reviewer_model: Option<ModelRef>,
    pub session_id: Option<SessionId>,
}

impl CompanyReviewService for CoreCompanyReviewService {
    fn submit_review(&self, review: SubmittedReview) -> Result<SubmissionOutcome, String> {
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
        let store = &state.work;
        let outcome: Result<SubmissionOutcome, String> = store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let result = (|| -> Result<SubmissionOutcome, String> {
                    let Some(mut meta) = company_runs::get_current_meta_by_company_id(
                        &tx,
                        self.company_task_id.as_str(),
                    )
                    .map_err(store_msg)?
                    else {
                        return Ok(SubmissionOutcome::not_applied("review task not found"));
                    };
                    if meta.kind != TaskKind::Review {
                        return Ok(SubmissionOutcome::not_applied("review task not found"));
                    }
                    if meta.review.is_some() {
                        return Ok(SubmissionOutcome::not_applied("already decided"));
                    }
                    let Some(work_id) = meta.review_of_company_task_id.clone() else {
                        return Ok(SubmissionOutcome::not_applied("review task not found"));
                    };
                    let Some(work) =
                        company_runs::get_current_meta_by_company_id(&tx, &work_id).map_err(store_msg)?
                    else {
                        return Ok(SubmissionOutcome::not_applied("review task not found"));
                    };
                    if !matches!(meta.state(), TaskState::Claimed | TaskState::InProgress) {
                        return Ok(SubmissionOutcome::not_applied(
                            "review task is not claimed by this run",
                        ));
                    }
                    let Some(checkout) = meta.checkout.as_ref() else {
                        return Ok(SubmissionOutcome::not_applied(
                            "review task is not claimed by this run",
                        ));
                    };
                    if checkout.claim_token != self.claim_token {
                        return Ok(SubmissionOutcome::not_applied("stale claim token"));
                    }
                    if checkout.employee_id != self.reviewer {
                        return Ok(SubmissionOutcome::not_applied("not claimant"));
                    }
                    if company.require_independent_reviewer {
                        if work.assignee.as_deref() == Some(self.reviewer.as_str())
                            || work.checkout.as_ref().is_some_and(|checkout| {
                                checkout.employee_id == self.reviewer
                            })
                        {
                            return Ok(SubmissionOutcome::not_applied(
                                "maker cannot review own work",
                            ));
                        }
                        if !company.allow_same_model_review
                            && let (Some(reviewer_model), Some(author_model)) = (
                                reviewer_model.as_ref(),
                                work.resolved_model.as_ref().filter(|model| !model.is_auto()),
                            )
                            && reviewer_model == author_model
                        {
                            return Ok(SubmissionOutcome::not_applied(
                                "same model review refused; escalate or enable allow_same_model_review",
                            ));
                        }
                    }
                    let task_review = TaskReview {
                        reviewer: self.reviewer.clone(),
                        reviewer_model: reviewer_model.clone(),
                        verdict: review.verdict,
                        criteria: review.criteria.clone(),
                        blocking: review.blocking.clone(),
                        non_blocking: review.non_blocking.clone(),
                        decided_ms: now,
                    };
                    meta.review = Some(task_review);
                    meta.updated_ms = i64::try_from(now.get()).unwrap_or(i64::MAX);
                    company_runs::update_meta(&tx, &meta).map_err(store_msg)?;
                    Ok(SubmissionOutcome::applied("review recorded"))
                })();
                match result {
                    Ok(outcome) => {
                        tx.commit()?;
                        Ok(Ok(outcome))
                    }
                    Err(error) => Ok(Err(error)),
                }
            })
            .map_err(store_msg)?;
        outcome
    }
}

// ---------------------------------------------------------------------------
// Post-dispatch hooks
// ---------------------------------------------------------------------------

fn kind_label(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Work => "work",
        TaskKind::Review => "review",
        TaskKind::Synthesis => "synthesis",
    }
}

fn company_task_id_of(meta: &CompanyTaskMeta) -> CompanyTaskId {
    CompanyTaskId::new(meta.company_task_id.clone())
}

/// Runs the company post-processing for a finished dispatch (called after the
/// orchestration dispatch/task transition has been committed).
pub(crate) async fn after_dispatch(
    state: &Arc<Schedules>,
    dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    executor: Option<&Arc<workers::WorkerExecutor>>,
    final_text: Option<&str>,
) {
    let store = &state.work;
    let Some(mut meta) = store
        .with_conn(|conn| company_runs::get_meta(conn, dispatch.task_id.as_str()))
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
    if let Err(error) = store.with_conn(|conn| company_runs::update_meta(conn, &meta)) {
        state.log.log(
            "company_meta_update_failed",
            json!({ "error": error.to_string() }),
        );
    }
    match meta.kind {
        TaskKind::Synthesis => {
            handle_synthesis_done(state, meta, &fresh_dispatch, outcome, now).await;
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
    state: &crate::orchestration::Orchestrator,
    mut meta: CompanyTaskMeta,
    _dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    now: i64,
) {
    let store = &state.work;
    let orch_task_id = OrchTaskId::new(meta.orch_task_id.clone());
    if outcome != OrchOutcome::Succeeded {
        let _ = store.with_conn(|conn| {
            let _ = set_orch_task_state_direct(
                conn,
                &orch_task_id,
                OrchTaskState::Failed,
                Some("ceo worker failed"),
                now,
            );
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    }
    let worktree_path: Option<PathBuf> = meta
        .worktree_id
        .as_deref()
        .and_then(|id| store.runs().get_worktree(id).ok().flatten())
        .map(|row| PathBuf::from(row.path));
    let plan_text = worktree_path
        .as_deref()
        .map(read_ceo_plan)
        .unwrap_or_default();
    let departments = store.list_departments().unwrap_or_default();
    let doc = match company::validate_plan(&plan_text, &meta.goal_id, &departments) {
        Ok(doc) => doc,
        Err(error) => {
            let _ = store.with_conn(|conn| {
                let _ = set_orch_task_state_direct(
                    conn,
                    &orch_task_id,
                    OrchTaskState::Failed,
                    Some(&error),
                    now,
                );
                let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
                Ok(())
            });
            state.log.log(
                "company_ceo_plan_invalid",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
            return;
        }
    };
    let employees = store.list_employees().unwrap_or_default();
    let existing_views: Vec<CompanyTask> = store
        .with_conn(|conn| {
            let metas = company_runs::list_current_meta(conn, None, None)?;
            let mut views = Vec::with_capacity(metas.len());
            for meta in metas {
                let Some(task) =
                    fetch_orch_task(conn, &OrchTaskId::new(meta.orch_task_id.clone()))?
                else {
                    continue;
                };
                views.push(super::projection::company_task_from(&meta, &task));
            }
            Ok(views)
        })
        .unwrap_or_default();
    let assignments = match company::route_tasks(&employees, &existing_views, &doc.tasks) {
        Ok(assignments) => assignments,
        Err(error) => {
            let message = error.to_string();
            let _ = store.with_conn(|conn| {
                let _ = set_orch_task_state_direct(
                    conn,
                    &orch_task_id,
                    OrchTaskState::Failed,
                    Some(&message),
                    now,
                );
                let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
                Ok(())
            });
            state.log.log(
                "company_ceo_route_failed",
                json!({ "company_task_id": meta.company_task_id, "error": message }),
            );
            return;
        }
    };
    let assignee_by_key: BTreeMap<&str, EmployeeId> = assignments
        .iter()
        .map(|assignment| (assignment.task_key.as_str(), assignment.employee_id.clone()))
        .collect();
    let goal_id = meta.goal_id.clone();
    let project_id = meta.project_id.clone();
    let ceo_company_id = meta.company_task_id.clone();
    let run_id = OrchRunId::new(meta.run_id.clone());
    let tx_result: Result<(), String> = match store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let result = (|| -> Result<(), String> {
            let mut key_to_ids: BTreeMap<String, (CompanyTaskId, OrchTaskId)> = BTreeMap::new();
            for plan_task in &doc.tasks {
                let company_id = new_company_task_id();
                let orch_id = new_orch_task_id();
                let department_id = DepartmentId::from(plan_task.department.clone());
                let assignee = assignee_by_key
                    .get(plan_task.key.as_str())
                    .cloned()
                    .or_else(|| {
                        company::least_loaded_employee(&employees, &existing_views, &department_id)
                    });
                let depends_on: Vec<CompanyTaskId> = plan_task
                    .depends_on
                    .iter()
                    .filter_map(|key| key_to_ids.get(key).map(|(id, _)| id.clone()))
                    .collect();
                let orch_deps: Vec<OrchTaskId> = plan_task
                    .depends_on
                    .iter()
                    .filter_map(|key| key_to_ids.get(key).map(|(_, id)| id.clone()))
                    .collect();
                let state = if orch_deps.is_empty() {
                    OrchTaskState::Ready
                } else {
                    OrchTaskState::Pending
                };
                let stamp = SafeU64::new(u64::try_from(now).unwrap_or(0));
                let task_meta = CompanyTaskMeta {
                    orch_task_id: orch_id.as_str().to_string(),
                    company_task_id: company_id.as_str().to_string(),
                    run_id: run_id.as_str().to_string(),
                    goal_id: goal_id.clone(),
                    project_id: project_id.clone(),
                    parent_company_task_id: Some(ceo_company_id.clone()),
                    kind: TaskKind::Work,
                    assignee: assignee.as_ref().map(|id| id.as_str().to_string()),
                    department_id: Some(department_id.as_str().to_string()),
                    title: plan_task.title.clone(),
                    brief: plan_task.brief.clone(),
                    acceptance: plan_task.acceptance.clone(),
                    company_deps: depends_on
                        .iter()
                        .map(|id| id.as_str().to_string())
                        .collect(),
                    review_of_company_task_id: None,
                    company_state: "ready".to_string(),
                    review: None,
                    resolved_model: None,
                    worktree_id: None,
                    changeset_id: None,
                    checkout: None,
                    attempt: 0,
                    is_current: true,
                    created_ms: now,
                    updated_ms: now,
                };
                let orch_task = OrchTask {
                    id: orch_id.clone(),
                    run_id: run_id.clone(),
                    parent_id: Some(orch_task_id.clone()),
                    kind: OrchTaskKind::Work,
                    title: plan_task.title.clone(),
                    spec: plan_task.brief.clone(),
                    deps: orch_deps,
                    state,
                    result: None,
                    note: None,
                    attempt: SafeU64::new(0),
                    created_ms: stamp,
                    updated_ms: stamp,
                };
                insert_orch_task_row(&tx, &orch_task).map_err(store_msg)?;
                company_runs::insert_meta(&tx, &task_meta).map_err(store_msg)?;
                key_to_ids.insert(plan_task.key.clone(), (company_id, orch_id));
            }
            set_meta_state(&tx, &mut meta, TaskState::Done, now).map_err(store_msg)?;
            set_orch_task_state_direct(
                &tx,
                &orch_task_id,
                OrchTaskState::Completed,
                Some(&format!("CEO plan created {} task(s).", doc.tasks.len())),
                now,
            )
            .map_err(store_msg)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                tx.commit()?;
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }) {
        Ok(result) => result,
        Err(error) => Err(store_msg(error)),
    };
    match tx_result {
        Ok(()) => {
            if let Some(worktree_id) = meta.worktree_id.clone() {
                let _ = discard_worktree_by_id(state, &worktree_id).await;
                let _ = store.with_conn(|conn| {
                    meta.worktree_id = None;
                    company_runs::update_meta(conn, &meta)
                });
            }
            state.log.log(
                "company_ceo_plan_applied",
                json!({
                    "company_task_id": meta.company_task_id,
                    "tasks": doc.tasks.len(),
                }),
            );
        }
        Err(error) => {
            let _ = store.with_conn(|conn| {
                let _ = set_orch_task_state_direct(
                    conn,
                    &orch_task_id,
                    OrchTaskState::Failed,
                    Some(&error),
                    now,
                );
                let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
                Ok(())
            });
            if let Some(worktree_id) = meta.worktree_id.as_deref() {
                let _ = store.runs().update_worktree_state(
                    worktree_id,
                    WorktreeState::Leftover,
                    None,
                    Some(now),
                );
            }
            state.log.log(
                "company_ceo_plan_apply_failed",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
        }
    }
}

async fn handle_work_done(
    state: &crate::orchestration::Orchestrator,
    mut meta: CompanyTaskMeta,
    dispatch: &OrchDispatch,
    outcome: OrchOutcome,
    executor: Option<&Arc<workers::WorkerExecutor>>,
    now: i64,
) {
    let store = &state.work;
    let orch_task_id = OrchTaskId::new(meta.orch_task_id.clone());
    let fresh_task = store.get_orch_task(&orch_task_id).ok().flatten();
    let task_state = fresh_task
        .as_ref()
        .map(|task| task.state)
        .unwrap_or(OrchTaskState::Failed);
    if task_state == OrchTaskState::Ready {
        // Stopped/cancelled before finishing: requeue for a fresh attempt.
        let worktree_id = meta.worktree_id.clone();
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Ready, now);
            Ok(())
        });
        if let Some(worktree_id) = worktree_id {
            let _ = discard_worktree_by_id(state, &worktree_id).await;
            let _ = store.with_conn(|conn| {
                meta.worktree_id = None;
                company_runs::update_meta(conn, &meta)
            });
        }
        return;
    }
    if outcome != OrchOutcome::Succeeded || task_state != OrchTaskState::Completed {
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        if let Some(worktree_id) = meta.worktree_id.as_deref() {
            let _ = store.runs().update_worktree_state(
                worktree_id,
                WorktreeState::Leftover,
                None,
                Some(now),
            );
        }
        return;
    }
    // Work finished: keep the worktree for the review gate and write the
    // reviewer diff artifact (same format as the legacy executor).
    let worktree_id = meta
        .worktree_id
        .clone()
        .or_else(|| dispatch.worker.worktree_id.clone());
    let Some(worktree_id) = worktree_id else {
        let _ = store.with_conn(|conn| {
            let _ = set_orch_task_state_direct(
                conn,
                &orch_task_id,
                OrchTaskState::Failed,
                Some("company_requires_worktree"),
                now,
            );
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    };
    meta.worktree_id = Some(worktree_id.clone());
    let company_id = company_task_id_of(&meta);
    let diff_result: Result<(), String> = if let Some(executor) = executor {
        let slot = executor.worktree.lock().await;
        if let Some(slot) = slot.as_ref() {
            write_review_diff(&slot.worktree, &company_id).await
        } else {
            Err("company_worktree_missing".to_string())
        }
    } else {
        Err("company_worktree_missing".to_string())
    };
    if let Err(error) = diff_result {
        let _ = store.with_conn(|conn| {
            let _ = set_orch_task_state_direct(
                conn,
                &orch_task_id,
                OrchTaskState::Failed,
                Some(&error),
                now,
            );
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        let _ = store.runs().update_worktree_state(
            &worktree_id,
            WorktreeState::Leftover,
            None,
            Some(now),
        );
        state.log.log(
            "company_diff_failed",
            json!({ "company_task_id": meta.company_task_id, "error": error }),
        );
        return;
    }
    // Choose an independent reviewer (same rule as prepare_review).
    let employees = store.list_employees().unwrap_or_default();
    let maker = meta.assignee.clone();
    let reviewers: Vec<&windagent_company_api::EmployeeProfile> = employees
        .iter()
        .filter(|employee| employee.enabled && employee.role_template == "reviewer")
        .collect();
    let chosen = reviewers
        .iter()
        .find(|employee| maker.as_deref() != Some(employee.id.as_str()))
        .or_else(|| reviewers.first())
        .copied();
    let Some(reviewer) = chosen.filter(|reviewer| maker.as_deref() != Some(reviewer.id.as_str()))
    else {
        let _ = store.with_conn(|conn| {
            let _ = set_orch_task_state_direct(
                conn,
                &orch_task_id,
                OrchTaskState::Failed,
                Some("company_review_failed"),
                now,
            );
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    };
    let review_company_id = new_company_task_id();
    let review_orch_id = new_orch_task_id();
    let criteria = meta
        .acceptance
        .iter()
        .map(|criterion| format!("- {criterion}"))
        .collect::<Vec<_>>()
        .join("\n");
    let review_title = format!("Review: {}", meta.title);
    let review_brief = format!(
        "Independent review of task {} ({}). Acceptance criteria:\n{criteria}",
        meta.company_task_id,
        kind_label(meta.kind)
    );
    let stamp = SafeU64::new(u64::try_from(now).unwrap_or(0));
    let work_company_id = meta.company_task_id.clone();
    let review_meta = CompanyTaskMeta {
        orch_task_id: review_orch_id.as_str().to_string(),
        company_task_id: review_company_id.as_str().to_string(),
        run_id: meta.run_id.clone(),
        goal_id: meta.goal_id.clone(),
        project_id: meta.project_id.clone(),
        parent_company_task_id: Some(work_company_id.clone()),
        kind: TaskKind::Review,
        assignee: Some(reviewer.id.as_str().to_string()),
        department_id: Some(reviewer.department_id.as_str().to_string()),
        title: review_title.clone(),
        brief: review_brief.clone(),
        acceptance: meta.acceptance.clone(),
        company_deps: vec![work_company_id.clone()],
        review_of_company_task_id: Some(work_company_id.clone()),
        company_state: "ready".to_string(),
        review: None,
        resolved_model: None,
        worktree_id: Some(worktree_id.clone()),
        changeset_id: None,
        checkout: None,
        attempt: 0,
        is_current: true,
        created_ms: now,
        updated_ms: now,
    };
    let review_task = OrchTask {
        id: review_orch_id.clone(),
        run_id: OrchRunId::new(meta.run_id.clone()),
        parent_id: Some(orch_task_id.clone()),
        kind: OrchTaskKind::Review,
        title: review_title,
        spec: review_brief,
        deps: vec![orch_task_id.clone()],
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: stamp,
        updated_ms: stamp,
    };
    let tx_result: Result<(), String> = match store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let result = (|| -> Result<(), String> {
            set_meta_state(&tx, &mut meta, TaskState::Review, now).map_err(store_msg)?;
            insert_orch_task_row(&tx, &review_task).map_err(store_msg)?;
            company_runs::insert_meta(&tx, &review_meta).map_err(store_msg)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                tx.commit()?;
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }) {
        Ok(result) => result,
        Err(error) => Err(store_msg(error)),
    };
    if let Err(error) = tx_result {
        state.log.log(
            "company_review_create_failed",
            json!({ "company_task_id": meta.company_task_id, "error": error }),
        );
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
    }
}

async fn create_revision_work(
    state: &crate::sessions::Sessions,
    work_meta: &CompanyTaskMeta,
    review: &TaskReview,
    new_brief: String,
    now: i64,
) -> Result<(), String> {
    let store = &state.work;
    let new_company_id = company_task_id_of(work_meta);
    let new_orch_id = new_orch_task_id();
    let stamp = SafeU64::new(u64::try_from(now).unwrap_or(0));
    let attempt = work_meta.attempt.saturating_add(1);
    let run_id = OrchRunId::new(work_meta.run_id.clone());
    // Map deps to their current orchestration task ids; completed deps keep
    // the revision ready.
    let mut deps_orch = Vec::new();
    let mut deps_done = true;
    for dep in &work_meta.company_deps {
        let dep_meta = store
            .with_conn(|conn| company_runs::get_current_meta_by_company_id(conn, dep))
            .map_err(store_msg)?;
        if let Some(dep_meta) = dep_meta {
            let dep_orch = OrchTaskId::new(dep_meta.orch_task_id.clone());
            if let Some(task) = store.get_orch_task(&dep_orch).map_err(store_msg)?
                && task.state != OrchTaskState::Completed
            {
                deps_done = false;
            }
            deps_orch.push(dep_orch);
        }
    }
    let new_meta = CompanyTaskMeta {
        orch_task_id: new_orch_id.as_str().to_string(),
        company_task_id: new_company_id.as_str().to_string(),
        run_id: work_meta.run_id.clone(),
        goal_id: work_meta.goal_id.clone(),
        project_id: work_meta.project_id.clone(),
        parent_company_task_id: work_meta.parent_company_task_id.clone(),
        kind: TaskKind::Work,
        assignee: work_meta.assignee.clone(),
        department_id: work_meta.department_id.clone(),
        title: work_meta.title.clone(),
        brief: new_brief.clone(),
        acceptance: work_meta.acceptance.clone(),
        company_deps: work_meta.company_deps.clone(),
        review_of_company_task_id: None,
        company_state: "ready".to_string(),
        review: None,
        resolved_model: None,
        worktree_id: work_meta.worktree_id.clone(),
        changeset_id: None,
        checkout: None,
        attempt,
        is_current: true,
        created_ms: now,
        updated_ms: now,
    };
    let new_task = OrchTask {
        id: new_orch_id.clone(),
        run_id,
        parent_id: None,
        kind: OrchTaskKind::Work,
        title: work_meta.title.clone(),
        spec: new_brief,
        deps: deps_orch,
        state: if deps_done {
            OrchTaskState::Ready
        } else {
            OrchTaskState::Pending
        },
        result: None,
        note: Some(format!("revision after review: {:?}", review.verdict)),
        attempt: SafeU64::new(attempt),
        created_ms: stamp,
        updated_ms: stamp,
    };
    let review_work_id = work_meta.company_task_id.clone();
    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let result = (|| -> Result<(), String> {
                tx.execute(
                    "UPDATE orch_company_task_meta SET is_current=0 WHERE company_task_id=?1",
                    params![review_work_id],
                )
                .map_err(|error| error.to_string())?;
                insert_orch_task_row(&tx, &new_task).map_err(store_msg)?;
                company_runs::insert_meta(&tx, &new_meta).map_err(store_msg)?;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    tx.commit()?;
                    Ok(Ok(()))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(store_msg)?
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
    let orch_task_id = OrchTaskId::new(meta.orch_task_id.clone());
    let settings = state.settings_snapshot();
    let company_settings = settings.company.clone().unwrap_or_default();
    let fresh_task = store.get_orch_task(&orch_task_id).ok().flatten();
    let task_state = fresh_task
        .as_ref()
        .map(|task| task.state)
        .unwrap_or(OrchTaskState::Failed);
    if task_state == OrchTaskState::Ready {
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Ready, now);
            Ok(())
        });
        return;
    }
    let Some(work_company_id) = meta.review_of_company_task_id.clone() else {
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    };
    let work_meta = store
        .with_conn(|conn| company_runs::get_current_meta_by_company_id(conn, &work_company_id))
        .ok()
        .flatten();
    let Some(mut work_meta) = work_meta else {
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    };
    if meta.review.is_none() && outcome == OrchOutcome::Succeeded {
        let tool_called = dispatch
            .worker
            .session_id
            .as_ref()
            .and_then(|session_id| state.session(session_id))
            .is_some_and(|actor| actor.session.submit_review_called());
        let reviewer_model = dispatch
            .worker
            .session_id
            .as_ref()
            .and_then(|session_id| state.session(session_id))
            .and_then(|actor| actor.session.last_model_call_model())
            .filter(|model| !model.is_auto())
            .or_else(|| {
                dispatch
                    .worker
                    .model_ref
                    .clone()
                    .filter(|model| !model.is_auto())
            });
        let doc_text = if let Some(text) = final_text.filter(|text| !text.trim().is_empty()) {
            text.to_string()
        } else {
            work_meta
                .worktree_id
                .as_deref()
                .and_then(|id| store.runs().get_worktree(id).ok().flatten())
                .map(|row| {
                    read_review_output(
                        std::path::Path::new(&row.path),
                        &company_task_id_of(&meta),
                        i64::try_from(dispatch.created_ms.get()).unwrap_or(0),
                    )
                })
                .unwrap_or_default()
        };
        let reviewer_id = meta
            .assignee
            .as_deref()
            .map(EmployeeId::new)
            .unwrap_or_else(|| EmployeeId::new("reviewer"));
        let review = company::resolve_review_for_run(
            None,
            tool_called,
            &reviewer_id,
            reviewer_model,
            &doc_text,
            u64::try_from(now).unwrap_or(0),
        );
        meta.review = Some(review);
        meta.updated_ms = now;
        let _ = store.with_conn(|conn| company_runs::update_meta(conn, &meta));
    }
    let Some(review) = meta.review.clone() else {
        // No verdict: requeue work (revision) and fail the review task.
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            Ok(())
        });
        if let Err(error) = create_revision_work(
            state,
            &work_meta,
            &TaskReview {
                reviewer: EmployeeId::new("system"),
                reviewer_model: None,
                verdict: ReviewVerdict::ChangesRequested,
                criteria: Vec::new(),
                blocking: vec!["review output missing or malformed".to_string()],
                non_blocking: Vec::new(),
                decided_ms: SafeU64::new(u64::try_from(now).unwrap_or(0)),
            },
            work_meta.brief.clone(),
            now,
        )
        .await
        {
            state.log.log(
                "company_review_requeue_failed",
                json!({ "company_task_id": meta.company_task_id, "error": error }),
            );
        }
        return;
    };
    // Maker-checker enforcement on finalize (defence in depth).
    let reviewer_id = review.reviewer.clone();
    if company_settings.require_independent_reviewer
        && (work_meta.assignee.as_deref() == Some(reviewer_id.as_str())
            || work_meta
                .checkout
                .as_ref()
                .is_some_and(|checkout| checkout.employee_id == reviewer_id))
    {
        let _ = store.with_conn(|conn| {
            let _ = set_meta_state(conn, &mut meta, TaskState::Failed, now);
            let _ = set_meta_state(conn, &mut work_meta, TaskState::Failed, now);
            Ok(())
        });
        return;
    }
    let decision = company::review_decision(
        review.verdict,
        work_meta.attempt,
        company_settings.review_rounds_before_escalation.get(),
    );
    match decision {
        ReviewDecision::Merge => {
            let merge_result = match work_meta.worktree_id.as_deref() {
                Some(worktree_id) => {
                    merge_company_worktree(state, worktree_id, &company_task_id_of(&work_meta))
                        .await
                }
                None => Err("company_requires_worktree".to_string()),
            };
            match merge_result {
                Ok(changeset_id) => {
                    work_meta.changeset_id =
                        changeset_id.as_ref().map(|id| id.as_str().to_string());
                    let _ = store.with_conn(|conn| {
                        let _ = set_meta_state(conn, &mut work_meta, TaskState::Done, now);
                        let _ = set_meta_state(conn, &mut meta, TaskState::Done, now);
                        Ok(())
                    });
                    if let Some(worktree_id) = work_meta.worktree_id.as_deref() {
                        let _ = discard_worktree_by_id(state, worktree_id).await;
                    }
                }
                Err(error) => {
                    let _ = store.with_conn(|conn| {
                        let _ = set_meta_state(conn, &mut meta, TaskState::Done, now);
                        let _ = set_meta_state(conn, &mut work_meta, TaskState::Failed, now);
                        Ok(())
                    });
                    if let Some(worktree_id) = work_meta.worktree_id.as_deref() {
                        let _ = store.runs().update_worktree_state(
                            worktree_id,
                            WorktreeState::Leftover,
                            None,
                            Some(now),
                        );
                    }
                    state.log.log(
                        "company_review_merge_failed",
                        json!({ "company_task_id": work_meta.company_task_id, "error": error }),
                    );
                }
            }
        }
        ReviewDecision::Requeue => {
            let notes = review
                .blocking
                .iter()
                .map(|note| format!("- {note}"))
                .collect::<Vec<_>>()
                .join("\n");
            let brief = format!("{}\n\nReviewer blocking notes:\n{notes}", work_meta.brief);
            let _ = store.with_conn(|conn| {
                let _ = set_meta_state(conn, &mut meta, TaskState::Done, now);
                Ok(())
            });
            if let Err(error) = create_revision_work(state, &work_meta, &review, brief, now).await {
                state.log.log(
                    "company_review_requeue_failed",
                    json!({ "company_task_id": meta.company_task_id, "error": error }),
                );
            }
        }
        ReviewDecision::Escalate => {
            let review_view = company_task_view(&meta);
            let work_view = company_task_view(&work_meta);
            let entry = company::escalation_approval_entry(&review_view, &work_view, &review);
            let workspace_id = store
                .with_conn(|conn| company_runs::get_company_run_by_run(conn, &meta.run_id))
                .ok()
                .flatten()
                .map(|row| WorkspaceId::new(row.workspace_id));
            let result = store.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                set_meta_state(&tx, &mut meta, TaskState::Done, now)?;
                set_meta_state(&tx, &mut work_meta, TaskState::Review, now)?;
                insert_company_review_approval_row(
                    &tx,
                    &entry,
                    workspace_id.as_ref().map(WorkspaceId::as_str),
                )?;
                tx.commit()?;
                Ok(())
            });
            if let Err(error) = result {
                state.log.log(
                    "company_review_escalation_failed",
                    json!({ "company_task_id": meta.company_task_id, "error": error.to_string() }),
                );
            } else {
                emit_approvals_changed(state).await;
            }
        }
    }
}

/// Reconciles a company metadata row after a dispatch ended without running
/// the async post-dispatch hook (launch failure, pending stop).
pub(crate) fn sync_meta_after_settlement(
    state: &crate::sessions::Sessions,
    dispatch_id: &OrchDispatchId,
) {
    let store = &state.work;
    let Ok(Some(dispatch)) = store.get_orch_dispatch(dispatch_id) else {
        return;
    };
    let Ok(Some(mut meta)) =
        store.with_conn(|conn| company_runs::get_meta(conn, dispatch.task_id.as_str()))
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
    let _ = store.with_conn(|conn| {
        let _ = set_meta_state(conn, &mut meta, next, now);
        Ok(())
    });
}

// ---------------------------------------------------------------------------
// RPC projections / pause / approval decisions
// ---------------------------------------------------------------------------

pub fn list_company_tasks(
    store: &WorkStore,
    goal_id: Option<&GoalId>,
    state: Option<TaskState>,
) -> Result<Vec<CompanyTask>, String> {
    let state_text = state
        .map(|value| company_runs::enum_wire(&value))
        .transpose()
        .map_err(store_msg)?;
    let mut out = store
        .with_conn(|conn| {
            let metas = company_runs::list_current_meta(
                conn,
                goal_id.map(GoalId::as_str),
                state_text.as_deref(),
            )?;
            let mut tasks = Vec::with_capacity(metas.len());
            for meta in metas {
                let Some(orch) =
                    fetch_orch_task(conn, &OrchTaskId::new(meta.orch_task_id.clone()))?
                else {
                    continue;
                };
                tasks.push((
                    meta.created_ms,
                    meta.company_task_id.clone(),
                    super::projection::company_task_from(&meta, &orch),
                ));
            }
            Ok(tasks)
        })
        .map_err(store_msg)?;
    out.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
    Ok(out.into_iter().map(|(_, _, task)| task).collect())
}

pub(crate) fn tasks_by_state_core(store: &WorkStore) -> Result<BTreeMap<String, u64>, String> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT company_state, COUNT(*) FROM orch_company_task_meta \
                 WHERE is_current=1 GROUP BY company_state ORDER BY company_state",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut out = BTreeMap::new();
            for row in rows {
                let (state, count) = row?;
                out.insert(state, u64::try_from(count.max(0)).unwrap_or(0));
            }
            Ok(out)
        })
        .map_err(store_msg)
}

/// Pauses company schedules/runs and stops active company dispatches.
pub(crate) async fn pause_company(state: &Arc<Schedules>) -> Result<u64, String> {
    let cancelled_runs = state
        .scheduler
        .company_pause()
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
pub(crate) async fn decide_company_approval_core(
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
        .with_conn(|conn| company_runs::get_current_meta_by_company_id(conn, work_id.as_str()))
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
            let changeset_id =
                match merge_company_worktree(state, &worktree_id, &company_task_id_of(&work)).await
                {
                    Ok(changeset_id) => changeset_id,
                    Err(error) => {
                        let reason = format!("merge failed: {error}");
                        let settled = store.with_conn(|conn| {
                            let tx = conn.unchecked_transaction()?;
                            set_meta_state(&tx, &mut work, TaskState::Failed, now)?;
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
                            let _ = store.with_conn(|conn| {
                                release_company_review_claim(conn, &row.id, &token)
                            });
                            return Err(CompanyApprovalError::Internal(store_error.to_string()));
                        }
                        emit_approvals_changed(state).await;
                        return Err(CompanyApprovalError::MergeFailed(error));
                    }
                };
            work.changeset_id = changeset_id.as_ref().map(|id| id.as_str().to_string());
            let settled = store.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                set_meta_state(&tx, &mut work, TaskState::Done, now)?;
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
                set_meta_state(&tx, &mut work, TaskState::Failed, now)?;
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

/// Re-exported helper for handlers that need the current company worker
/// profile (e.g. diagnostics/tests).
#[allow(dead_code)]
pub(crate) fn worker_profile(
    store: &WorkStore,
    settings: &windagent_setting_api::HostSettings,
    employee_id: &EmployeeId,
    kind: TaskKind,
) -> Result<CompanyWorkerProfile, String> {
    worker_profile_for(store, settings, employee_id, kind, None)
}

#[allow(dead_code)]
pub(crate) fn agent_name(employee: &windagent_company_api::EmployeeProfile) -> String {
    agent_for_employee(employee)
}

#[allow(dead_code)]
pub(crate) fn context_for_task(
    state: &crate::sessions::Sessions,
    meta: &CompanyTaskMeta,
    settings: &windagent_setting_api::HostSettings,
) -> Option<windagent_agent::CompanyContext> {
    company_context_for_task(state, meta, settings)
}

#[allow(dead_code)]
pub(crate) fn prompt_for_worker(
    meta: &CompanyTaskMeta,
    employee: &windagent_company_api::EmployeeProfile,
    departments: &[windagent_company_api::Department],
) -> String {
    prompt_for_task(meta, employee, departments, "")
}

#[allow(dead_code)]
pub(crate) fn kind_to_orch(kind: TaskKind) -> OrchTaskKind {
    task_kind_to_orch(kind)
}
