//! M3b capability group handlers (`schedule/*`, `run/*`,
//! `approvals/*`, `background/set_enabled`, `manager/summary`, `acp/*`).
//!
//! Phase H1 implements `schedule/*` and `run/*` at store level on the
//! scheduler; phase H2 executes runs through the background executor and
//! owns `approvals/list|decide` and `manager/summary`. `acp/*` keeps its
//! H0 stub defaults until phase H3. `background/set_enabled` flips only
//! `HostSettings.background.enabled`.

use crate::models::validate_model;
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ACP_AGENTS_LIST, ACP_AGENTS_PROBE, ACP_REGISTRY, APPROVALS_DECIDE, APPROVALS_LIST,
    AcpAgentsListParams, AcpAgentsListResult, AcpAgentsProbeParams, AcpAgentsProbeResult,
    AcpRegistryParams, AcpRegistryResult, ApprovalEntry, ApprovalsDecideParams,
    ApprovalsDecideResult, ApprovalsListParams, ApprovalsListResult, BACKGROUND_SET_ENABLED,
    BackgroundSetEnabledParams, BackgroundSetEnabledResult, ErrorCode, MANAGER_SUMMARY,
    ManagerSummaryParams, ManagerSummaryResult, RUN_CANCEL, RUN_GET, RUN_LIST, RUN_RETRY, RpcError,
    RunApprovalDecision, RunCancelParams, RunCancelResult, RunGetParams, RunGetResult,
    RunIsolation, RunListParams, RunListResult, RunRetryParams, RunRetryResult, RunState,
    SCHEDULE_LIST, SCHEDULE_PAUSE, SCHEDULE_REMOVE, SCHEDULE_RUN_NOW, SCHEDULE_UPSERT,
    ScheduleListParams, ScheduleListResult, SchedulePauseParams, SchedulePauseResult,
    ScheduleRemoveParams, ScheduleRemoveResult, ScheduleRunNowParams, ScheduleRunNowResult,
    ScheduleUpsertParams, ScheduleUpsertResult, TaskState, WORKTREE_CLEANUP_APPLY,
    WORKTREE_CLEANUP_PREVIEW, WORKTREE_LIST, WorktreeCleanupApplyParams,
    WorktreeCleanupPreviewParams, WorktreeListParams,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::orchestration::approvals;
use crate::orchestration::events::flush_orch_updates;
use crate::rpc::Router;
use crate::scheduler::SchedulerError;

fn scheduler_error(error: SchedulerError) -> ErrorCode {
    match error {
        SchedulerError::NotFound => ErrorCode::NotFound,
        SchedulerError::InvalidParams(_) => ErrorCode::InvalidParams,
        SchedulerError::Conflict { run_id, state } => ErrorCode::RunStateConflict { run_id, state },
        SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => ErrorCode::Internal,
    }
}

fn detailed_error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    let mut error = RpcError::from_code(code);
    error.message = message.into();
    error
}

pub(crate) fn register_schedules(router: &mut Router) {
    router.register(SCHEDULE_LIST, "schedules", |ctx, params| {
        Box::pin(schedule_list(ctx, params))
    });
    router.register(SCHEDULE_UPSERT, "schedules", |ctx, params| {
        Box::pin(schedule_upsert(ctx, params))
    });
    router.register(SCHEDULE_REMOVE, "schedules", |ctx, params| {
        Box::pin(schedule_remove(ctx, params))
    });
    router.register(SCHEDULE_RUN_NOW, "schedules", |ctx, params| {
        Box::pin(schedule_run_now(ctx, params))
    });
    router.register(SCHEDULE_PAUSE, "schedules", |ctx, params| {
        Box::pin(schedule_pause(ctx, params))
    });
}

