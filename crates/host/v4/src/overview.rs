//! `overview.get` and the topic `overview`: the numbers shown on every page,
//! taken from what the host really knows. Changes are coalesced and sent whole
//! at most once a second; a snapshot publishes what changed before it takes
//! its watermark, so it never holds a change other subscribers were not sent.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windagent_api_v4::ns::overview::{
    MachineLoad, Overview, OverviewEvent, OverviewGet, OverviewGetParams, OverviewGetResult,
    OverviewTopic,
};
use windagent_api_v4::value::{SafeU64, SessionId, VmId};
use windagent_rpc::Router;

use super::{Bridge, Result, approval, convert, error, model, notification, orchestration, vm};
use windagent_host_base::usage_ledger;

/// Shortest gap between two overview events that were not asked for by a
/// snapshot.
const PUBLISH_INTERVAL_MS: i64 = 1000;
/// How often the background feed checks whether something changed.
const TICK_MS: u64 = 500;
/// Longest time without a look at the numbers no host event announces, such as
/// the load of the machines.
const QUIET_REFRESH_MS: i64 = 5000;
const DAY_MS: i64 = 86_400_000;

#[derive(Default)]
pub struct OverviewFeed {
    /// A host event passed since the overview was last built.
    dirty: AtomicBool,
    inner: tokio::sync::Mutex<Feed>,
}

#[derive(Default)]
struct Feed {
    /// Last overview sent on the topic, serialized.
    published: Option<String>,
    last_ms: i64,
    /// When the overview was last built, published or not.
    built_ms: i64,
}

/// After every other projection: something in the overview may have changed.
pub fn project(bridge: &Bridge) {
    bridge.overviews.dirty.store(true, Ordering::Release);
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<OverviewGet, _, _>(|bridge, params| async move { get(&bridge, params).await });
}

/// Background feed: builds the overview after host events, at most once a
/// second so that a burst becomes one event, and now and then without any. It
/// rests while no client is connected; `overview.get` catches up.
pub fn start(bridge: &Arc<Bridge>) {
    let bridge = Arc::clone(bridge);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_millis(TICK_MS));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = bridge.stop.cancelled() => break,
                _ = ticks.tick() => {}
            }
            if !bridge.hub.has_clients() {
                continue;
            }
            let mut feed = bridge.overviews.inner.lock().await;
            let age = convert::now_ms() - feed.built_ms;
            let dirty = bridge.overviews.dirty.load(Ordering::Acquire);
            if (0..QUIET_REFRESH_MS).contains(&age) && !(dirty && age >= PUBLISH_INTERVAL_MS) {
                continue;
            }
            if let Err(failure) = refresh(&bridge, &mut feed, false).await {
                eprintln!(
                    "windagent-runtime-host: api v4: overview: {}",
                    failure.message
                );
            }
        }
    });
}

async fn get(bridge: &Bridge, _params: OverviewGetParams) -> Result<OverviewGetResult> {
    bridge.settled().await;
    approval::refresh(bridge).await?;
    let mut feed = bridge.overviews.inner.lock().await;
    let overview = refresh(bridge, &mut feed, true).await?;
    // Published under the same lock as the snapshot, so the watermark covers
    // every change the snapshot holds.
    let watermark = bridge.hub.watermark::<OverviewTopic>(None);
    Ok(OverviewGetResult {
        overview,
        watermark,
    })
}

/// Builds the overview and publishes it when it differs from the last event
/// and either `flush` is set (a snapshot is being taken) or a second passed.
async fn refresh(bridge: &Bridge, feed: &mut Feed, flush: bool) -> Result<Overview> {
    // Cleared before reading: a change during the read is looked at again.
    bridge.overviews.dirty.store(false, Ordering::Release);
    feed.built_ms = convert::now_ms();
    let overview = snapshot(bridge).await?;
    let text = serde_json::to_string(&overview).unwrap_or_default();
    let now = convert::now_ms();
    let due = flush || feed.last_ms == 0 || now - feed.last_ms >= PUBLISH_INTERVAL_MS;
    if feed.published.as_deref() != Some(text.as_str()) && due {
        bridge
            .hub
            .publish::<OverviewTopic>(None, &OverviewEvent::Updated(overview.clone()));
        feed.published = Some(text);
        feed.last_ms = now;
    }
    Ok(overview)
}

async fn snapshot(bridge: &Bridge) -> Result<Overview> {
    let orchestrations = orchestration::overview_runs(bridge).await?;
    let machines = vm::overview_machines(bridge)
        .await
        .into_iter()
        .map(|machine| MachineLoad {
            vm_id: machine.vm_id.map(VmId::from),
            name: machine.name,
            cpu_ratio: machine.cpu_ratio,
            memory_used_mib: SafeU64::new(machine.memory_used_mib),
            memory_total_mib: SafeU64::new(machine.memory_total_mib),
        })
        .collect();
    let (providers_enabled, providers_healthy) = model::overview_counts(&bridge.state);
    let (tokens_today, cost_today_usd) = tokens_today(bridge).await?;
    Ok(Overview {
        running_sessions: running_sessions(&bridge.state),
        pending_approvals: approval::pending_count(bridge),
        unread_notifications: notification::unread_count(bridge),
        orchestrations,
        machines,
        providers_enabled,
        providers_healthy,
        tokens_today,
        cost_today_usd,
    })
}

/// Original conversations with a turn that is queued or running right now;
/// worker, sub-agent and background sessions are left out.
fn running_sessions(state: &windagent_host_sessions::sessions::Sessions) -> Vec<SessionId> {
    let sessions = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut running: Vec<SessionId> = sessions
        .into_iter()
        .filter(|actor| {
            let original = actor.session.parent_session_id().ok().flatten().is_none()
                && !actor.session.is_background()
                && actor.session.kind().ok() == Some(windagent_session_api::log::SessionKind::Main);
            original
                && actor.session.turns().is_ok_and(|turns| {
                    turns.iter().any(|turn| {
                        matches!(
                            turn.state,
                            windagent_session_api::TurnState::Queued
                                | windagent_session_api::TurnState::Running
                        )
                    })
                })
        })
        .map(|actor| SessionId::from(actor.session.id().as_str()))
        .collect();
    running.sort_by(|left, right| left.as_str().cmp(right.as_str()));
    running
}

/// Tokens and cost since midnight in the host's local time, from the usage
/// ledger (the same rows as `usage.summary`).
async fn tokens_today(bridge: &Bridge) -> Result<(SafeU64, String)> {
    let now = convert::now_ms();
    let offset = local_offset_minutes(now);
    let offset_ms = i64::from(offset) * 60_000;
    let from = now - (now + offset_ms).rem_euclid(DAY_MS);
    let to = from + DAY_MS;
    let summary = usage_ledger::usage_summary(
        &bridge.state,
        u64::try_from(from).unwrap_or(0),
        u64::try_from(to).unwrap_or(u64::MAX),
        offset,
    )
    .await
    .map_err(error::from_code)?;
    let tokens = summary
        .totals
        .tokens
        .input_tokens
        .saturating_add(summary.totals.tokens.output_tokens)
        .saturating_add(summary.totals.tokens.reasoning_tokens);
    Ok((SafeU64::new(tokens), summary.totals.cost_usd))
}

fn local_offset_minutes(now_ms: i64) -> i32 {
    let zone = jiff::tz::TimeZone::system();
    let Ok(timestamp) = jiff::Timestamp::from_second(now_ms.div_euclid(1000)) else {
        return 0;
    };
    i32::try_from(i64::from(zone.to_offset(timestamp).seconds()) / 60).unwrap_or(0)
}
