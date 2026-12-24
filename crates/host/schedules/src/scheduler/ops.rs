//! What the owner does to schedules, background runs and their questions.

use std::sync::Arc;

use serde_json::json;
use windagent_clock::now_ms;
use windagent_orchestration::store::fetch_company_review_approval_by_action_key;
use windagent_run::{DecideOutcome, RunRow, WorktreeRow};
use windagent_run_api::{
    ApprovalEntry, ApprovalsDecideParams, MergeState, RunApprovalDecision, RunDetail, RunIsolation,
};
use windagent_schedule_api::Schedule;
use windagent_scm_api::WorktreeState;
use windagent_types::{
    ErrorCode, Failure, RunId, RunState, SafeU64, ScheduleId, SessionId, WorkspaceId,
};

use super::company_orch::{CompanyApprovalError, decide_company_approval};
use super::executor::restore_shared_checkpoint;
use super::{SchedulerError, Schedules};
use windagent_host_base::base::settings::save_settings;
use windagent_host_base::models::validate_model;
use windagent_host_machines::vm::Machines;
use windagent_host_orchestration::orchestration::approvals;
use windagent_host_orchestration::orchestration::events::flush_orch_updates;
use windagent_host_orchestration::runs::approvals::emit_approvals_changed;
use windagent_host_orchestration::runs::worktrees::discard_run_worktree;

/// How many waiting runs the approval list reads at most.
const MAX_WAITING: usize = 1000;

fn conflict(row: &RunRow) -> Failure {
    ErrorCode::RunStateConflict {
        run_id: row.id.as_str().to_string(),
        state: row.state,
    }
    .into()
}

fn known<T>(result: Result<T, impl Into<SchedulerError>>) -> Result<T, Failure> {
    result.map_err(|error| error.into().into())
}

pub async fn put_schedule(state: &Arc<Schedules>, schedule: Schedule) -> Result<Schedule, Failure> {
    // What the schedule says about itself first, then what it refers to
    // (DES-G5-313).
    known(windagent_schedule::validate(&schedule))?;
    if state.record(&schedule.workspace_id).is_none() {
        return Err(ErrorCode::NotFound.into());
    }
    if let Some(model_ref) = &schedule.model_ref {
        validate_model(state, model_ref).await?;
    }
    if !schedule.delegate_agents.is_empty() {
        allow_delegates(state, &schedule.delegate_agents).await?;
    }
    known(state.scheduler.schedules.upsert(schedule))
}

/// A schedule may only delegate to agents that were probed as they are now
/// (DES-G5-315, SEC-G5-106); their declarations are pinned.
async fn allow_delegates(state: &Schedules, agents: &[String]) -> Result<(), Failure> {
    // One snapshot under the lock: a change of settings in between must never
    // get a pin for something the gate did not see.
    let _guard = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    state.acp.delegate_gate(&settings, agents)?;
    if state.acp.ensure_declaration_pins(&mut settings, agents) {
        save_settings(&state.profile_root, &settings).map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = settings;
        }
    }
    Ok(())
}

pub async fn remove_schedule(state: &Schedules, id: &ScheduleId) -> Result<(), Failure> {
    let _mutation = state.run_mutation_lock.lock().await;
    known(state.scheduler.schedules.remove(id))
}

pub fn run_schedule_now(state: &Arc<Schedules>, id: &ScheduleId) -> Result<RunId, Failure> {
    let run_id = known(state.scheduler.schedules.run_now(id))?;
    state.drive_scheduler_tick();
    Ok(run_id)
}

/// Turns all background work on or off, and no other setting (DES-G5-316).
pub async fn enable_background(state: &Arc<Schedules>, enabled: bool) -> Result<(), Failure> {
    let _guard = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    settings
        .background
        .get_or_insert_with(Default::default)
        .enabled = enabled;
    windagent_host_base::settings_check::validate_settings(&settings)
        .map_err(|_| ErrorCode::InvalidParams)?;
    save_settings(&state.profile_root, &settings).map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings;
    }
    if enabled {
        state.drive_scheduler_tick();
    }
    Ok(())
}

/// A run and the worktrees left behind that its reader can still act on.
pub fn run_detail(state: &Schedules, id: &RunId) -> Result<RunDetail, Failure> {
    let mut run = known(state.scheduler.run_detail(id))?;
    let worktrees = known(state.scheduler.store().runs().list_worktrees())?;
    run.leftover_worktrees = worktrees
        .iter()
        .filter(|row| {
            row.state == WorktreeState::Leftover
                || (row.run_id.as_ref() == Some(id)
                    && run.merge_state == MergeState::Conflict
                    && row.state == WorktreeState::Ready)
        })
        .map(WorktreeRow::to_dto)
        .collect();
    Ok(run)
}