pub(crate) fn register_runs(router: &mut Router) {
    router.register(RUN_LIST, "runs", |ctx, params| {
        Box::pin(run_list(ctx, params))
    });
    router.register(RUN_GET, "runs", |ctx, params| {
        Box::pin(run_get(ctx, params))
    });
    router.register(RUN_CANCEL, "runs", |ctx, params| {
        Box::pin(run_cancel(ctx, params))
    });
    router.register(RUN_RETRY, "runs", |ctx, params| {
        Box::pin(run_retry(ctx, params))
    });
    router.register(APPROVALS_LIST, "runs", |ctx, params| {
        Box::pin(approvals_list(ctx, params))
    });
    router.register_detailed(APPROVALS_DECIDE, "runs", |ctx, params| {
        Box::pin(approvals_decide(ctx, params))
    });
    router.register(BACKGROUND_SET_ENABLED, "runs", |ctx, params| {
        Box::pin(background_set_enabled(ctx, params))
    });
    router.register(MANAGER_SUMMARY, "runs", |ctx, params| {
        Box::pin(manager_summary(ctx, params))
    });
    router.register(WORKTREE_LIST, "runs", |ctx, params| {
        Box::pin(worktree_list(ctx, params))
    });
    router.register(WORKTREE_CLEANUP_PREVIEW, "runs", |ctx, params| {
        Box::pin(worktree_cleanup_preview(ctx, params))
    });
    router.register(WORKTREE_CLEANUP_APPLY, "runs", |ctx, params| {
        Box::pin(worktree_cleanup_apply(ctx, params))
    });
}

async fn worktree_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeListParams = parse(params)?;
    let result = crate::worktree_cleanup::list_worktrees(ctx.state(), params).await?;
    to_value(result)
}

async fn worktree_cleanup_preview(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeCleanupPreviewParams = parse(params)?;
    let result = crate::worktree_cleanup::preview_cleanup(ctx.state(), params).await?;
    to_value(result)
}

async fn worktree_cleanup_apply(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeCleanupApplyParams = parse(params)?;
    let result = crate::worktree_cleanup::apply_cleanup(ctx.state(), params).await?;
    to_value(result)
}

pub(crate) fn register_acp(router: &mut Router) {
    router.register(ACP_REGISTRY, "acp", |ctx, params| {
        Box::pin(acp_registry(ctx, params))
    });
    router.register(ACP_AGENTS_LIST, "acp", |ctx, params| {
        Box::pin(acp_agents_list(ctx, params))
    });
    router.register(ACP_AGENTS_PROBE, "acp", |ctx, params| {
        Box::pin(acp_agents_probe(ctx, params))
    });
}

async fn schedule_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleListParams = parse(params)?;
    let schedules = ctx
        .state()
        .scheduler
        .list_schedules(params.workspace_id.as_ref())
        .map_err(scheduler_error)?;
    to_value(ScheduleListResult { schedules })
}

async fn schedule_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleUpsertParams = parse(params)?;
    let state = ctx.state();
    let schedule = &params.schedule;
    // Pure trigger/ceiling validation first (invalid_params), then the
    // workspace/model/delegation checks (DES-G5-313 error table).
    crate::scheduler::validate_schedule_input(schedule).map_err(scheduler_error)?;
    if state.record(&schedule.workspace_id).is_none() {
        return Err(ErrorCode::NotFound);
    }
    if let Some(model_ref) = &schedule.model_ref {
        validate_model(state, model_ref).await?;
    }
    // H3 delegation gate (DES-G5-315, SEC-G5-106): a schedule may only
    // delegate to ACP agents with a durable probe success for their current
    // resolution (and a still-matching declaration pin).
    if !schedule.delegate_agents.is_empty() {
        // Lock first, snapshot inside it, gate and pin on that same
        // snapshot: a settings update landing between two snapshots must
        // never get a pin for a configuration the gate never approved.
        let _guard = state.settings_lock.lock().await;
        let settings = state.settings_snapshot();
        state
            .acp
            .delegate_gate(&settings, &schedule.delegate_agents)?;
        let mut next_settings = settings;
        if state
            .acp
            .ensure_declaration_pins(&mut next_settings, &schedule.delegate_agents)
        {
            crate::base::settings::save_settings(&state.profile_root, &next_settings)
                .map_err(|_| ErrorCode::Internal)?;
            if let Ok(mut slot) = state.settings.write() {
                *slot = next_settings;
            }
        }
    }
    let saved = state
        .scheduler
        .upsert_schedule(params.schedule)
        .map_err(scheduler_error)?;
    to_value(ScheduleUpsertResult { schedule: saved })
}

async fn schedule_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleRemoveParams = parse(params)?;
    let _mutation = ctx.state().run_mutation_lock.lock().await;
    ctx.state()
        .scheduler
        .remove_schedule(&params.schedule_id)
        .map_err(scheduler_error)?;
    to_value(ScheduleRemoveResult {
        schedule_id: params.schedule_id,
    })
}

