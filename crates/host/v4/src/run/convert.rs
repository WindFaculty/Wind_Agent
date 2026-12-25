//! Chuyển kiểu nhóm `run` giữa kiểu lưu trữ và API v4 (lịch, việc nền, trigger, hộp chờ, insight).

use std::collections::BTreeMap;

use windagent_api_v4::ns::run as q;
use windagent_api_v4::ns::session::TokenUsage;
use windagent_api_v4::value::{ApprovalId, ChangeId, CheckpointId, InsightId, SafeU64};

use super::super::convert::{self, num, revision};
use super::super::{Result, error};
use windagent_host_orchestration::orchestration::approvals::background_approval_id;

fn checked_secs(ms: SafeU64, field: &str) -> Result<SafeU64> {
    if !ms.get().is_multiple_of(1000) {
        return Err(error::invalid(
            field,
            "Giá trị phải là bội số của 1000 mili giây.",
        ));
    }
    Ok(SafeU64::new(ms.get() / 1000))
}

fn secs_to_ms(secs: SafeU64) -> SafeU64 {
    SafeU64::new(secs.get().saturating_mul(1000))
}

fn schedule_trigger_v4(
    value: q::ScheduleTrigger,
) -> Result<windagent_schedule_api::ScheduleTrigger> {
    Ok(match value {
        q::ScheduleTrigger::At { at_ms } => windagent_schedule_api::ScheduleTrigger::At {
            at_ms: convert::domain_num(at_ms),
        },
        q::ScheduleTrigger::Every { every_ms } => {
            let secs = checked_secs(every_ms, "trigger.every_ms")?;
            if secs.get() < 60 {
                return Err(error::invalid(
                    "trigger.every_ms",
                    "Khoảng lặp phải ít nhất 60 giây.",
                ));
            }
            windagent_schedule_api::ScheduleTrigger::Every {
                every_seconds: convert::domain_num(secs),
            }
        }
        q::ScheduleTrigger::Cron { expr, timezone } => {
            windagent_schedule_api::ScheduleTrigger::Cron { expr, timezone }
        }
    })
}

fn trigger_v4(value: windagent_schedule_api::ScheduleTrigger) -> q::ScheduleTrigger {
    match value {
        windagent_schedule_api::ScheduleTrigger::At { at_ms } => {
            q::ScheduleTrigger::At { at_ms: num(at_ms) }
        }
        windagent_schedule_api::ScheduleTrigger::Every { every_seconds } => {
            q::ScheduleTrigger::Every {
                every_ms: secs_to_ms(num(every_seconds)),
            }
        }
        windagent_schedule_api::ScheduleTrigger::Cron { expr, timezone } => {
            q::ScheduleTrigger::Cron { expr, timezone }
        }
    }
}

fn v4_isolation(value: windagent_run_api::RunIsolation) -> q::RunIsolation {
    match value {
        windagent_run_api::RunIsolation::Shared => q::RunIsolation::Shared,
        windagent_run_api::RunIsolation::Worktree => q::RunIsolation::Worktree,
    }
}

fn domain_isolation(value: q::RunIsolation) -> windagent_run_api::RunIsolation {
    match value {
        q::RunIsolation::Shared => windagent_run_api::RunIsolation::Shared,
        q::RunIsolation::Worktree => windagent_run_api::RunIsolation::Worktree,
    }
}

fn v4_session_reuse(value: windagent_schedule_api::SessionReuse) -> q::SessionReuse {
    match value {
        windagent_schedule_api::SessionReuse::Fresh => q::SessionReuse::Fresh,
        windagent_schedule_api::SessionReuse::Pinned => q::SessionReuse::Pinned,
        windagent_schedule_api::SessionReuse::Thread => q::SessionReuse::Thread,
    }
}

fn domain_session_reuse(value: q::SessionReuse) -> windagent_schedule_api::SessionReuse {
    match value {
        q::SessionReuse::Fresh => windagent_schedule_api::SessionReuse::Fresh,
        q::SessionReuse::Pinned => windagent_schedule_api::SessionReuse::Pinned,
        q::SessionReuse::Thread => windagent_schedule_api::SessionReuse::Thread,
    }
}

