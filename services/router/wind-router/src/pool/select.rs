//! The pure half of credential selection: the candidate shape, the ordering, and
//! the small clock questions the eligibility sweep asks.
//!
//! Split out of the state machine so the ordering is readable on its own — the
//! one place a routing decision is actually made — and so the pool file has room
//! for the quota-window gate that now sits in the same pass. Nothing here touches
//! pool state; every function takes what it needs and returns a value.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use wind_model::domain::Timestamp;

use super::{CredentialConfig, GroupState, KeyState, PoolWaitReason};

/// Model slot of a whole-key cooldown: a rate limit with no model to blame.
pub(super) const MODEL_ANY: &str = "*";

/// Ceiling for the escalating cooldown of one `(key, model)`: the pool never
/// parks a model for longer, whatever `Retry-After` a provider invents. The
/// policy's `max_rate_limit_cooldown_ms` applies on top and can only tighten it.
///
/// ponytail: 5 minutes, ~4 doublings above the 30s default. The ceiling is that
/// a model a provider keeps refusing is re-probed every five minutes, forever.
/// Upgrade to a per-provider escalation curve (saturating, with a ceiling that
/// grows with the number of consecutive refusals) when a key that is down for
/// the day must stop burning a probe every five minutes.
pub const BACKOFF_MAX_COOLDOWN_MS: u64 = 300_000;

/// One `(key, model)` cooldown: when it lifts, how hard it was pushed, and
/// whether the first dispatch after it is still the single half-open probe.
///
/// `recovering` deliberately outlives `until_utc` — that is what makes the
/// post-cooldown dispatch a probe rather than a normal one. It is retired by the
/// attempt's own outcome on the key side, and by the probe dispatch itself on the
/// group side (a success must not lift a shared cooldown, or Phase 1's B5 comes
/// straight back).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ModelCooldown {
    pub until_utc: Option<Timestamp>,
    pub backoff_level: u8,
    pub recovering: bool,
}

/// One key that survived every eligibility filter, with the headroom the
/// ordering compares.
#[derive(Debug, Clone)]
pub(super) struct Candidate {
    pub credential_id: String,
    pub quota_group: String,
    pub priority: u32,
    pub in_flight: u32,
    /// In flight across the whole quota group: the headroom its limit has left.
    pub group_in_flight: u32,
    /// How scarce the group's quota window is, per-mille of its ceiling (lower
    /// = more window left). `0` for a group that declares no window: the pool
    /// holds no opinion there, so such a group ties with a fresh window instead
    /// of being ranked as if it had the most room in the fleet.
    pub window_scarcity: u64,
    pub probe: bool,
}

/// The sort key of one candidate. ADR-016 §5 steps 5-6: ascending `priority`,
/// then the quota unit with the most headroom, then the key with the fewest
/// requests in flight. Comparing the tuple lexicographically *is* that chain, so
/// there is one order and not two; `window_scarcity` sits ahead of the in-flight
/// counts so the group with the most window left is preferred among equally
/// prioritized candidates (Phase 5 §6.4).
fn order_key(candidate: &Candidate) -> (u32, u64, u32, u32) {
    (
        candidate.priority,
        candidate.window_scarcity,
        candidate.group_in_flight,
        candidate.in_flight,
    )
}

/// Re-check moment for a wait whose only blocker is concurrency.
///
/// A slot release is an event delivered by the pool's notify handle, so this is
/// only the lost-wake-up safety net — never `now`, which would make the caller
/// re-acquire (and re-persist) as fast as it polls.
///
/// ponytail: fixed 250 ms, the pool carries no release estimate. Raise it (never
/// lower it) if 4 Hz per parked request is still hot, and delete the whole
/// re-check once the caller can park until the next release event instead of
/// reading a deadline out of an `AcquireOutcome::Wait`.
pub(super) const CONCURRENCY_RECHECK_MS: i64 = 250;

pub(super) fn record_wait(
    waiting: &mut Option<(Timestamp, PoolWaitReason)>,
    at: Timestamp,
    reason: PoolWaitReason,
) {
    // Only deadline-bearing skips reach this: the minimum of the candidates'
    // deadlines. Concurrency must NOT be recorded here — `at` would be `now`.
    match waiting {
        Some((current, _)) if *current <= at => {}
        _ => *waiting = Some((at, reason)),
    }
}

/// The earliest moment a retry can succeed: the latest deadline among the ones
/// that are still active, or `None` when nothing is cooling.
pub(super) fn active_cooldown<const N: usize>(
    deadlines: [Option<Timestamp>; N],
    now: Timestamp,
) -> Option<Timestamp> {
    deadlines
        .into_iter()
        .flatten()
        .filter(|deadline| now < *deadline)
        .max()
}

/// Remember the earliest quota reset among the groups that are out of window.
pub(super) fn record_quota_reset(reset: &mut Option<Timestamp>, at: Timestamp) {
    match reset {
        Some(current) if *current <= at => {}
        _ => *reset = Some(at),
    }
}

pub(super) fn reclaim_expired_probe(key: &mut KeyState, group: &mut GroupState, now: Timestamp) {
    if key.probe_in_flight
        && key
            .probe_lease_expires_at_utc
            .is_none_or(|expires| now >= expires)
    {
        key.probe_in_flight = false;
        key.probe_lease_expires_at_utc = None;
        key.active_in_flight = key.active_in_flight.saturating_sub(1);
    }
    if group.probe_in_flight
        && group
            .probe_lease_expires_at_utc
            .is_none_or(|expires| now >= expires)
    {
        group.probe_in_flight = false;
        group.probe_lease_expires_at_utc = None;
        group.active_in_flight = group.active_in_flight.saturating_sub(1);
    }
}

/// Summed concurrency ceiling per quota group: keys in one group share the
/// group's limit, so the group's capacity is the sum of its keys'.
pub(super) fn group_limits(configs: &[CredentialConfig]) -> HashMap<String, u32> {
    let mut limits: HashMap<String, u32> = HashMap::new();
    for config in configs.iter().filter(|config| config.enabled) {
        let entry = limits.entry(config.quota_group.clone()).or_insert(0);
        *entry = entry.saturating_add(config.concurrency_limit.max(1));
    }
    limits
}

/// ADR-016 §5 steps 5-6 as a single ordering, then round-robin over whatever is
/// still tied.
pub(super) fn choose_candidate(candidates: &[Candidate], rr: &AtomicU64) -> Candidate {
    let best = candidates
        .iter()
        .map(order_key)
        .min()
        .unwrap_or((0, 0, 0, 0));
    let tied: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| order_key(candidate) == best)
        .collect();
    let rotate = rr.fetch_add(1, Ordering::Relaxed) % tied.len().max(1) as u64;
    tied[rotate as usize].clone()
}

pub(super) fn far_future() -> Timestamp {
    Timestamp::parse("9999-12-31T23:59:59Z").expect("sentinel timestamp parses")
}