async fn schedule_run_now(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleRunNowParams = parse(params)?;
    let run_id = ctx
        .state()
        .scheduler
        .run_now(&params.schedule_id)
        .map_err(scheduler_error)?;
    ctx.state().drive_scheduler_tick();
    to_value(ScheduleRunNowResult {
        run_id,
        state: windagent_protocol::v3::RunState::Queued,
    })
}

async fn schedule_pause(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SchedulePauseParams = parse(params)?;
    ctx.state()
        .scheduler
        .set_paused(&params.schedule_id, params.paused)
        .map_err(scheduler_error)?;
    to_value(SchedulePauseResult {
        schedule_id: params.schedule_id,
        paused: params.paused,
    })
}

async fn run_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunListParams = parse(params)?;
    // Same default/clamp as session/list; state filtering is validated by
    // DTO parsing (unknown state values are invalid_params).
    let limit = params
        .limit
        .map(|value| value.get())
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let runs = ctx
        .state()
        .scheduler
        .list_runs(
            params.schedule_id.as_ref(),
            params.workspace_id.as_ref(),
            params.state,
            limit,
        )
        .map_err(scheduler_error)?
        .iter()
        .map(crate::work::runs::RunRow::to_summary)
        .collect();
    to_value(RunListResult { runs })
}

async fn run_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunGetParams = parse(params)?;
    let state = ctx.state();
    let mut run = state
        .scheduler
        .run_detail(&params.run_id)
        .map_err(scheduler_error)?;
    run.leftover_worktrees = state
        .scheduler
        .list_worktrees()
        .map_err(scheduler_error)?
        .iter()
        .filter(|row| {
            row.state == windagent_protocol::v3::WorktreeState::Leftover
                || (row.run_id.as_ref() == Some(&params.run_id)
                    && run.merge_state == windagent_protocol::v3::MergeState::Conflict
                    && row.state == windagent_protocol::v3::WorktreeState::Ready)
        })
        .map(crate::work::worktrees::WorktreeRow::to_dto)
        .collect();
    to_value(RunGetResult { run })
}

async fn run_cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunCancelParams = parse(params)?;
    let host = ctx.state();
    let _mutation = host.run_mutation_lock.lock().await;
    let row = host
        .scheduler
        .run_row(&params.run_id)
        .map_err(scheduler_error)?;
    let state = host
        .scheduler
        .cancel_run(&params.run_id)
        .map_err(scheduler_error)?;
    if row.state == RunState::NeedsApproval {
        let _ = crate::scheduler::executor::discard_run_worktree(host, &row).await;
        crate::scheduler::executor::emit_approvals_changed(host).await;
    }
    to_value(RunCancelResult {
        run_id: params.run_id,
        state,
    })
}

fn run_conflict(row: &crate::work::runs::RunRow) -> ErrorCode {
    ErrorCode::RunStateConflict {
        run_id: row.id.as_str().to_string(),
        state: row.state,
    }
}

/// Call with run_mutation_lock held and a freshly validated run row.
async fn rollback_attempt(
    host: &Arc<crate::state::HostState>,
    row: &crate::work::runs::RunRow,
) -> Result<(), ErrorCode> {
    use crate::scheduler::executor::{discard_run_worktree, restore_shared_checkpoint};
    let result = match row.isolation {
        RunIsolation::Worktree => discard_run_worktree(host, row).await,
        RunIsolation::Shared => {
            let workspace = host.ensure_workspace(&row.workspace_id).await?;
            let _execution = workspace
                .execution_lock
                .try_write()
                .map_err(|_| run_conflict(row))?;
            let running = host
                .scheduler
                .list_runs(None, Some(&row.workspace_id), Some(RunState::Running), 1)
                .map_err(scheduler_error)?;
            if !running.is_empty() {
                return Err(run_conflict(row));
            }
            restore_shared_checkpoint(host, row).await
        }
    };
    result.map_err(|error| {
        host.log.log(
            "background_rollback_failed",
            serde_json::json!({ "run_id": row.id.as_str(), "error": error }),
        );
        run_conflict(row)
    })
}