fn max_runs_u32(value: SafeU64) -> u32 {
    u32::try_from(value.get()).unwrap_or(u32::MAX)
}

fn policy_v4(value: windagent_schedule_api::SchedulePolicy) -> q::SchedulePolicy {
    q::SchedulePolicy {
        max_runs_per_day: value.max_runs_per_day.map(max_runs_u32),
        cooldown_ms: value.cooldown_secs.map(|secs| secs_to_ms(num(secs))),
        expires_at_ms: value.expires_at_ms.map(num),
    }
}

fn policy_domain(
    value: Option<q::SchedulePolicy>,
) -> Result<windagent_schedule_api::SchedulePolicy> {
    let Some(value) = value else {
        return Ok(windagent_schedule_api::SchedulePolicy::default());
    };
    Ok(windagent_schedule_api::SchedulePolicy {
        max_runs_per_day: value
            .max_runs_per_day
            .map(|runs| convert::domain_num(SafeU64::new(u64::from(runs)))),
        cooldown_secs: value
            .cooldown_ms
            .map(|ms| checked_secs(ms, "policy.cooldown_ms"))
            .transpose()?
            .map(convert::domain_num),
        expires_at_ms: value.expires_at_ms.map(convert::domain_num),
    })
}

fn timeout_ms(value: Option<SafeU64>) -> Result<Option<windagent_types::SafeU64>> {
    Ok(value
        .map(|ms| checked_secs(ms, "per_run_timeout_ms"))
        .transpose()?
        .map(convert::domain_num))
}

/// Khung nhìn lịch của API; `revision` là băm của chính khung nhìn này (đặt 0 trước khi băm).
pub fn schedule_view(value: windagent_schedule_api::Schedule) -> Result<q::Schedule> {
    let id = value
        .id
        .ok_or_else(|| error::internal("schedule thiếu id"))?;
    let mut view = q::Schedule {
        schedule_id: id,
        name: value.name,
        enabled: value.enabled,
        paused: value.paused,
        trigger: trigger_v4(value.trigger),
        workspace_id: value.workspace_id,
        prompt: value.prompt,
        model_ref: value.model_ref.map(convert::model_ref),
        mode: convert::mode(value.mode),
        isolation: v4_isolation(value.isolation),
        delegate_agents: value.delegate_agents,
        mcp_servers: value.mcp_servers,
        per_run_max_turns: value
            .per_run_max_turns
            .map(|turns| u32::try_from(turns.get()).unwrap_or(u32::MAX)),
        per_run_max_tokens: value.per_run_max_tokens.map(num),
        per_run_timeout_ms: value.per_run_timeout_secs.map(|secs| secs_to_ms(num(secs))),
        policy: policy_v4(value.policy),
        session_reuse: v4_session_reuse(value.session_reuse),
        next_run_at_ms: value.next_run_at_ms.map(num),
        last_run_at_ms: value.last_run_at_ms.map(num),
        last_outcome: value.last_outcome.map(run_state),
        run_count: num(value.run_count),
        skipped_count: num(value.skipped_count),
        warnings: value.warnings,
        created_ms: num(value.created_at_ms),
        updated_ms: num(value.updated_at_ms),
        revision: SafeU64::new(0),
    };
    view.revision = revision(&view);
    Ok(view)
}

