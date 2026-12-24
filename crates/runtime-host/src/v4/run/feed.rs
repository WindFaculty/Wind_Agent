//! Topic `run`: băm khung nhìn đã phát và phát đúng phần khác biệt trước khi
//! chụp ảnh, dưới cùng một khoá.

use std::collections::{HashMap, HashSet};

use tokio::sync::MutexGuard;
use windagent_api_v4::ns::run as q;
use windagent_api_v4::value::ScheduleId;
use windagent_events::AnyEvent;
use windagent_protocol::v3 as p;

use super::super::Bridge;
use super::convert;
use crate::look_around::LookAroundChanged;

/// Trạng thái đã phát của topic `run` (lịch, việc, trigger, hộp chờ, insight).
#[derive(Default)]
pub struct RunFeed {
    inner: tokio::sync::Mutex<Published>,
}

#[derive(Default)]
pub(super) struct Published {
    pub(super) schedules: HashMap<String, String>,
    pub(super) runs: HashMap<String, String>,
    pub(super) triggers: HashMap<String, String>,
    pub(super) attentions: HashMap<String, String>,
    pub(super) insights: HashMap<String, String>,
    gone: HashSet<String>,
}

impl RunFeed {
    pub(super) async fn lock(&self) -> MutexGuard<'_, Published> {
        self.inner.lock().await
    }
}

fn gone_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

pub(super) fn publish_schedule(bridge: &Bridge, published: &mut Published, view: q::Schedule) {
    let id = view.schedule_id.as_str().to_string();
    let text = serde_json::to_string(&view).unwrap_or_default();
    published.gone.remove(&gone_key("schedule", &id));
    if published.schedules.get(&id).is_some_and(|old| *old == text) {
        return;
    }
    published.schedules.insert(id, text);
    bridge
        .hub
        .publish::<q::RunTopic>(None, &q::RunEvent::ScheduleUpdated(view));
}

pub(super) fn publish_schedule_removed(
    bridge: &Bridge,
    published: &mut Published,
    schedule_id: &ScheduleId,
) {
    published.schedules.remove(schedule_id.as_str());
    if published
        .gone
        .insert(gone_key("schedule", schedule_id.as_str()))
    {
        bridge.hub.publish::<q::RunTopic>(
            None,
            &q::RunEvent::ScheduleRemoved {
                schedule_id: schedule_id.clone(),
            },
        );
    }
}

pub(super) fn publish_run(bridge: &Bridge, published: &mut Published, view: q::Run) {
    let id = view.run_id.as_str().to_string();
    let text = serde_json::to_string(&view).unwrap_or_default();
    if published.runs.get(&id).is_some_and(|old| *old == text) {
        return;
    }
    published.runs.insert(id, text);
    bridge
        .hub
        .publish::<q::RunTopic>(None, &q::RunEvent::RunUpdated(view));
}

pub(super) fn publish_trigger(bridge: &Bridge, published: &mut Published, view: q::Trigger) {
    let id = view.trigger_id.as_str().to_string();
    let text = serde_json::to_string(&view).unwrap_or_default();
    published.gone.remove(&gone_key("trigger", &id));
    if published.triggers.get(&id).is_some_and(|old| *old == text) {
        return;
    }
    published.triggers.insert(id, text);
    bridge
        .hub
        .publish::<q::RunTopic>(None, &q::RunEvent::TriggerUpdated(view));
}

pub(super) fn publish_trigger_removed(
    bridge: &Bridge,
    published: &mut Published,
    trigger_id: &windagent_api_v4::value::TriggerId,
) {
    published.triggers.remove(trigger_id.as_str());
    if published
        .gone
        .insert(gone_key("trigger", trigger_id.as_str()))
    {
        bridge.hub.publish::<q::RunTopic>(
            None,
            &q::RunEvent::TriggerRemoved {
                trigger_id: trigger_id.clone(),
            },
        );
    }
}

pub(super) fn publish_attention(
    bridge: &Bridge,
    published: &mut Published,
    view: q::AttentionItem,
) {
    let id = view.attention_id.as_str().to_string();
    let text = serde_json::to_string(&view).unwrap_or_default();
    if published
        .attentions
        .get(&id)
        .is_some_and(|old| *old == text)
    {
        return;
    }
    published.attentions.insert(id, text);
    bridge
        .hub
        .publish::<q::RunTopic>(None, &q::RunEvent::AttentionUpdated(view));
}

pub(super) fn publish_insight(bridge: &Bridge, published: &mut Published, view: q::InsightReport) {
    let id = view.insight_id.as_str().to_string();
    let text = serde_json::to_string(&view).unwrap_or_default();
    if published.insights.get(&id).is_some_and(|old| *old == text) {
        return;
    }
    published.insights.insert(id, text);
    bridge
        .hub
        .publish::<q::RunTopic>(None, &q::RunEvent::InsightUpdated(view));
}

