//! `run.*`, `schedule.*`, `trigger.*`, `attention.*`, `insight.*` và topic `run`.

mod convert;
mod feed;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::run as q;
use windagent_api_v4::value::{ApprovalId, Cursor, Empty, JobAccepted, ScheduleId, TriggerId};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::{Bridge, Result, error, session};
use crate::scheduler::SchedulerError;
use windagent_run::RunRow;

pub use feed::RunFeed;

pub(super) use feed::project;
use feed::{
    fetch_attentions, fetch_insights, fetch_run_detail, fetch_schedules, fetch_triggers,
    publish_attention, publish_insight, publish_run, publish_schedule, publish_schedule_removed,
    publish_trigger, publish_trigger_removed,
};

const ALL_RUNS: usize = 1_000_000;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::ScheduleList, _, _>(|bridge, params| async move {
        schedule_list(&bridge, params).await
    });
    router.handle::<q::ScheduleUpsert, _, _>(|bridge, params| async move {
        schedule_upsert(&bridge, params).await
    });
    router.handle::<q::ScheduleRemove, _, _>(|bridge, params| async move {
        schedule_remove(&bridge, params).await
    });
    router.handle::<q::ScheduleRunNow, _, _>(|bridge, params| async move {
        schedule_run_now(&bridge, params).await
    });
    router.handle::<q::SchedulePause, _, _>(|bridge, params| async move {
        schedule_pause(&bridge, params).await
    });
    router.handle::<q::ScheduleBackgroundSet, _, _>(|bridge, params| async move {
        schedule_background_set(&bridge, params).await
    });
    router.handle::<q::RunList, _, _>(
        |bridge, params| async move { run_list(&bridge, params).await },
    );
    router
        .handle::<q::RunGet, _, _>(|bridge, params| async move { run_get(&bridge, params).await });
    router.handle::<q::RunCancel, _, _>(|bridge, params| async move {
        run_cancel(&bridge, params).await
    });
    router.handle::<q::RunRetry, _, _>(
        |bridge, params| async move { run_retry(&bridge, params).await },
    );
    router.handle::<q::TriggerList, _, _>(|bridge, params| async move {
        trigger_list(&bridge, params).await
    });
    router.handle::<q::TriggerUpsert, _, _>(|bridge, params| async move {
        trigger_upsert(&bridge, params).await
    });
    router.handle::<q::TriggerRemove, _, _>(|bridge, params| async move {
        trigger_remove(&bridge, params).await
    });
    router.handle::<q::TriggerPoll, _, _>(|bridge, params| async move {
        trigger_poll(&bridge, params).await
    });
    router.handle::<q::AttentionList, _, _>(|bridge, _params| async move {
        attention_list(&bridge).await
    });
    router.handle::<q::AttentionDismiss, _, _>(|bridge, params| async move {
        attention_dismiss(&bridge, params).await
    });
    router.handle::<q::InsightList, _, _>(|bridge, params| async move {
        insight_list(&bridge, params).await
    });
    router.handle::<q::InsightRunNow, _, _>(
        |bridge, _params| async move { insight_run_now(&bridge) },
    );
    router.handle::<q::InsightDismiss, _, _>(|bridge, params| async move {
        insight_dismiss(&bridge, params).await
    });
}

fn conflict(current: windagent_api_v4::value::SafeU64) -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Dữ liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.",
    )
    .with_details(ErrorDetails {
        current_revision: Some(current),
        ..ErrorDetails::default()
    })
}

fn scheduler_error(error: impl Into<SchedulerError>) -> ApiError {
    let code = match error.into() {
        SchedulerError::NotFound => p::ErrorCode::NotFound,
        SchedulerError::InvalidParams(_) => p::ErrorCode::InvalidParams,
        SchedulerError::Conflict { run_id, state } => {
            p::ErrorCode::RunStateConflict { run_id, state }
        }
        SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => p::ErrorCode::Internal,
    };
    super::error::from_code(code)
}