async fn run_retry(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunRetryParams = parse(params)?;
    let host = ctx.state();
    let _mutation = host.run_mutation_lock.lock().await;
    // Fresh attempt, not a resume (DES-G5-306): discard the old worktree or
    // restore the shared workspace to the previous attempt's checkpoint.
    let row = host
        .scheduler
        .run_row(&params.run_id)
        .map_err(scheduler_error)?;
    if !matches!(row.state, RunState::Failed | RunState::Interrupted) {
        return Err(run_conflict(&row));
    }
    rollback_attempt(host, &row).await?;
    let state = host
        .scheduler
        .retry_run(&params.run_id)
        .map_err(scheduler_error)?;
    host.drive_scheduler_tick();
    to_value(RunRetryResult {
        run_id: params.run_id,
        state,
    })
}

async fn approvals_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ApprovalsListParams = parse(params)?;
    let host = ctx.state();
    let rows = host
        .scheduler
        .list_runs(
            None,
            params.workspace_id.as_ref(),
            Some(RunState::NeedsApproval),
            1000,
        )
        .map_err(scheduler_error)?;
    let mut approvals: Vec<ApprovalEntry> = rows
        .iter()
        .filter_map(|row| {
            let pending = row.pending_approval.as_ref()?;
            Some(ApprovalEntry {
                run_id: row.id.clone(),
                session_id: row.session_id.clone(),
                schedule_id: Some(row.schedule_id.clone()),
                category: pending.category,
                reason: pending.reason.clone(),
                details: pending.details.clone(),
                action_key: pending.action_key.clone(),
                since_at_ms: windagent_protocol::v3::SafeU64::saturating(
                    u64::try_from(row.started_at_ms.unwrap_or(row.due_at_ms).max(0))
                        .unwrap_or(u64::MAX),
                ),
                dispatch_id: None,
                task_id: None,
                review_of: None,
                requested_by: None,
            })
        })
        .collect();
    if !host.company_migration_applied() {
        approvals.extend(
            host.work
                .list_company_approvals(params.workspace_id.as_ref())
                .map_err(|error| {
                    scheduler_error(crate::scheduler::SchedulerError::Internal(
                        error.to_string(),
                    ))
                })?,
        );
    }
    approvals.extend(
        approvals::list_pending_for_inbox(host, params.workspace_id.as_ref())
            .map_err(|_| ErrorCode::Internal)?,
    );
    to_value(ApprovalsListResult { approvals })
}