/// Chuyển đầu vào API sang lịch lưu trữ. Khi sửa, giữ `paused` và các trường công ty của bản cũ
/// vì biểu mẫu tạo/sửa lịch không có chúng.
pub fn schedule_input(
    params: q::ScheduleUpsertParams,
    existing: Option<&windagent_schedule_api::Schedule>,
) -> Result<windagent_schedule_api::Schedule> {
    let input = params.schedule;
    let id = input
        .schedule_id
        .map(|id| windagent_types::ScheduleId::from(id.0));
    Ok(windagent_schedule_api::Schedule {
        id,
        name: input.name,
        enabled: input.enabled,
        paused: existing.is_some_and(|old| old.paused),
        trigger: schedule_trigger_v4(input.trigger)?,
        workspace_id: input.workspace_id,
        prompt: input.prompt,
        model_ref: input.model_ref.map(convert::domain_model_ref),
        mode: input.mode.map(convert::domain_mode).unwrap_or_default(),
        isolation: input.isolation.map(domain_isolation).unwrap_or_default(),
        delegate_agents: input.delegate_agents,
        mcp_servers: input.mcp_servers,
        per_run_max_turns: input
            .per_run_max_turns
            .map(|turns| convert::domain_num(SafeU64::new(u64::from(turns)))),
        per_run_max_tokens: input.per_run_max_tokens.map(convert::domain_num),
        per_run_timeout_secs: timeout_ms(input.per_run_timeout_ms)?,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: SafeU64::new(0),
        skipped_count: SafeU64::new(0),
        created_at_ms: SafeU64::new(0),
        updated_at_ms: SafeU64::new(0),
        warnings: Vec::new(),
        employee_id: existing.and_then(|old| old.employee_id.clone()),
        task_kinds: existing
            .map(|old| old.task_kinds.clone())
            .unwrap_or_default(),
        policy: policy_domain(input.policy)?,
        session_reuse: input
            .session_reuse
            .map(domain_session_reuse)
            .unwrap_or_default(),
    })
}

pub fn run_state(value: windagent_types::RunState) -> q::RunState {
    match value {
        windagent_types::RunState::Queued => q::RunState::Queued,
        windagent_types::RunState::Running => q::RunState::Running,
        windagent_types::RunState::NeedsApproval => q::RunState::NeedsApproval,
        windagent_types::RunState::Done => q::RunState::Done,
        windagent_types::RunState::Failed => q::RunState::Failed,
        windagent_types::RunState::Cancelled => q::RunState::Cancelled,
        windagent_types::RunState::Interrupted => q::RunState::Interrupted,
    }
}

fn merge_state(value: windagent_run_api::MergeState) -> q::MergeState {
    match value {
        windagent_run_api::MergeState::None => q::MergeState::None,
        windagent_run_api::MergeState::PendingReview => q::MergeState::PendingReview,
        windagent_run_api::MergeState::Merged => q::MergeState::Merged,
        windagent_run_api::MergeState::Conflict => q::MergeState::Conflict,
        windagent_run_api::MergeState::Cleaned => q::MergeState::Cleaned,
    }
}

fn approval_for(
    run_id: &windagent_api_v4::value::RunId,
    pending: Option<&windagent_run_api::PendingApproval>,
) -> Option<ApprovalId> {
    pending.map(|pending| {
        ApprovalId::from(background_approval_id(
            run_id.as_str(),
            None,
            &pending.action_key,
        ))
    })
}

struct RunParts {
    run_id: windagent_api_v4::value::RunId,
    schedule_id: windagent_api_v4::value::ScheduleId,
    workspace_id: windagent_api_v4::value::WorkspaceId,
    state: windagent_types::RunState,
    due_at_ms: SafeU64,
    catch_up: bool,
    session_id: Option<windagent_api_v4::value::SessionId>,
    attempt: SafeU64,
    turns_used: SafeU64,
    tokens_used: SafeU64,
    spent_usd: String,
    merge_state: windagent_run_api::MergeState,
    approval_id: Option<ApprovalId>,
    stop_reason: Option<String>,
    error: Option<String>,
    started_at_ms: Option<SafeU64>,
    finished_at_ms: Option<SafeU64>,
}