pub(super) async fn fetch_schedules(bridge: &Bridge) -> super::super::Result<Vec<p::Schedule>> {
    let result: p::ScheduleListResult = bridge
        .v3(
            "schedule/list",
            &p::ScheduleListParams { workspace_id: None },
        )
        .await?;
    Ok(result.schedules)
}

pub(super) async fn fetch_triggers(bridge: &Bridge) -> super::super::Result<Vec<q::Trigger>> {
    let result: p::OrchTriggerListResult = bridge
        .v3("orch/trigger.list", &p::OrchTriggerListParams {})
        .await?;
    let states: HashMap<&str, &p::OrchTriggerState> = result
        .states
        .iter()
        .map(|state| (state.trigger_id.as_str(), state))
        .collect();
    Ok(result
        .triggers
        .into_iter()
        .map(|trigger| {
            let state = states.get(trigger.id.as_str()).copied();
            convert::trigger_view(trigger, state)
        })
        .collect())
}

pub(super) async fn fetch_attentions(
    bridge: &Bridge,
) -> super::super::Result<Vec<q::AttentionItem>> {
    let result: p::OrchAttentionListResult = bridge
        .v3("orch/attention.list", &p::OrchAttentionListParams {})
        .await?;
    Ok(result.items.into_iter().map(convert::attention).collect())
}

pub(super) async fn fetch_insights(bridge: &Bridge) -> super::super::Result<Vec<q::InsightReport>> {
    let result: p::LookAroundListResult = bridge
        .v3("look_around/list", &p::LookAroundListParams {})
        .await?;
    Ok(result.reports.into_iter().map(convert::insight).collect())
}

pub(super) async fn fetch_run_detail(
    bridge: &Bridge,
    run_id: &windagent_api_v4::value::RunId,
) -> super::super::Result<p::RunDetail> {
    let result: p::RunGetResult = bridge
        .v3(
            "run/get",
            &p::RunGetParams {
                run_id: run_id.clone(),
            },
        )
        .await?;
    Ok(result.run)
}

pub(super) async fn sync_attentions(bridge: &Bridge, published: &mut Published) {
    match fetch_attentions(bridge).await {
        Ok(items) => {
            for item in items {
                publish_attention(bridge, published, item);
            }
        }
        Err(error) => eprintln!(
            "windagent-runtime-host: api v4: run: attention: {}",
            error.message
        ),
    }
}

/// Publishes the schedule as it is now. `false`: there is no such schedule.
async fn sync_schedule(
    bridge: &Bridge,
    published: &mut Published,
    schedule_id: &ScheduleId,
) -> super::super::Result<bool> {
    let found = async {
        fetch_schedules(bridge)
            .await?
            .into_iter()
            .find(|schedule| schedule.id.as_ref() == Some(schedule_id))
            .map(convert::schedule_view)
            .transpose()
    }
    .await
    .inspect_err(|error| {
        eprintln!(
            "windagent-runtime-host: api v4: run: schedule: {}",
            error.message
        );
    })?;
    let exists = found.is_some();
    if let Some(view) = found {
        publish_schedule(bridge, published, view);
    }
    Ok(exists)
}

/// Dự án lại sự kiện của host thành sự kiện topic `run` (dưới khoá của feed).
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    if let Some(change) = event.get::<p::SchedulesChangedNotification>() {
        let mut published = bridge.run.lock().await;
        if let Ok(false) = sync_schedule(bridge, &mut published, &change.schedule_id).await {
            publish_schedule_removed(bridge, &mut published, &change.schedule_id);
        }
    } else if let Some(change) = event.get::<p::RunsChangedNotification>() {
        let mut published = bridge.run.lock().await;
        if let Ok(detail) = fetch_run_detail(bridge, &change.run_id).await {
            let run = convert::run_from_detail(&detail);
            let schedule_id = run.schedule_id.clone();
            publish_run(bridge, &mut published, run);
            // A run moves its schedule's counters and next time, and with them
            // the revision that the next edit has to name.
            let _ = sync_schedule(bridge, &mut published, &schedule_id).await;
        }
    } else if let Some(changed) = event.get::<LookAroundChanged>() {
        let mut published = bridge.run.lock().await;
        match fetch_insights(bridge).await {
            Ok(reports) => {
                for report in reports {
                    if report.insight_id.as_str() == changed.report_id {
                        publish_insight(bridge, &mut published, report);
                        break;
                    }
                }
            }
            Err(error) => eprintln!(
                "windagent-runtime-host: api v4: run: insights: {}",
                error.message
            ),
        }
    } else if let Some(update) = event.get::<p::OrchUpdateNotification>() {
        let terminal = matches!(
            &update.change,
            p::OrchChange::DispatchUpserted { dispatch }
                if matches!(
                    dispatch.state,
                    p::OrchDispatchState::Completed
                        | p::OrchDispatchState::Failed
                        | p::OrchDispatchState::CircuitBroken
                )
        );
        if terminal {
            let mut published = bridge.run.lock().await;
            sync_attentions(bridge, &mut published).await;
        }
    }
}