async fn approvals_decide(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: ApprovalsDecideParams = parse(params).map_err(RpcError::from_code)?;
    let host = ctx.state();
    let _mutation = host.run_mutation_lock.lock().await;
    // Unified storage: company review approvals live in orch_approvals
    // (kind='company_review') once the one-way migration has been applied.
    let unified = host
        .work
        .with_conn(|conn| {
            crate::work::orchestration::fetch_company_review_approval_by_action_key(
                conn,
                &params.action_key,
            )
        })
        .map_err(|error| {
            RpcError::from_code(scheduler_error(crate::scheduler::SchedulerError::Internal(
                error.to_string(),
            )))
        })?;
    if let Some(row) = unified {
        if !host.company_core_enabled() {
            return Err(detailed_error(
                ErrorCode::LifecycleConflict,
                format!(
                    "company review approval {} không thể quyết định khi company.orchestration_core đang tắt (rollback đang chờ hoặc migration chưa active); hãy khôi phục backup và khởi động lại host",
                    params.action_key
                ),
            ));
        }
        if row.state != "pending" {
            return Err(detailed_error(
                ErrorCode::AnswerConflict,
                format!("approval already {}", row.state),
            ));
        }
        let entry = approvals::approval_entry_from_row(&row);
        return decide_company_approval_unified(host, &params, &entry)
            .await
            .map_err(RpcError::from_code);
    }
    // Legacy path before migration: company_approvals table is still the
    // source of truth. Once migrated, the old snapshot is ignored.
    if !host.company_migration_applied() {
        let company_approval =
            host.work
                .get_company_approval(&params.action_key)
                .map_err(|error| {
                    RpcError::from_code(scheduler_error(
                        crate::scheduler::SchedulerError::Internal(error.to_string()),
                    ))
                })?;
        if let Some(entry) = company_approval {
            return decide_company_approval_legacy(host, &params, &entry)
                .await
                .map_err(RpcError::from_code);
        }
    }
    let now = windagent_protocol::v3::SafeU64::new(
        u64::try_from(windagent_store::eventlog::now_ms().max(0)).unwrap_or(0),
    );
    if let Some(result) = approvals::human_decide(host, &params, now)
        .await
        .map_err(|error| detailed_error(*error.code, error.message))?
    {
        flush_orch_updates(host).await;
        return to_value(result).map_err(RpcError::from_code);
    }
    let row = host
        .scheduler
        .run_row(&params.run_id)
        .map_err(|error| RpcError::from_code(scheduler_error(error)))?;
    if row.state != RunState::NeedsApproval || row.pending_approval.is_none() {
        return Err(RpcError::from_code(ErrorCode::RunStateConflict {
            run_id: params.run_id.as_str().to_string(),
            state: row.state,
        }));
    }
    let pending = row.pending_approval.clone().expect("checked above");
    if pending.action_key != params.action_key {
        // Stale decision: never approve a different action than the one
        // the run stopped on (SEC-G5-102).
        return Err(RpcError::from_code(ErrorCode::RunStateConflict {
            run_id: params.run_id.as_str().to_string(),
            state: row.state,
        }));
    }
    let comment = params
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let record_decision = |host: &Arc<crate::state::HostState>, decision: &str| {
        if let Some(comment) = &comment {
            host.log.log(
                "run_approval_decided",
                serde_json::json!({
                    "run_id": params.run_id.as_str(),
                    "action_key": params.action_key,
                    "decision": decision,
                    "comment": comment,
                }),
            );
        }
    };
    match params.decision {
        RunApprovalDecision::Deny => {
            let state = host
                .scheduler
                .cancel_run(&params.run_id)
                .map_err(|error| RpcError::from_code(scheduler_error(error)))?;
            if row.isolation == RunIsolation::Worktree {
                let _ = crate::scheduler::executor::discard_run_worktree(host, &row).await;
            }
            if let (Some(comment), Some(session_id)) = (&comment, &row.session_id) {
                append_run_comment(host, session_id, comment).await;
                record_decision(host, "deny");
            }
            crate::scheduler::executor::emit_approvals_changed(host).await;
            to_value(ApprovalsDecideResult {
                run_id: params.run_id,
                state,
            })
            .map_err(RpcError::from_code)
        }
        RunApprovalDecision::Allow => {
            // Roll back the stopped attempt before the fresh one re-runs
            // the prompt: discard its worktree, or restore the shared
            // workspace to the attempt's start checkpoint (DES-G5-306).
            rollback_attempt(host, &row)
                .await
                .map_err(RpcError::from_code)?;
            match host
                .scheduler
                .decide_approval(&params.run_id, &params.action_key)
                .map_err(|error| RpcError::from_code(scheduler_error(error)))?
            {
                crate::work::runs::DecideOutcome::Approved => {
                    if let (Some(comment), Some(session_id)) = (&comment, &row.session_id) {
                        append_run_comment(host, session_id, comment).await;
                        record_decision(host, "allow");
                    }
                    crate::scheduler::executor::emit_approvals_changed(host).await;
                    host.drive_scheduler_tick();
                    to_value(ApprovalsDecideResult {
                        run_id: params.run_id,
                        state: RunState::Queued,
                    })
                    .map_err(RpcError::from_code)
                }
                crate::work::runs::DecideOutcome::Stale
                | crate::work::runs::DecideOutcome::NotPending => {
                    Err(RpcError::from_code(ErrorCode::RunStateConflict {
                        run_id: params.run_id.as_str().to_string(),
                        state: row.state,
                    }))
                }
                crate::work::runs::DecideOutcome::NotFound => {
                    Err(RpcError::from_code(ErrorCode::NotFound))
                }
            }
        }
    }
}