fn build_run(parts: RunParts) -> q::Run {
    q::Run {
        run_id: parts.run_id,
        schedule_id: parts.schedule_id,
        workspace_id: parts.workspace_id,
        state: run_state(parts.state),
        due_at_ms: num(parts.due_at_ms),
        catch_up: parts.catch_up,
        session_id: parts.session_id,
        attempt: u32::try_from(parts.attempt.get()).unwrap_or(u32::MAX),
        turns_used: u32::try_from(parts.turns_used.get()).unwrap_or(u32::MAX),
        tokens_used: num(parts.tokens_used),
        cost_usd: parts.spent_usd,
        merge_state: merge_state(parts.merge_state),
        approval_id: parts.approval_id,
        stop_reason: parts.stop_reason,
        error: parts.error,
        started_ms: parts.started_at_ms.map(num),
        finished_ms: parts.finished_at_ms.map(num),
    }
}

pub fn approval_id(run_id: &windagent_api_v4::value::RunId, action_key: &str) -> ApprovalId {
    ApprovalId::from(background_approval_id(run_id.as_str(), None, action_key))
}

pub fn run_from_summary(
    value: windagent_run_api::RunSummary,
    approval_id: Option<ApprovalId>,
) -> q::Run {
    build_run(RunParts {
        run_id: value.id,
        schedule_id: value.schedule_id,
        workspace_id: value.workspace_id,
        state: value.state,
        due_at_ms: value.due_at_ms,
        catch_up: value.catch_up,
        session_id: value.session_id,
        attempt: value.attempt,
        turns_used: value.turns_used,
        tokens_used: value.tokens_used,
        spent_usd: value.spent_usd,
        merge_state: value.merge_state,
        approval_id,
        stop_reason: value.stop_reason,
        error: value.error,
        started_at_ms: value.started_at_ms,
        finished_at_ms: value.finished_at_ms,
    })
}

pub fn run_from_detail(value: &windagent_run_api::RunDetail) -> q::Run {
    build_run(RunParts {
        run_id: value.id.clone(),
        schedule_id: value.schedule_id.clone(),
        workspace_id: value.workspace_id.clone(),
        state: value.state,
        due_at_ms: value.due_at_ms,
        catch_up: value.catch_up,
        session_id: value.session_id.clone(),
        attempt: value.attempt,
        turns_used: value.turns_used,
        tokens_used: value.tokens_used,
        spent_usd: value.spent_usd.clone(),
        merge_state: value.merge_state,
        approval_id: approval_for(&value.id, value.pending_approval.as_ref()),
        stop_reason: value.stop_reason.clone(),
        error: value.error.clone(),
        started_at_ms: value.started_at_ms,
        finished_at_ms: value.finished_at_ms,
    })
}

fn tokens(value: Option<windagent_session_api::TokenUsage>) -> Option<TokenUsage> {
    value.map(|usage| TokenUsage {
        input_tokens: num(usage.input_tokens),
        output_tokens: num(usage.output_tokens),
        reasoning_tokens: num(usage.reasoning_tokens),
        cached_tokens: num(usage.cache_tokens),
    })
}

fn activity_phase(value: windagent_run_api::ActivityPhase) -> q::RunActivityPhase {
    match value {
        windagent_run_api::ActivityPhase::Thinking => q::RunActivityPhase::Thinking,
        windagent_run_api::ActivityPhase::Tool => q::RunActivityPhase::Tool,
        windagent_run_api::ActivityPhase::Blocked => q::RunActivityPhase::Blocked,
        windagent_run_api::ActivityPhase::Done => q::RunActivityPhase::Done,
    }
}

fn activity(value: windagent_run_api::AcpActivity) -> q::RunActivity {
    q::RunActivity {
        phase: activity_phase(value.phase),
        current_tool: value.current_tool,
        changes: value
            .diff_by_path
            .into_iter()
            .map(|entry| q::RunFileDelta {
                path: entry.path,
                added_lines: num(entry.added_lines),
                removed_lines: num(entry.removed_lines),
            })
            .collect(),
        usage: tokens(value.usage),
    }
}