fn v3_run_state(value: q::RunState) -> p::RunState {
    match value {
        q::RunState::Queued => p::RunState::Queued,
        q::RunState::Running => p::RunState::Running,
        q::RunState::NeedsApproval => p::RunState::NeedsApproval,
        q::RunState::Done => p::RunState::Done,
        q::RunState::Failed => p::RunState::Failed,
        q::RunState::Cancelled => p::RunState::Cancelled,
        q::RunState::Interrupted => p::RunState::Interrupted,
    }
}

fn parse_cursor(cursor: &str) -> Result<(u64, String)> {
    let (at, id) = cursor.split_once('|').ok_or_else(session::bad_cursor)?;
    let at = at.parse::<u64>().map_err(|_| session::bad_cursor())?;
    Ok((at, id.to_owned()))
}

fn parse_run_cursor(cursor: &str) -> Result<(i64, String)> {
    let (at, id) = cursor.split_once('|').ok_or_else(session::bad_cursor)?;
    let at = at.parse::<i64>().map_err(|_| session::bad_cursor())?;
    Ok((at, id.to_owned()))
}

async fn schedule_list(
    bridge: &Bridge,
    params: q::ScheduleListParams,
) -> Result<q::ScheduleListResult> {
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_cursor(cursor.as_str()))
        .transpose()?;
    let mut published = bridge.run.lock().await;
    let raw = fetch_schedules(bridge).await?;
    let all_ids: HashSet<String> = raw
        .iter()
        .filter_map(|schedule| schedule.id.as_ref().map(|id| id.as_str().to_string()))
        .collect();
    let stale: Vec<String> = published
        .schedules
        .keys()
        .filter(|id| !all_ids.contains(*id))
        .cloned()
        .collect();
    for id in stale {
        publish_schedule_removed(bridge, &mut published, &ScheduleId::from(id));
    }
    let mut rows: Vec<p::Schedule> = raw
        .into_iter()
        .filter(|schedule| {
            params
                .workspace_id
                .as_ref()
                .is_none_or(|workspace| workspace == &schedule.workspace_id)
        })
        .collect();
    let id_of = |schedule: &p::Schedule| {
        schedule
            .id
            .as_ref()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default()
    };
    rows.sort_by(|left, right| {
        right
            .created_at_ms
            .get()
            .cmp(&left.created_at_ms.get())
            .then_with(|| id_of(right).cmp(&id_of(left)))
    });
    if let Some((at, id)) = cursor {
        rows.retain(|schedule| {
            schedule.created_at_ms.get() < at
                || (schedule.created_at_ms.get() == at && id_of(schedule) < id)
        });
    }
    let limit = session::page_size(params.limit);
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = if has_more {
        rows.last().map(|schedule| {
            Cursor::from(format!(
                "{}|{}",
                schedule.created_at_ms.get(),
                id_of(schedule)
            ))
        })
    } else {
        None
    };
    let mut items = Vec::with_capacity(rows.len());
    for schedule in rows {
        let view = convert::schedule_view(schedule)?;
        publish_schedule(bridge, &mut published, view.clone());
        items.push(view);
    }
    let watermark = bridge.hub.watermark::<q::RunTopic>(None);
    Ok(q::ScheduleListResult {
        items,
        next_cursor,
        watermark,
    })
}

async fn schedule_upsert(bridge: &Bridge, params: q::ScheduleUpsertParams) -> Result<q::Schedule> {
    let existing = if let Some(id) = params.schedule.schedule_id.clone() {
        let expected = params.expected_revision.ok_or_else(|| {
            error::invalid(
                "expected_revision",
                "Cần expected_revision khi sửa lịch đã có.",
            )
        })?;
        let schedules = fetch_schedules(bridge).await?;
        let Some(current) = schedules
            .into_iter()
            .find(|schedule| schedule.id.as_ref() == Some(&id))
        else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "Không tìm thấy lịch này.",
            ));
        };
        let revision = convert::schedule_view(current.clone())?.revision;
        if expected != revision {
            return Err(conflict(revision));
        }
        Some(current)
    } else {
        None
    };
    let input = convert::schedule_input(params, existing.as_ref())?;
    let result: p::ScheduleUpsertResult = bridge
        .v3(
            "schedule/upsert",
            &p::ScheduleUpsertParams { schedule: input },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    // Read again under the lock: a later change may already be out.
    let saved = fetch_schedules(bridge)
        .await?
        .into_iter()
        .find(|schedule| schedule.id == result.schedule.id);
    let Some(saved) = saved else {
        return convert::schedule_view(result.schedule);
    };
    let view = convert::schedule_view(saved)?;
    publish_schedule(bridge, &mut published, view.clone());
    Ok(view)
}