/// Decides a company review approval stored in the unified `orch_approvals`
/// table (`kind='company_review'`). The work task is parked in `review`;
/// allow merges its worktree and marks it Done, deny marks it Failed and
/// discards its worktree. The approval row keeps its decided history.
async fn decide_company_approval_unified(
    host: &Arc<crate::state::HostState>,
    params: &ApprovalsDecideParams,
    entry: &ApprovalEntry,
) -> Result<Value, ErrorCode> {
    let allow = matches!(params.decision, RunApprovalDecision::Allow);
    let comment = params
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match crate::scheduler::company_orch::decide_company_approval_core(host, entry, allow, comment)
        .await
    {
        Ok(state) => to_value(ApprovalsDecideResult {
            run_id: params.run_id.clone(),
            state,
        }),
        Err(crate::scheduler::company_orch::CompanyApprovalError::NotFound) => {
            Err(ErrorCode::NotFound)
        }
        Err(crate::scheduler::company_orch::CompanyApprovalError::AlreadyDecided(_)) => {
            Err(ErrorCode::AnswerConflict)
        }
        Err(crate::scheduler::company_orch::CompanyApprovalError::Conflict(state)) => {
            Err(ErrorCode::RunStateConflict {
                run_id: params.run_id.as_str().to_string(),
                state,
            })
        }
        Err(crate::scheduler::company_orch::CompanyApprovalError::MergeFailed(error)) => {
            host.log.log(
                "company_approval_merge_failed",
                serde_json::json!({
                    "action_key": params.action_key,
                    "error": error,
                }),
            );
            Err(ErrorCode::Internal)
        }
        Err(crate::scheduler::company_orch::CompanyApprovalError::Internal(_)) => {
            Err(ErrorCode::Internal)
        }
    }
}

/// Appends an approval comment to the run's session history, like a session
/// steer, without starting a model call. Older runs may have no session yet.
async fn append_run_comment(
    host: &Arc<crate::state::HostState>,
    session_id: &windagent_protocol::v3::SessionId,
    comment: &str,
) {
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

/// Legacy path (before migration): decides an owner escalation approval from
/// the old `company_approvals` table. Allow merges the parked worktree and
/// marks the work Done, deny marks it Failed and discards the worktree; the
/// old row is deleted in both cases.
async fn decide_company_approval_legacy(
    host: &Arc<crate::state::HostState>,
    params: &ApprovalsDecideParams,
    entry: &ApprovalEntry,
) -> Result<Value, ErrorCode> {
    let work_id = entry.review_of.clone().ok_or(ErrorCode::Internal)?;
    let work = host
        .scheduler
        .company_get_task(&work_id)
        .map_err(scheduler_error)?
        .ok_or(ErrorCode::NotFound)?;
    if work.state != TaskState::Review {
        let state = match work.state {
            TaskState::Done => RunState::Done,
            TaskState::Failed => RunState::Failed,
            TaskState::Ready | TaskState::Claimed | TaskState::InProgress => RunState::Queued,
            _ => RunState::Failed,
        };
        return Err(ErrorCode::RunStateConflict {
            run_id: params.run_id.as_str().to_string(),
            state,
        });
    }
    let store = &host.work;
    match params.decision {
        RunApprovalDecision::Allow => {
            let changeset_id =
                match crate::scheduler::executor::merge_escalated_worktree(host, &work).await {
                    Ok(changeset_id) => changeset_id,
                    Err(error) => {
                        let _ = host.scheduler.company_settle_reviewed_task(
                            &work.id,
                            TaskState::Failed,
                            None,
                            None,
                        );
                        let _ = store.delete_company_approval(&params.action_key);
                        crate::scheduler::executor::emit_approvals_changed(host).await;
                        host.log.log(
                            "company_approval_merge_failed",
                            serde_json::json!({
                                "action_key": params.action_key,
                                "work_task_id": work.id.as_str(),
                                "error": error,
                            }),
                        );
                        return Err(ErrorCode::Internal);
                    }
                };
            let settled = host
                .scheduler
                .company_settle_reviewed_task(
                    &work.id,
                    TaskState::Done,
                    changeset_id.as_ref().map(|id| id.as_str()),
                    None,
                )
                .map_err(scheduler_error)?;
            if !settled {
                return Err(ErrorCode::RunStateConflict {
                    run_id: params.run_id.as_str().to_string(),
                    state: RunState::Done,
                });
            }
            if let Some(worktree_id) = &work.worktree_id {
                let _ = crate::scheduler::executor::discard_worktree_by_id(host, worktree_id).await;
            }
            store
                .delete_company_approval(&params.action_key)
                .map_err(|error| {
                    scheduler_error(crate::scheduler::SchedulerError::Internal(
                        error.to_string(),
                    ))
                })?;
            crate::scheduler::executor::emit_approvals_changed(host).await;
            host.log.log(
                "company_approval_decided",
                serde_json::json!({
                    "action_key": params.action_key,
                    "decision": "allowed",
                    "comment": params.comment.as_deref().map(str::trim).filter(|text| !text.is_empty()),
                }),
            );
            to_value(ApprovalsDecideResult {
                run_id: params.run_id.clone(),
                state: RunState::Done,
            })
        }
        RunApprovalDecision::Deny => {
            let settled = host
                .scheduler
                .company_settle_reviewed_task(&work.id, TaskState::Failed, None, None)
                .map_err(scheduler_error)?;
            if !settled {
                return Err(ErrorCode::RunStateConflict {
                    run_id: params.run_id.as_str().to_string(),
                    state: RunState::Failed,
                });
            }
            if let Some(worktree_id) = &work.worktree_id {
                let _ = crate::scheduler::executor::discard_worktree_by_id(host, worktree_id).await;
            }
            store
                .delete_company_approval(&params.action_key)
                .map_err(|error| {
                    scheduler_error(crate::scheduler::SchedulerError::Internal(
                        error.to_string(),
                    ))
                })?;
            crate::scheduler::executor::emit_approvals_changed(host).await;
            host.log.log(
                "company_approval_decided",
                serde_json::json!({
                    "action_key": params.action_key,
                    "decision": "denied",
                    "comment": params.comment.as_deref().map(str::trim).filter(|text| !text.is_empty()),
                }),
            );
            to_value(ApprovalsDecideResult {
                run_id: params.run_id.clone(),
                state: RunState::Failed,
            })
        }
    }
}

/// Narrow global background switch: flips only `background.enabled` so the
/// tray never rewrites the whole `HostSettings` blob (DES-G5-313/316).
async fn background_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BackgroundSetEnabledParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;
    let mut next_settings = state.settings_snapshot();
    next_settings
        .background
        .get_or_insert_with(Default::default)
        .enabled = params.enabled;
    crate::settings_check::validate_settings(&next_settings)
        .map_err(|_| ErrorCode::InvalidParams)?;
    crate::base::settings::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }
    if params.enabled {
        state.drive_scheduler_tick();
    }
    to_value(BackgroundSetEnabledResult {
        enabled: params.enabled,
    })
}