pub fn run_detail_view(value: windagent_run_api::RunDetail) -> q::RunGetResult {
    q::RunGetResult {
        run: run_from_detail(&value),
        prompt: value.prompt,
        model_ref: value.model_ref.map(convert::model_ref),
        mode: convert::mode(value.mode),
        isolation: v4_isolation(value.isolation),
        delegate_agents: value.delegate_agents,
        mcp_servers: value.mcp_servers,
        checkpoint_id: value.checkpoint_id.map(CheckpointId::from),
        summary_item_id: value.summary_item_id,
        change_id: value.changeset_id.map(|id| ChangeId::from(id.0)),
        activity: value.activity.map(activity),
    }
}

fn github_poll_event(value: windagent_schedule_api::GithubPollEvent) -> q::GithubPollEvent {
    match value {
        windagent_schedule_api::GithubPollEvent::PrOpened => q::GithubPollEvent::PrOpened,
        windagent_schedule_api::GithubPollEvent::CheckFailed => q::GithubPollEvent::CheckFailed,
        windagent_schedule_api::GithubPollEvent::Mention => q::GithubPollEvent::Mention,
    }
}

fn domain_github_poll_event(value: q::GithubPollEvent) -> windagent_schedule_api::GithubPollEvent {
    match value {
        q::GithubPollEvent::PrOpened => windagent_schedule_api::GithubPollEvent::PrOpened,
        q::GithubPollEvent::CheckFailed => windagent_schedule_api::GithubPollEvent::CheckFailed,
        q::GithubPollEvent::Mention => windagent_schedule_api::GithubPollEvent::Mention,
    }
}

fn trigger_kind(value: windagent_schedule_api::TriggerKind) -> q::TriggerKind {
    match value {
        windagent_schedule_api::TriggerKind::GithubPoll => q::TriggerKind::GithubPoll,
        windagent_schedule_api::TriggerKind::Webhook => q::TriggerKind::Webhook,
    }
}

fn domain_trigger_kind(value: q::TriggerKind) -> windagent_schedule_api::TriggerKind {
    match value {
        q::TriggerKind::GithubPoll => windagent_schedule_api::TriggerKind::GithubPoll,
        q::TriggerKind::Webhook => windagent_schedule_api::TriggerKind::Webhook,
    }
}

fn github_poll(value: windagent_schedule_api::GithubPollConfig) -> q::GithubPoll {
    q::GithubPoll {
        repo: value.repo,
        events: value.events.into_iter().map(github_poll_event).collect(),
        branch: value.branch,
        poll_interval_ms: (value.poll_interval_secs.get() > 0)
            .then(|| secs_to_ms(num(value.poll_interval_secs))),
        mention_login: value.mention_login,
    }
}

fn domain_github_poll(value: q::GithubPoll) -> Result<windagent_schedule_api::GithubPollConfig> {
    let secs = match value.poll_interval_ms {
        Some(ms) => checked_secs(ms, "github_poll.poll_interval_ms")?,
        None => SafeU64::new(0),
    };
    Ok(windagent_schedule_api::GithubPollConfig {
        repo: value.repo,
        events: value
            .events
            .into_iter()
            .map(domain_github_poll_event)
            .collect(),
        branch: value.branch,
        poll_interval_secs: convert::domain_num(secs),
        mention_login: value.mention_login,
    })
}

fn webhook(value: windagent_schedule_api::WebhookConfig) -> q::Webhook {
    q::Webhook {
        event_filter: value.event_filter,
        mention_login: value.mention_login,
    }
}

fn template(value: windagent_schedule_api::TriggerTemplate) -> q::TriggerTemplate {
    q::TriggerTemplate {
        objective_template: value.objective_template,
        task_title_template: value.task_title_template,
        task_spec_template: value.task_spec_template,
        runner: value.agent,
        isolation: match value.isolation {
            windagent_orchestration_api::OrchIsolation::Shared => q::RunIsolation::Shared,
            windagent_orchestration_api::OrchIsolation::Worktree => q::RunIsolation::Worktree,
        },
        model_ref: value.model_ref.map(convert::model_ref),
        max_runs_per_hour: u32::try_from(value.max_runs_per_hour.get()).unwrap_or(u32::MAX),
        cooldown_ms: secs_to_ms(num(value.cooldown_secs)),
    }
}