async fn schedule_remove(bridge: &Bridge, params: q::ScheduleIdParams) -> Result<Empty> {
    let _: p::ScheduleRemoveResult = bridge
        .v3(
            "schedule/remove",
            &p::ScheduleRemoveParams {
                schedule_id: params.schedule_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    publish_schedule_removed(bridge, &mut published, &params.schedule_id);
    Ok(Empty {})
}

async fn schedule_run_now(bridge: &Bridge, params: q::ScheduleIdParams) -> Result<q::Run> {
    let result: p::ScheduleRunNowResult = bridge
        .v3(
            "schedule/run_now",
            &p::ScheduleRunNowParams {
                schedule_id: params.schedule_id,
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &result.run_id).await?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn schedule_pause(bridge: &Bridge, params: q::SchedulePauseParams) -> Result<q::Schedule> {
    let _: p::SchedulePauseResult = bridge
        .v3(
            "schedule/pause",
            &p::SchedulePauseParams {
                schedule_id: params.schedule_id.clone(),
                paused: params.paused,
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let schedules = fetch_schedules(bridge).await?;
    let Some(schedule) = schedules
        .into_iter()
        .find(|schedule| schedule.id.as_ref() == Some(&params.schedule_id))
    else {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "Không tìm thấy lịch này.",
        ));
    };
    let view = convert::schedule_view(schedule)?;
    publish_schedule(bridge, &mut published, view.clone());
    Ok(view)
}

async fn schedule_background_set(
    bridge: &Bridge,
    params: q::ScheduleBackgroundSetParams,
) -> Result<Empty> {
    let _: p::BackgroundSetEnabledResult = bridge
        .v3(
            "background/set_enabled",
            &p::BackgroundSetEnabledParams {
                enabled: params.enabled,
            },
        )
        .await?;
    bridge.settled().await;
    Ok(Empty {})
}

async fn run_list(bridge: &Bridge, params: q::RunListParams) -> Result<q::RunListResult> {
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_run_cursor(cursor.as_str()))
        .transpose()?;
    let mut published = bridge.run.lock().await;
    let mut rows: Vec<RunRow> = bridge
        .state
        .scheduler
        .list_runs(
            params.schedule_id.as_ref(),
            params.workspace_id.as_ref(),
            params.state.map(v3_run_state),
            ALL_RUNS,
        )
        .map_err(scheduler_error)?;
    rows.sort_by(|left, right| {
        right
            .due_at_ms
            .cmp(&left.due_at_ms)
            .then_with(|| right.id.as_str().cmp(left.id.as_str()))
    });
    if let Some((due, id)) = cursor {
        rows.retain(|row| {
            row.due_at_ms < due || (row.due_at_ms == due && row.id.as_str() < id.as_str())
        });
    }
    let limit = session::page_size(params.limit);
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = if has_more {
        rows.last()
            .map(|row| Cursor::from(format!("{}|{}", row.due_at_ms, row.id.as_str())))
    } else {
        None
    };
    let approvals: HashMap<String, ApprovalId> = if rows
        .iter()
        .any(|row| row.state == p::RunState::NeedsApproval)
    {
        let listed: p::ApprovalsListResult = bridge
            .v3(
                "approvals/list",
                &p::ApprovalsListParams { workspace_id: None },
            )
            .await?;
        listed
            .approvals
            .into_iter()
            .filter(|entry| entry.dispatch_id.is_none())
            .map(|entry| {
                let id = convert::approval_id(&entry.run_id, &entry.action_key);
                (entry.run_id.as_str().to_string(), id)
            })
            .collect()
    } else {
        HashMap::new()
    };
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let summary = row.to_summary();
        let approval_id = approvals.get(summary.id.as_str()).cloned();
        let view = convert::run_from_summary(summary, approval_id);
        publish_run(bridge, &mut published, view.clone());
        items.push(view);
    }
    let watermark = bridge.hub.watermark::<q::RunTopic>(None);
    Ok(q::RunListResult {
        items,
        next_cursor,
        watermark,
    })
}

async fn run_get(bridge: &Bridge, params: q::RunGetParams) -> Result<q::RunGetResult> {
    let result: p::RunGetResult = bridge
        .v3(
            "run/get",
            &p::RunGetParams {
                run_id: params.run_id,
            },
        )
        .await?;
    Ok(convert::run_detail_view(result.run))
}

async fn run_cancel(bridge: &Bridge, params: q::RunGetParams) -> Result<q::Run> {
    let _: p::RunCancelResult = bridge
        .v3(
            "run/cancel",
            &p::RunCancelParams {
                run_id: params.run_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &params.run_id).await?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn run_retry(bridge: &Bridge, params: q::RunGetParams) -> Result<q::Run> {
    let _: p::RunRetryResult = bridge
        .v3(
            "run/retry",
            &p::RunRetryParams {
                run_id: params.run_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &params.run_id).await?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn trigger_list(
    bridge: &Bridge,
    params: q::TriggerListParams,
) -> Result<q::TriggerListResult> {
    let mut published = bridge.run.lock().await;
    let triggers = fetch_triggers(bridge).await?;
    let all_ids: HashSet<String> = triggers
        .iter()
        .map(|trigger| trigger.trigger_id.as_str().to_string())
        .collect();
    let stale: Vec<String> = published
        .triggers
        .keys()
        .filter(|id| !all_ids.contains(*id))
        .cloned()
        .collect();
    for id in stale {
        publish_trigger_removed(bridge, &mut published, &TriggerId::from(id));
    }
    for trigger in &triggers {
        publish_trigger(bridge, &mut published, trigger.clone());
    }
    let watermark = bridge.hub.watermark::<q::RunTopic>(None);
    let items = triggers
        .into_iter()
        .filter(|trigger| {
            params
                .workspace_id
                .as_ref()
                .is_none_or(|workspace| workspace == &trigger.workspace_id)
        })
        .collect();
    Ok(q::TriggerListResult { items, watermark })
}

async fn trigger_upsert(bridge: &Bridge, params: q::TriggerUpsertParams) -> Result<q::Trigger> {
    let id = params.trigger.trigger_id.clone();
    if let Some(id) = &id {
        let expected = params.expected_revision.ok_or_else(|| {
            error::invalid(
                "expected_revision",
                "Cần expected_revision khi sửa trigger đã có.",
            )
        })?;
        let triggers = fetch_triggers(bridge).await?;
        let current = triggers
            .into_iter()
            .find(|trigger| &trigger.trigger_id == id)
            .map_or(windagent_api_v4::value::SafeU64::new(0), |trigger| {
                trigger.revision
            });
        if expected != current {
            return Err(conflict(current));
        }
    }
    let request = convert::trigger_input(params)?;
    let result: p::OrchTriggerUpsertResult = bridge.v3("orch/trigger.upsert", &request).await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let saved = fetch_triggers(bridge)
        .await?
        .into_iter()
        .find(|trigger| trigger.trigger_id == result.trigger.id);
    let Some(view) = saved else {
        return Ok(convert::trigger_view(result.trigger, result.state.as_ref()));
    };
    publish_trigger(bridge, &mut published, view.clone());
    Ok(view)
}

async fn trigger_remove(bridge: &Bridge, params: q::TriggerRemoveParams) -> Result<Empty> {
    let result: p::OrchTriggerRemoveResult = bridge
        .v3(
            "orch/trigger.remove",
            &p::OrchTriggerRemoveParams {
                trigger_id: params.trigger_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    if result.removed {
        publish_trigger_removed(bridge, &mut published, &params.trigger_id);
    }
    Ok(Empty {})
}

async fn trigger_poll(
    bridge: &Bridge,
    params: q::TriggerPollParams,
) -> Result<q::TriggerPollResult> {
    let result: p::OrchTriggerPollResult = bridge
        .v3(
            "orch/trigger.poll",
            &p::OrchTriggerPollParams {
                trigger_id: params.trigger_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let triggers = fetch_triggers(bridge).await?;
    if let Some(trigger) = triggers
        .into_iter()
        .find(|trigger| trigger.trigger_id == params.trigger_id)
    {
        publish_trigger(bridge, &mut published, trigger);
    }
    Ok(convert::poll_result(result))
}

async fn attention_list(bridge: &Bridge) -> Result<q::AttentionListResult> {
    let mut published = bridge.run.lock().await;
    let items = fetch_attentions(bridge).await?;
    for item in &items {
        publish_attention(bridge, &mut published, item.clone());
    }
    let watermark = bridge.hub.watermark::<q::RunTopic>(None);
    Ok(q::AttentionListResult { items, watermark })
}

async fn attention_dismiss(
    bridge: &Bridge,
    params: q::AttentionDismissParams,
) -> Result<q::AttentionItem> {
    let result: p::OrchAttentionDismissResult = bridge
        .v3(
            "orch/attention.dismiss",
            &p::OrchAttentionDismissParams {
                item_id: params.attention_id.as_str().to_string(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let items = fetch_attentions(bridge).await?;
    let Some(item) = items
        .into_iter()
        .find(|item| item.attention_id.as_str() == result.item_id)
    else {
        return Err(error::internal("attention item disappeared after dismiss"));
    };
    publish_attention(bridge, &mut published, item.clone());
    Ok(item)
}

async fn insight_list(
    bridge: &Bridge,
    params: q::InsightListParams,
) -> Result<q::InsightListResult> {
    let mut published = bridge.run.lock().await;
    let reports = fetch_insights(bridge).await?;
    for report in &reports {
        publish_insight(bridge, &mut published, report.clone());
    }
    let watermark = bridge.hub.watermark::<q::RunTopic>(None);
    let items = reports
        .into_iter()
        .filter(|report| {
            params
                .workspace_id
                .as_ref()
                .is_none_or(|workspace| report.workspace_id.as_ref() == Some(workspace))
        })
        .collect();
    Ok(q::InsightListResult { items, watermark })
}

fn insight_run_now(bridge: &Arc<Bridge>) -> Result<JobAccepted> {
    let settings = bridge.state.settings_snapshot();
    if !settings.effective_orchestration_enabled() || !settings.effective_look_around().enabled {
        return Err(error::invalid_state(
            "Quan sát định kỳ đang tắt. Hãy bật trong Cài đặt rồi chạy lại.",
        ));
    }
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(
        jobs.start::<q::InsightRunNow, _, _>(
            "Xem trước việc đang chờ",
            move |_handle| async move {
                let result: p::LookAroundRunNowResult = worker
                    .v3("look_around/run_now", &p::LookAroundRunNowParams {})
                    .await?;
                worker.settled().await;
                let report = convert::insight(result.report);
                let mut published = worker.run.lock().await;
                publish_insight(&worker, &mut published, report.clone());
                Ok(report)
            },
        ),
    )
}

async fn insight_dismiss(
    bridge: &Bridge,
    params: q::InsightDismissParams,
) -> Result<q::InsightReport> {
    let result: p::LookAroundDismissResult = bridge
        .v3(
            "look_around/dismiss",
            &p::LookAroundDismissParams {
                report_id: params.insight_id.as_str().to_string(),
            },
        )
        .await?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let reports = fetch_insights(bridge).await?;
    let Some(report) = reports
        .into_iter()
        .find(|report| report.insight_id.as_str() == result.report_id)
    else {
        return Err(error::internal("insight report disappeared after dismiss"));
    };
    publish_insight(bridge, &mut published, report.clone());
    Ok(report)
}
