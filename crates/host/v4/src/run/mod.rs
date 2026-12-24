//! `run.*`, `schedule.*`, `trigger.*`, `attention.*`, `insight.*` và topic `run`.

mod convert;
mod feed;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::run as q;
use windagent_api_v4::value::{ApprovalId, Cursor, Empty, JobAccepted, ScheduleId, TriggerId};
use windagent_rpc::Router;

use super::{Bridge, Result, error, session};
use windagent_host_schedules::look_around;
use windagent_host_schedules::scheduler::{SchedulerError, ops};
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
        SchedulerError::NotFound => windagent_types::ErrorCode::NotFound,
        SchedulerError::InvalidParams(_) => windagent_types::ErrorCode::InvalidParams,
        SchedulerError::Conflict { run_id, state } => {
            windagent_types::ErrorCode::RunStateConflict { run_id, state }
        }
        SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => {
            windagent_types::ErrorCode::Internal
        }
    };
    super::error::from_code(code)
}

fn domain_run_state(value: q::RunState) -> windagent_types::RunState {
    match value {
        q::RunState::Queued => windagent_types::RunState::Queued,
        q::RunState::Running => windagent_types::RunState::Running,
        q::RunState::NeedsApproval => windagent_types::RunState::NeedsApproval,
        q::RunState::Done => windagent_types::RunState::Done,
        q::RunState::Failed => windagent_types::RunState::Failed,
        q::RunState::Cancelled => windagent_types::RunState::Cancelled,
        q::RunState::Interrupted => windagent_types::RunState::Interrupted,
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
    let raw = fetch_schedules(bridge)?;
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
    let mut rows: Vec<windagent_schedule_api::Schedule> = raw
        .into_iter()
        .filter(|schedule| {
            params
                .workspace_id
                .as_ref()
                .is_none_or(|workspace| workspace == &schedule.workspace_id)
        })
        .collect();
    let id_of = |schedule: &windagent_schedule_api::Schedule| {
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
        let schedules = fetch_schedules(bridge)?;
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
    let stored = ops::put_schedule(&bridge.state, input)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    // Read again under the lock: a later change may already be out.
    let saved = fetch_schedules(bridge)?
        .into_iter()
        .find(|schedule| schedule.id == stored.id);
    let Some(saved) = saved else {
        return convert::schedule_view(stored);
    };
    let view = convert::schedule_view(saved)?;
    publish_schedule(bridge, &mut published, view.clone());
    Ok(view)
}

async fn schedule_remove(bridge: &Bridge, params: q::ScheduleIdParams) -> Result<Empty> {
    ops::remove_schedule(&bridge.state, &params.schedule_id)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    publish_schedule_removed(bridge, &mut published, &params.schedule_id);
    Ok(Empty {})
}

async fn schedule_run_now(bridge: &Bridge, params: q::ScheduleIdParams) -> Result<q::Run> {
    let run_id =
        ops::run_schedule_now(&bridge.state, &params.schedule_id).map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &run_id)?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn schedule_pause(bridge: &Bridge, params: q::SchedulePauseParams) -> Result<q::Schedule> {
    bridge
        .state
        .scheduler
        .schedules
        .set_paused(&params.schedule_id, params.paused)
        .map_err(scheduler_error)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let schedules = fetch_schedules(bridge)?;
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
    ops::enable_background(&bridge.state, params.enabled)
        .await
        .map_err(error::from_failure)?;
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
            params.state.map(domain_run_state),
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
        .any(|row| row.state == windagent_types::RunState::NeedsApproval)
    {
        let waiting = ops::waiting_approvals(&bridge.state, None).map_err(error::from_failure)?;
        waiting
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
    let run = fetch_run_detail(bridge, &params.run_id)?;
    Ok(convert::run_detail_view(run))
}

async fn run_cancel(bridge: &Bridge, params: q::RunGetParams) -> Result<q::Run> {
    ops::cancel_run(&bridge.state, &params.run_id)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &params.run_id)?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn run_retry(bridge: &Bridge, params: q::RunGetParams) -> Result<q::Run> {
    ops::retry_run(&bridge.state, &params.run_id)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let detail = fetch_run_detail(bridge, &params.run_id)?;
    let view = convert::run_from_detail(&detail);
    publish_run(bridge, &mut published, view.clone());
    Ok(view)
}

async fn trigger_list(
    bridge: &Bridge,
    params: q::TriggerListParams,
) -> Result<q::TriggerListResult> {
    let mut published = bridge.run.lock().await;
    let triggers = fetch_triggers(bridge)?;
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
        let triggers = fetch_triggers(bridge)?;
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
    let result = bridge
        .state
        .triggers
        .upsert(request)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let saved = fetch_triggers(bridge)?
        .into_iter()
        .find(|trigger| trigger.trigger_id == result.trigger.id);
    let Some(view) = saved else {
        return Ok(convert::trigger_view(result.trigger, result.state.as_ref()));
    };
    publish_trigger(bridge, &mut published, view.clone());
    Ok(view)
}

async fn trigger_remove(bridge: &Bridge, params: q::TriggerRemoveParams) -> Result<Empty> {
    let result = bridge
        .state
        .triggers
        .remove(&params.trigger_id)
        .map_err(error::from_failure)?;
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
    let result = bridge
        .state
        .triggers
        .poll(&params.trigger_id)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let triggers = fetch_triggers(bridge)?;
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
    let items = fetch_attentions(bridge)?;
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
    let item_id = params.attention_id.as_str();
    windagent_orchestration::attention::dismiss(&bridge.state.work, item_id)
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let items = fetch_attentions(bridge)?;
    let Some(item) = items
        .into_iter()
        .find(|item| item.attention_id.as_str() == item_id)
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
    let reports = fetch_insights(bridge)?;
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
                let report = look_around::run_now(&worker.state, &worker.state.maintenance)
                    .await
                    .map_err(error::from_failure)?;
                worker.settled().await;
                let report = convert::insight(report);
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
    let report_id = params.insight_id.as_str();
    look_around::dismiss(&bridge.state, report_id)
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut published = bridge.run.lock().await;
    let reports = fetch_insights(bridge)?;
    let Some(report) = reports
        .into_iter()
        .find(|report| report.insight_id.as_str() == report_id)
    else {
        return Err(error::internal("insight report disappeared after dismiss"));
    };
    publish_insight(bridge, &mut published, report.clone());
    Ok(report)
}