pub async fn cancel_run(state: &Arc<Schedules>, id: &RunId) -> Result<RunState, Failure> {
    let _mutation = state.run_mutation_lock.lock().await;
    let row = known(state.scheduler.run_row(id))?;
    let cancelled = known(state.scheduler.cancel_run(id))?;
    if row.state == RunState::NeedsApproval {
        let _ = discard_run_worktree(state, &row).await;
        emit_approvals_changed(state).await;
    }
    Ok(cancelled)
}

/// A fresh attempt, not a resume (DES-G5-306): what the last one did is undone
/// first.
pub async fn retry_run(state: &Arc<Schedules>, id: &RunId) -> Result<RunState, Failure> {
    let _mutation = state.run_mutation_lock.lock().await;
    let row = known(state.scheduler.run_row(id))?;
    if !matches!(row.state, RunState::Failed | RunState::Interrupted) {
        return Err(conflict(&row));
    }
    rollback_attempt(state, &row).await?;
    let retried = known(state.scheduler.retry_run(id))?;
    state.drive_scheduler_tick();
    Ok(retried)
}

/// Call with run_mutation_lock held and a freshly validated run row.
async fn rollback_attempt(host: &Schedules, row: &windagent_run::RunRow) -> Result<(), Failure> {
    let result = match row.isolation {
        RunIsolation::Worktree => discard_run_worktree(host, row).await,
        RunIsolation::Shared => {
            let workspace = host.ensure_workspace(&row.workspace_id).await?;
            let _execution = workspace
                .execution_lock
                .try_write()
                .map_err(|_| conflict(row))?;
            let running = host
                .scheduler
                .list_runs(None, Some(&row.workspace_id), Some(RunState::Running), 1)
                .map_err(SchedulerError::from)?;
            if !running.is_empty() {
                return Err(conflict(row));
            }
            restore_shared_checkpoint(host, row).await
        }
    };
    result.map_err(|error| {
        host.log.log(
            "background_rollback_failed",
            serde_json::json!({ "run_id": row.id.as_str(), "error": error }),
        );
        conflict(row)
    })
}

/// The questions of background runs, then those of workers.
pub fn waiting_approvals(
    state: &Schedules,
    workspace_id: Option<&WorkspaceId>,
) -> Result<Vec<ApprovalEntry>, Failure> {
    let rows = known(state.scheduler.list_runs(
        None,
        workspace_id,
        Some(RunState::NeedsApproval),
        MAX_WAITING,
    ))?;
    let mut waiting: Vec<ApprovalEntry> = rows.iter().filter_map(question).collect();
    waiting.extend(
        approvals::list_pending_for_inbox(state, workspace_id).map_err(|_| ErrorCode::Internal)?,
    );
    Ok(waiting)
}

fn question(row: &RunRow) -> Option<ApprovalEntry> {
    let pending = row.pending_approval.as_ref()?;
    let since = row.started_at_ms.unwrap_or(row.due_at_ms).max(0);
    Some(ApprovalEntry {
        run_id: row.id.clone(),
        session_id: row.session_id.clone(),
        schedule_id: Some(row.schedule_id.clone()),
        category: pending.category,
        reason: pending.reason.clone(),
        details: pending.details.clone(),
        action_key: pending.action_key.clone(),
        since_at_ms: SafeU64::saturating(u64::try_from(since).unwrap_or(u64::MAX)),
        dispatch_id: None,
        task_id: None,
        review_of: None,
        requested_by: None,
    })
}

/// Answers a question of a company review, of a worker or of a background run,
/// whichever the action key belongs to, and tells what became of the run.
pub async fn decide_approval(
    state: &Arc<Schedules>,
    answer: &ApprovalsDecideParams,
) -> Result<RunState, Failure> {
    let _mutation = state.run_mutation_lock.lock().await;
    let review =
        known(state.work.with_conn(|conn| {
            fetch_company_review_approval_by_action_key(conn, &answer.action_key)
        }))?;
    if let Some(row) = review {
        if row.state != "pending" {
            let message = format!("approval already {}", row.state);
            return Err(Failure::new(ErrorCode::AnswerConflict, message));
        }
        let entry = approvals::approval_entry_from_row(&row);
        return decide_review(state, answer, &entry).await;
    }
    let now = SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0));
    if let Some(decided) = approvals::human_decide(state, answer, now).await? {
        flush_orch_updates(state).await;
        return Ok(decided.state);
    }
    decide_run(state, answer).await
}