fn domain_template(value: q::TriggerTemplate) -> Result<windagent_schedule_api::TriggerTemplate> {
    let cooldown_secs = checked_secs(value.cooldown_ms, "template.cooldown_ms")?;
    Ok(windagent_schedule_api::TriggerTemplate {
        objective_template: value.objective_template,
        task_title_template: value.task_title_template,
        task_spec_template: value.task_spec_template,
        agent: value.runner,
        isolation: match value.isolation {
            q::RunIsolation::Shared => windagent_orchestration_api::OrchIsolation::Shared,
            q::RunIsolation::Worktree => windagent_orchestration_api::OrchIsolation::Worktree,
        },
        model_ref: value.model_ref.map(convert::domain_model_ref),
        max_runs_per_hour: convert::domain_num(SafeU64::new(u64::from(value.max_runs_per_hour))),
        cooldown_secs: convert::domain_num(cooldown_secs),
    })
}

fn poll_state(value: &windagent_schedule_api::OrchTriggerState) -> q::TriggerPollState {
    q::TriggerPollState {
        etag: value.etag.clone(),
        cursor: value.cursor.clone(),
        last_poll_at_ms: value.last_poll_at_ms.map(num),
        next_poll_at_ms: value.next_poll_at_ms.map(num),
        runs_created: value.runs_created.map(num).unwrap_or(SafeU64::new(0)),
        backoff_until_ms: value.backoff_until_ms.map(num),
        consecutive_failures: value.consecutive_failures,
        last_error: value.last_error.clone(),
        auth_required: value.auth_required,
    }
}

pub fn trigger_view(
    value: windagent_schedule_api::OrchTrigger,
    state: Option<&windagent_schedule_api::OrchTriggerState>,
) -> q::Trigger {
    let kind = trigger_kind(value.kind);
    let poll = match kind {
        q::TriggerKind::GithubPoll => state.map(poll_state),
        q::TriggerKind::Webhook => None,
    };
    let mut view = q::Trigger {
        trigger_id: value.id,
        name: value.name,
        enabled: value.enabled,
        kind,
        workspace_id: value.workspace_id,
        github_poll: value.github_poll.map(github_poll),
        webhook: value.webhook.map(webhook),
        template: template(value.template),
        allowed_actors: value.allowed_actors,
        has_secret: value.has_secret,
        poll,
        created_ms: num(value.created_ms),
        updated_ms: num(value.updated_ms),
        revision: SafeU64::new(0),
    };
    view.revision = revision(&view);
    view
}

pub fn trigger_input(
    params: q::TriggerUpsertParams,
) -> Result<windagent_schedule_api::OrchTriggerUpsertParams> {
    let input = params.trigger;
    Ok(windagent_schedule_api::OrchTriggerUpsertParams {
        trigger: windagent_schedule_api::OrchTriggerInput {
            id: input.trigger_id,
            name: input.name,
            enabled: input.enabled,
            kind: domain_trigger_kind(input.kind),
            workspace_id: input.workspace_id,
            github_poll: input.github_poll.map(domain_github_poll).transpose()?,
            webhook: input
                .webhook
                .map(|webhook| windagent_schedule_api::WebhookConfig {
                    event_filter: webhook.event_filter,
                    mention_login: webhook.mention_login,
                }),
            template: domain_template(input.template)?,
            allowed_actors: input.allowed_actors,
        },
        webhook_secret: params.webhook_secret,
    })
}

pub fn poll_status(value: &str) -> q::TriggerPollStatus {
    match value {
        "polled" => q::TriggerPollStatus::Polled,
        "not_modified" => q::TriggerPollStatus::NotModified,
        "disabled" => q::TriggerPollStatus::Disabled,
        _ => q::TriggerPollStatus::Error,
    }
}

pub fn poll_result(value: windagent_schedule_api::OrchTriggerPollResult) -> q::TriggerPollResult {
    q::TriggerPollResult {
        status: poll_status(&value.status),
        events: value.events,
        runs_created: value.runs_created,
        error: value.error,
    }
}