async fn manager_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ManagerSummaryParams = parse(params)?;
    let host = ctx.state();
    let counts: BTreeMap<RunState, windagent_protocol::v3::SafeU64> = host
        .scheduler
        .count_runs_by_state()
        .map_err(scheduler_error)?
        .into_iter()
        .map(|(state, count)| (state, windagent_protocol::v3::SafeU64::saturating(count)))
        .collect();
    let background_budget = host
        .gateway
        .budget_status()
        .into_iter()
        .find(|budget| budget.scope == windagent_protocol::v3::BudgetScope::Background);
    let next_due_at_ms = host
        .scheduler
        .next_due_at_ms()
        .map_err(scheduler_error)?
        .map(|value| {
            windagent_protocol::v3::SafeU64::saturating(
                u64::try_from(value.max(0)).unwrap_or(u64::MAX),
            )
        });
    to_value(ManagerSummaryResult {
        counts_by_state: counts,
        background_budget,
        next_due_at_ms,
    })
}

async fn acp_registry(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AcpRegistryParams = parse(params)?;
    let (agents, fetched_at_ms, stale) = ctx
        .state()
        .acp
        .registry(params.force_refresh.unwrap_or(false))
        .await?;
    to_value(AcpRegistryResult {
        agents,
        fetched_at_ms: fetched_at_ms.map(windagent_protocol::v3::SafeU64::new),
        stale,
    })
}

async fn acp_agents_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AcpAgentsListParams = parse(params)?;
    let state = ctx.state();
    // Registry entries join the merge when available (fresh fetch or
    // cache); without either, presets and user configs still list.
    let registry_agents = match state.acp.registry(false).await {
        Ok((agents, _, _)) => agents,
        Err(_) => state.acp.cached_registry_agents(),
    };
    let agents = state
        .acp
        .merged_agent_infos(&state.settings_snapshot(), &registry_agents);
    to_value(AcpAgentsListResult { agents })
}

async fn acp_agents_probe(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AcpAgentsProbeParams = parse(params)?;
    let state = ctx.state();
    let result = state
        .acp
        .probe_agent(&params.agent_id, &state.settings_snapshot())
        .await;
    to_value::<AcpAgentsProbeResult>(result)
}