async fn decide_run(
    state: &Arc<Schedules>,
    answer: &ApprovalsDecideParams,
) -> Result<RunState, Failure> {
    let run_id = &answer.run_id;
    let row = known(state.scheduler.run_row(run_id))?;
    // An old answer never approves another action than the one the run stopped
    // on (SEC-G5-102).
    let asked = row
        .pending_approval
        .as_ref()
        .is_some_and(|pending| pending.action_key == answer.action_key);
    if row.state != RunState::NeedsApproval || !asked {
        return Err(conflict(&row));
    }
    match answer.decision {
        RunApprovalDecision::Deny => {
            let cancelled = known(state.scheduler.cancel_run(run_id))?;
            if row.isolation == RunIsolation::Worktree {
                let _ = discard_run_worktree(state, &row).await;
            }
            pass_on_comment(state, &row, answer, "deny").await;
            emit_approvals_changed(state).await;
            Ok(cancelled)
        }
        RunApprovalDecision::Allow => {
            // The run starts over, so the stopped attempt is undone first
            // (DES-G5-306).
            rollback_attempt(state, &row).await?;
            match known(state.scheduler.decide_approval(run_id, &answer.action_key))? {
                DecideOutcome::Approved => {
                    pass_on_comment(state, &row, answer, "allow").await;
                    emit_approvals_changed(state).await;
                    state.drive_scheduler_tick();
                    Ok(RunState::Queued)
                }
                DecideOutcome::Stale | DecideOutcome::NotPending => Err(conflict(&row)),
                DecideOutcome::NotFound => Err(ErrorCode::NotFound.into()),
            }
        }
    }
}

fn comment(answer: &ApprovalsDecideParams) -> Option<&str> {
    let text = answer.comment.as_deref()?.trim();
    (!text.is_empty()).then_some(text)
}

async fn pass_on_comment(
    state: &Schedules,
    row: &RunRow,
    answer: &ApprovalsDecideParams,
    decision: &str,
) {
    let (Some(comment), Some(session_id)) = (comment(answer), &row.session_id) else {
        return;
    };
    append_comment(state, session_id, comment).await;
    state.log.log(
        "run_approval_decided",
        json!({
            "run_id": answer.run_id.as_str(),
            "action_key": answer.action_key,
            "decision": decision,
            "comment": comment,
        }),
    );
}

/// Appends an approval comment to the run's session history, like a session
/// steer, without starting a model call. Older runs may have no session yet.
async fn append_comment(host: &Machines, session_id: &SessionId, comment: &str) {
    let loaded = host.session(session_id).is_some();
    let Ok(actor) = host.ensure_session(session_id).await else {
        return;
    };
    let _ = actor
        .session
        .append_owner_comment(comment.to_string())
        .await;
    let _ = actor.index_now().await;
    if !loaded {
        actor.close_aborted().await;
        host.unregister_session(session_id);
    }
}

/// The task waits in review: yes merges its worktree and finishes it, no fails
/// it and discards the worktree. The approval keeps the decision.
async fn decide_review(
    state: &Arc<Schedules>,
    answer: &ApprovalsDecideParams,
    entry: &ApprovalEntry,
) -> Result<RunState, Failure> {
    let allow = answer.decision == RunApprovalDecision::Allow;
    let decided = decide_company_approval(state, entry, allow, comment(answer)).await;
    let error = match decided {
        Ok(run) => return Ok(run),
        Err(error) => error,
    };
    let code = match error {
        CompanyApprovalError::NotFound => ErrorCode::NotFound,
        CompanyApprovalError::AlreadyDecided(_) => ErrorCode::AnswerConflict,
        CompanyApprovalError::Conflict(state) => ErrorCode::RunStateConflict {
            run_id: answer.run_id.as_str().to_string(),
            state,
        },
        CompanyApprovalError::MergeFailed(error) => {
            state.log.log(
                "company_approval_merge_failed",
                json!({ "action_key": answer.action_key, "error": error }),
            );
            ErrorCode::Internal
        }
        CompanyApprovalError::Internal(_) => ErrorCode::Internal,
    };
    Err(code.into())
}