pub fn attention(item: windagent_schedule_api::OrchAttentionItem) -> q::AttentionItem {
    let outcome = match item.outcome {
        windagent_orchestration_api::OrchOutcome::Succeeded => q::AttentionOutcome::Succeeded,
        windagent_orchestration_api::OrchOutcome::Failed => q::AttentionOutcome::Failed,
    };
    q::AttentionItem {
        attention_id: item.id.into(),
        kind: q::AttentionKind::TriggerResult,
        run_id: item.run_id.as_str().into(),
        workspace_id: item.workspace_id,
        trigger_id: item.trigger_id,
        trigger_name: item.trigger_name,
        trigger_kind: trigger_kind(item.trigger_kind),
        event_id: item.event_id,
        event_type: item.event_type,
        repo: item.repo,
        pr_number: item
            .pr_number
            .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX)),
        check_id: item.check_id,
        event_title: item.event_title,
        outcome,
        summary: item.summary,
        change_id: item.changeset_id.map(|id| ChangeId::from(id.0)),
        created_ms: num(item.created_ms),
        updated_ms: num(item.updated_ms),
        dismissed_ms: item.dismissed_ms.map(num),
    }
}

fn insight_status(value: windagent_memory_api::LookAroundStatus) -> q::InsightStatus {
    match value {
        windagent_memory_api::LookAroundStatus::Ok => q::InsightStatus::Ok,
        windagent_memory_api::LookAroundStatus::InvalidOutput => q::InsightStatus::InvalidOutput,
        windagent_memory_api::LookAroundStatus::Failed => q::InsightStatus::Failed,
    }
}

fn ref_kind(value: windagent_memory_api::LookAroundRefKind) -> q::InsightRefKind {
    match value {
        windagent_memory_api::LookAroundRefKind::Run => q::InsightRefKind::Run,
        windagent_memory_api::LookAroundRefKind::Task => q::InsightRefKind::Task,
        windagent_memory_api::LookAroundRefKind::Gate => q::InsightRefKind::Gate,
        windagent_memory_api::LookAroundRefKind::Approval => q::InsightRefKind::Approval,
        windagent_memory_api::LookAroundRefKind::Pr => q::InsightRefKind::Pr,
        windagent_memory_api::LookAroundRefKind::Ci => q::InsightRefKind::Ci,
        windagent_memory_api::LookAroundRefKind::Other => q::InsightRefKind::Other,
    }
}

fn input_counts(counts: BTreeMap<String, windagent_types::SafeU64>) -> q::InsightInputCounts {
    let get = |key: &str| counts.get(key).map_or(SafeU64::new(0), |value| num(*value));
    q::InsightInputCounts {
        runs: get("runs"),
        tasks: get("tasks"),
        gates: get("gates"),
        workers: get("dispatches"),
        messages: get("messages"),
        approvals: get("approvals"),
        runs_awaiting_approval: get("needs_approval_runs"),
        pull_requests: get("pr"),
        checks: get("ci"),
    }
}

pub fn insight(report: windagent_memory_api::LookAroundReport) -> q::InsightReport {
    q::InsightReport {
        insight_id: InsightId::from(report.id),
        created_ms: num(report.created_ms),
        trigger: if report.trigger_kind == "schedule" {
            q::InsightTrigger::Schedule
        } else {
            q::InsightTrigger::Manual
        },
        workspace_id: report.workspace_id,
        model_ref: report.model_ref.map(convert::model_ref),
        status: insight_status(report.status),
        summary: report.summary,
        suggestions: report
            .suggestions
            .into_iter()
            .map(|suggestion| q::InsightSuggestion {
                title: suggestion.title,
                detail: suggestion.detail,
                ref_kind: suggestion.ref_kind.map(ref_kind),
                ref_id: suggestion.ref_id,
                url: suggestion.url,
            })
            .collect(),
        input_counts: input_counts(report.input_counts),
        dismissed_ms: report.dismissed_ms.map(num),
    }
}
