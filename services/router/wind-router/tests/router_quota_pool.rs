//! Phase 3 — credential pool and quota coordination (ADR-017 §3.4, §6).
//!
//! The seven mandatory scenarios from `docs/adr/ADR-016-model-cost-access-policy.md` §4:
//!
//! 1. 429 on one key switches to an independent key immediately
//! 2. keys sharing a quota group receive the shared cooldown
//! 3. every credential cooling -> `WaitingRetry`, then automatic success
//! 4. an auth failure quarantines only that key; the provider stays up
//! 5. concurrent requests never exceed the configured key concurrency
//! 6. a half-open probe is single-flight and its lease auto-revokes
//! 7. the audit trail and attempt history expose only `credential_id`
//!
//! Selection scenarios run against the pool directly (deterministic clocks);
//! the waiting, concurrency and audit scenarios also run through the full
//! `RouterService` over a file-backed store.
//!
//! Phase 5 §6.2 adds the per-`(key, model)` granularity: a rate limit parks the
//! model that was refused, not the whole key, and repeated refusals escalate
//! through a backoff level until a success resets it.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::application::{AttemptRecord, GatewayConsumer, GatewayError, GatewayOutcome};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, GenerationOptions, ModelRequest, ModelResponse, ModelStreamEvent,
    ProviderErrorKind, ProviderMetadata, RequestTimeouts, Timestamp, Usage,
};
use wind_router::pool::{model_allowed, AUDIT_CAPACITY, BACKOFF_MAX_COOLDOWN_MS};
use wind_router::{
    AcquireOutcome, CreateRequest, CredentialConfig, CredentialLease, CredentialPool, PoolError,
    PoolWaitReason, QuotaPolicy, RequestBudget, RequestState, RouterBackend, RouterService,
};

fn ts(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

fn cred(id: &str, provider: &str, group: &str) -> CredentialConfig {
    CredentialConfig::new(id, format!("env://{id}_KEY"), provider, group)
}

fn lease(
    pool: &CredentialPool,
    model: &str,
    provider: Option<&str>,
    now: Timestamp,
) -> CredentialLease {
    match pool.acquire(model, provider, now) {
        AcquireOutcome::Acquired(lease) => lease,
        other => panic!("expected an acquired lease, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 1. 429 on one key switches to an independent key immediately
// ---------------------------------------------------------------------------

#[test]
fn rate_limited_key_switches_to_an_independent_key() {
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01").with_priority(0),
        cred("cred_kira_02", "kira", "kira:key_02").with_priority(1),
    ]);
    let now = ts(1_800_000_000);

    let first = lease(&pool, "qwen3.8-flash", Some("kira"), now);
    assert_eq!(first.credential_id(), "cred_kira_01");

    pool.record_rate_limit(first.credential_id(), Some(10_000), now);

    // The independent key is selected at the same instant.
    let second = lease(&pool, "qwen3.8-flash", Some("kira"), now);
    assert_eq!(second.credential_id(), "cred_kira_02");

    // The rate-limited key stays cooling; the independent key does not.
    let first_snapshot = pool.snapshot("cred_kira_01").unwrap();
    assert_eq!(
        first_snapshot.cooldown_until_utc,
        Some(now.plus_millis(10_000).unwrap())
    );
    assert!(pool
        .snapshot("cred_kira_02")
        .unwrap()
        .cooldown_until_utc
        .is_none());

    drop(first);
    let audit = pool.audit_events();
    assert!(audit
        .iter()
        .any(|event| event.credential_id == "cred_kira_01"
            && event.action.as_str() == "rate_limited"));
    assert!(audit
        .iter()
        .any(|event| event.credential_id == "cred_kira_02" && event.action.as_str() == "selected"));
}

// ---------------------------------------------------------------------------
// 2. Keys sharing a quota group receive the shared cooldown
// ---------------------------------------------------------------------------

#[test]
fn shared_quota_group_receives_a_common_cooldown() {
    let pool = CredentialPool::new(vec![
        cred("gcp_a", "google", "gcp:project_a"),
        cred("gcp_b", "google", "gcp:project_a"),
    ]);
    let now = ts(1_800_000_000);

    let first = lease(&pool, "gemini", Some("google"), now);
    pool.record_rate_limit(first.credential_id(), Some(10_000), now);

    // Both keys of the group are cooling: the pool reports the shared retry
    // moment instead of handing out the sibling key early.
    match pool.acquire("gemini", Some("google"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason: PoolWaitReason::Cooldown,
        } => assert_eq!(
            next_eligible_at_utc,
            now.plus_millis(10_000).unwrap(),
            "the shared Retry-After is honoured exactly"
        ),
        other => panic!("expected a shared cooldown, got {other:?}"),
    }
    match pool.acquire("gemini", Some("google"), now.plus_millis(9_999).unwrap()) {
        AcquireOutcome::Wait {
            reason: PoolWaitReason::Cooldown,
            ..
        } => {}
        other => {
            panic!("no key may be selectable before the shared cooldown elapses, got {other:?}")
        }
    }

    // A different project (independent quota group) is unaffected.
    let independent = CredentialPool::new(vec![
        cred("gcp_a", "google", "gcp:project_a"),
        cred("gcp_c", "google", "gcp:project_b"),
    ]);
    independent.record_rate_limit("gcp_a", Some(10_000), now);
    let other_project = lease(&independent, "gemini", Some("google"), now);
    assert_eq!(other_project.credential_id(), "gcp_c");
}

#[test]
fn success_on_one_key_never_clears_a_shared_quota_group_cooldown() {
    let pool = CredentialPool::new(vec![
        cred("gcp_a", "google", "gcp:project_a"),
        cred("gcp_b", "google", "gcp:project_a"),
    ]);
    let now = ts(1_800_000_000);
    let until = now.plus_millis(10_000).unwrap();

    // gcp_a is already dispatched when gcp_b is refused by the shared quota.
    let in_flight = lease(&pool, "gemini", Some("google"), now);
    assert_eq!(in_flight.credential_id(), "gcp_a");
    pool.record_rate_limit("gcp_b", Some(10_000), now);
    assert_eq!(
        pool.group_snapshot("gcp:project_a")
            .unwrap()
            .cooldown_until_utc,
        Some(until)
    );

    // gcp_a succeeds: the dispatched key recovers, the shared quota does not.
    pool.record_success(in_flight.credential_id(), now);
    assert!(
        pool.snapshot("gcp_a").unwrap().cooldown_until_utc.is_none(),
        "the dispatched key recovers"
    );
    assert_eq!(
        pool.group_snapshot("gcp:project_a")
            .unwrap()
            .cooldown_until_utc,
        Some(until),
        "one key's success must not lift the quota shared by the whole group"
    );

    // gcp_b stays parked: the retry moment is the shared cooldown deadline, and
    // no key of the group is selectable before it.
    match pool.acquire("gemini", Some("google"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason: PoolWaitReason::Cooldown,
        } => assert_eq!(next_eligible_at_utc, until, "the group still waits"),
        other => panic!("gcp_b must not be handed out during the shared cooldown, got {other:?}"),
    }

    // gcp_a still holds its slot, so the group recovers through gcp_b.
    match pool.acquire("gemini", Some("google"), until) {
        AcquireOutcome::Acquired(recovered) => {
            assert_eq!(recovered.credential_id(), "gcp_b");
        }
        other => panic!("the group recovers once its cooldown elapses, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 2b. Phase 5 §6.2 — the cooldown is per `(key, model)`, and it escalates
// ---------------------------------------------------------------------------

/// The headline of §6.2: a 429 is evidence about the model that was refused, so
/// the same key must keep serving its other models. Before this change the
/// cooldown was keyed on the credential alone and this key went dark for every
/// model at once.
#[test]
fn a_rate_limited_model_leaves_its_sibling_model_on_the_same_key_in_service() {
    const REFUSED: &str = "qwen3.8-pro";
    const SIBLING: &str = "qwen3.8-flash";
    let pool = CredentialPool::new(vec![cred("cred_kira_01", "kira", "kira:key_01")]);
    let now = ts(1_800_000_000);
    let until = now.plus_millis(10_000).unwrap();

    let refused_lease = lease(&pool, REFUSED, Some("kira"), now);
    assert_eq!(refused_lease.credential_id(), "cred_kira_01");
    pool.record_rate_limit_for_model("cred_kira_01", REFUSED, Some(10_000), now);
    drop(refused_lease);

    // The whole point: the key is still usable, at the same instant, for a model
    // that was never refused.
    let sibling = lease(&pool, SIBLING, Some("kira"), now);
    assert_eq!(sibling.credential_id(), "cred_kira_01");
    drop(sibling);

    // The refused model is the one that waits, for exactly the reported retry.
    match pool.acquire(REFUSED, Some("kira"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::Cooldown);
            assert_eq!(next_eligible_at_utc, until);
        }
        other => panic!("the refused model must be parked, got {other:?}"),
    }

    // The group-wide cooldown slot is NOT set: a model-scoped 429 is not evidence
    // about the group's other models. It does, however, set the group's cooldown
    // FOR THAT MODEL (see the next test) — a shared quota is per (account, model),
    // so the sibling key is stopped for the refused model and left alone for the
    // rest.
    assert!(
        pool.group_snapshot("kira:key_01")
            .unwrap()
            .cooldown_until_utc
            .is_none(),
        "a model-scoped rate limit must not cool the whole quota group"
    );
}

/// A quota group shares one upstream quota, and a provider's quota is per
/// (account, model). So a 429 on model X must stop the SIBLING KEY of the group
/// for X — otherwise the group keeps hammering the model that just refused it,
/// which is exactly what the group cooldown exists to prevent — while leaving
/// the group's other models in service.
#[test]
fn a_model_scoped_rate_limit_stops_the_whole_group_for_that_model_only() {
    const REFUSED: &str = "qwen3.8-pro";
    const SIBLING: &str = "qwen3.8-flash";
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01"),
        cred("cred_kira_02", "kira", "kira:key_01"),
    ]);
    let now = ts(1_800_000_000);
    let until = now.plus_millis(10_000).unwrap();

    let refused = lease(&pool, REFUSED, Some("kira"), now);
    let refused_key = refused.credential_id().to_string();
    pool.record_rate_limit_for_model(&refused_key, REFUSED, Some(10_000), now);
    drop(refused);

    // The sibling key of the SAME group is parked for the refused model: it
    // shares the quota that just refused us.
    match pool.acquire(REFUSED, Some("kira"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::Cooldown);
            assert_eq!(next_eligible_at_utc, until);
        }
        other => panic!("the whole group must be parked for the refused model, got {other:?}"),
    }

    // But the group's other models keep serving, on either key. Which key the
    // chooser hands out is a rotation, not part of this invariant.
    for _ in 0..2 {
        let sibling = lease(&pool, SIBLING, Some("kira"), now);
        assert!(
            sibling.credential_id() == "cred_kira_01" || sibling.credential_id() == "cred_kira_02",
            "a group key must still serve the sibling model, got {}",
            sibling.credential_id()
        );
        drop(sibling);
    }

    // And a success on the sibling model must not lift the refused model's
    // group cooldown — that is the Phase 1 B5 rule, now per model.
    pool.record_success_for_model("cred_kira_02", SIBLING, now);
    assert!(
        matches!(
            pool.acquire(REFUSED, Some("kira"), now),
            AcquireOutcome::Wait {
                reason: PoolWaitReason::Cooldown,
                ..
            }
        ),
        "a success on another model must not clear the refused model's group cooldown"
    );
}

/// The group's per-model `recovering` flag is a ONE-SHOT: it makes the first
/// dispatch after a shared cooldown the single half-open probe, and that dispatch
/// consumes it.
///
/// It cannot be cleared by a success — that is the Phase 1 B5 rule, a success on
/// key A must not lift what key B's 429 said about the shared quota — so the
/// dispatch itself has to clear it. Before that, nothing did: one 429 left the
/// model probe-gated for the life of the process, so every later dispatch for it
/// was serialised behind a fresh probe lease.
#[test]
fn the_shared_group_probe_is_a_one_shot_and_does_not_gate_the_model_forever() {
    const REFUSED: &str = "qwen3.8-pro";
    let policy = QuotaPolicy {
        probe_lease_ms: 1_000,
        ..QuotaPolicy::default()
    };
    let pool = CredentialPool::with_policy(
        vec![cred("cred_kira_01", "kira", "kira:shared").with_concurrency_limit(4)],
        policy,
    );
    let now = ts(1_800_000_000);
    pool.record_rate_limit_for_model("cred_kira_01", REFUSED, Some(1_000), now);

    // Cooldown elapsed: the first dispatch is the probe. That dispatch is what
    // consumes the group's flag.
    let after = now.plus_millis(1_001).unwrap();
    let probe = lease(&pool, REFUSED, Some("kira"), after);
    assert!(
        probe.is_probe(),
        "the first post-cooldown dispatch is a probe"
    );
    drop(probe);

    // The probe succeeded, so the key's own cooldown entry is retired. The key
    // side is now clean — and the group's mirror must be too, otherwise the
    // model stays probe-gated for the life of the process.
    pool.record_success_for_model("cred_kira_01", REFUSED, after);

    let later = after.plus_millis(2_000).unwrap();
    let normal = lease(&pool, REFUSED, Some("kira"), later);
    assert!(
        !normal.is_probe(),
        "the shared probe is one-shot: after it succeeds the model is not a probe again"
    );
    drop(normal);

    // And it is genuinely concurrent again, not serialised behind a lease.
    let first = lease(&pool, REFUSED, Some("kira"), later);
    let second = pool.acquire(REFUSED, Some("kira"), later);
    assert!(
        matches!(second, AcquireOutcome::Acquired(_)),
        "the model must be back to normal concurrency, got {second:?}"
    );
    drop(first);
}

/// The single post-cooldown probe belongs to the model that was refused. A
/// sibling model is not recovering, so it is dispatched normally on the same
/// key, and the refused model still gets exactly one lease.
#[test]
fn only_the_refused_model_takes_the_post_cooldown_probe_lease() {
    const REFUSED: &str = "qwen3.8-pro";
    const SIBLING: &str = "qwen3.8-flash";
    let policy = QuotaPolicy {
        probe_lease_ms: 1_000,
        ..QuotaPolicy::default()
    };
    let pool = CredentialPool::with_policy(
        vec![cred("cred_kira_01", "kira", "kira:key_01").with_concurrency_limit(4)],
        policy,
    );
    let now = ts(1_800_000_000);
    pool.record_rate_limit_for_model("cred_kira_01", REFUSED, Some(1_000), now);

    // Inside the cooldown the refused model waits...
    match pool.acquire(REFUSED, Some("kira"), now) {
        AcquireOutcome::Wait {
            reason: PoolWaitReason::Cooldown,
            next_eligible_at_utc,
        } => assert_eq!(next_eligible_at_utc, now.plus_millis(1_000).unwrap()),
        other => panic!("the refused model must wait, got {other:?}"),
    }
    // ...while a model that was never refused is already back in service.
    let inside = lease(&pool, SIBLING, Some("kira"), now);
    assert!(!inside.is_probe());
    drop(inside);

    let after = now.plus_millis(1_001).unwrap();
    let probe = lease(&pool, REFUSED, Some("kira"), after);
    assert!(probe.is_probe(), "the refused model re-enters as a probe");
    let sibling = lease(&pool, SIBLING, Some("kira"), after);
    assert!(
        !sibling.is_probe(),
        "a model that was never refused is not a probe"
    );

    // Still single-flight: the refused model's second request waits for the
    // probe lease, it does not open a second probe.
    match pool.acquire(REFUSED, Some("kira"), after) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::ProbeLease);
            assert_eq!(next_eligible_at_utc, after.plus_millis(1_000).unwrap());
        }
        other => panic!("the probe lease must stay single-flight, got {other:?}"),
    }
}

/// A key that keeps being refused must back off progressively, and the level has
/// to survive the cooldown it produced — otherwise every retry starts again from
/// the base wait and a dead key is re-probed forever.
#[test]
fn repeated_rate_limits_escalate_the_cooldown_and_clamp_at_the_cap() {
    const MODEL: &str = "qwen3.8-pro";
    let pool = CredentialPool::new(vec![cred("cred_kira_01", "kira", "kira:key_01")]);
    let now = ts(1_800_000_000);
    let policy = QuotaPolicy::default();
    let base = policy.default_rate_limit_cooldown_ms;
    let cap = BACKOFF_MAX_COOLDOWN_MS.min(policy.max_rate_limit_cooldown_ms);

    // Each refusal arrives the moment the previous cooldown elapsed.
    let mut at = now;
    let mut wait = 0;
    for level in 1..=8 {
        wait = (base << (level - 1)).min(cap);
        at = at.plus_millis(wait as i64).unwrap();
        pool.record_rate_limit_for_model("cred_kira_01", MODEL, None, at);
        assert_eq!(
            pool.snapshot("cred_kira_01").unwrap().cooldown_until_utc,
            Some(at.plus_millis(wait as i64).unwrap()),
            "level {level} must wait {wait} ms (base {base} doubled {level}x)"
        );
    }
    assert_eq!(
        wait, cap,
        "the escalation clamps at the cap, it never passes it"
    );

    // A success is the only thing that resets the level: the next refusal starts
    // from the base again instead of from the clamped ceiling.
    pool.record_success_for_model("cred_kira_01", MODEL, at);
    pool.record_rate_limit_for_model("cred_kira_01", MODEL, None, at);
    assert_eq!(
        pool.snapshot("cred_kira_01").unwrap().cooldown_until_utc,
        Some(at.plus_millis(base as i64).unwrap()),
        "a success must reset the backoff level to 0"
    );
}

/// The Phase 1 B5 rule, generalised: a success clears exactly the `(key, model)`
/// it proves something about, and never the quota group the key shares.
#[test]
fn a_model_scoped_success_clears_only_that_model_and_never_the_group() {
    const REFUSED: &str = "qwen3.8-pro";
    const OTHER: &str = "qwen3.8-code";
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:shared"),
        cred("cred_kira_02", "kira", "kira:shared"),
    ]);
    let now = ts(1_800_000_000);
    let until = now.plus_millis(10_000).unwrap();

    // One model-scoped refusal on key 01, one unattributed refusal on key 02 —
    // the second is what cools the quota group the two keys share.
    pool.record_rate_limit_for_model("cred_kira_01", REFUSED, Some(10_000), now);
    pool.record_rate_limit("cred_kira_02", Some(10_000), now);
    assert_eq!(
        pool.snapshot("cred_kira_01").unwrap().cooldown_until_utc,
        Some(until)
    );
    assert_eq!(
        pool.group_snapshot("kira:shared")
            .unwrap()
            .cooldown_until_utc,
        Some(until)
    );

    // A success on a sibling model of the same key clears nothing: it is not
    // evidence about the refused model, and never about the shared quota.
    pool.record_success_for_model("cred_kira_01", OTHER, now);
    assert_eq!(
        pool.snapshot("cred_kira_01").unwrap().cooldown_until_utc,
        Some(until),
        "a success on another model must not lift this model's cooldown"
    );
    assert_eq!(
        pool.group_snapshot("kira:shared")
            .unwrap()
            .cooldown_until_utc,
        Some(until)
    );

    // A success on the refused model itself recovers exactly that `(key, model)`.
    pool.record_success_for_model("cred_kira_01", REFUSED, now);
    assert!(
        pool.snapshot("cred_kira_01")
            .unwrap()
            .cooldown_until_utc
            .is_none(),
        "the model's own cooldown is cleared"
    );
    assert_eq!(
        pool.group_snapshot("kira:shared")
            .unwrap()
            .cooldown_until_utc,
        Some(until),
        "a success must never lift the shared quota cooldown"
    );
}

/// A caller that cannot name the model keeps the pre-§6.2 behaviour: the whole
/// key cools, for every model, and so does the quota group it shares. That is
/// the conservative reading, and every production call site still takes it.
#[test]
fn a_rate_limit_without_a_model_still_parks_the_whole_key_and_its_quota_group() {
    let pool = CredentialPool::new(vec![
        cred("gcp_a", "google", "gcp:project_a"),
        cred("gcp_b", "google", "gcp:project_a"),
    ]);
    let now = ts(1_800_000_000);
    let until = now.plus_millis(10_000).unwrap();

    pool.record_rate_limit("gcp_a", Some(10_000), now);
    assert_eq!(
        pool.snapshot("gcp_a").unwrap().cooldown_until_utc,
        Some(until)
    );
    assert_eq!(
        pool.group_snapshot("gcp:project_a")
            .unwrap()
            .cooldown_until_utc,
        Some(until),
        "an unattributed 429 still cools the shared quota"
    );
    for model in ["gemini-pro", "gemini-flash"] {
        match pool.acquire(model, Some("google"), now) {
            AcquireOutcome::Wait {
                reason: PoolWaitReason::Cooldown,
                next_eligible_at_utc,
            } => assert_eq!(next_eligible_at_utc, until, "{model} must wait too"),
            other => panic!("{model} must wait without a model to blame, got {other:?}"),
        }
    }
}

/// §6.2's third clause: among candidates of equal priority the pool must prefer
/// the quota unit that still has headroom, not just the key with the fewest
/// requests in flight.
///
/// `busy_01` is at its key limit and drops out, so the next choice is between an
/// idle key of the group that already carries one request (`busy_02`, key
/// in-flight 0) and an idle key of an untouched group. Both keys are equally idle;
/// only the group's headroom differs, which is what the ordering must see.
#[test]
fn acquire_prefers_the_quota_group_that_still_has_headroom() {
    let pool = CredentialPool::new(vec![
        cred("busy_01", "kira", "kira:busy").with_concurrency_limit(1),
        cred("busy_02", "kira", "kira:busy").with_concurrency_limit(1),
        cred("busy_03", "kira", "kira:busy").with_concurrency_limit(2),
        cred("idle_01", "kira", "kira:idle").with_concurrency_limit(2),
    ]);
    let now = ts(1_800_000_000);

    let held = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(held.credential_id(), "busy_01");
    assert_eq!(
        pool.group_snapshot("kira:busy").unwrap().active_in_flight,
        1
    );

    for _ in 0..2 {
        let next = lease(&pool, "qwen", Some("kira"), now);
        assert_eq!(
            next.credential_id(),
            "idle_01",
            "the emptier quota group must win over an idle key of a loaded one"
        );
        drop(next);
    }
    drop(held);
}

// ---------------------------------------------------------------------------
// 3. Every credential cooling -> WaitingRetry -> automatic success
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_keys_cooling_wait_then_resume_successfully() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:shared").with_concurrency_limit(1)
    ]);
    let now = Timestamp::now_utc();
    pool.record_rate_limit("cred_kira_01", Some(1_000), now);

    let calls = Arc::new(AtomicU32::new(0));
    let backend = text_backend("resumed", Arc::clone(&calls));
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(pool.clone()),
    );

    let request = create_request("mreq_wait", "idem-wait", "hello", Some(5_000), "kira");
    service.submit(&request).unwrap();

    // Observe the request parked in WaitingRetry with the computed retry time.
    let waiting = wait_for(&service, "mreq_wait", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;
    let eligible = waiting.next_eligible_at_utc.expect("retry time recorded");
    assert!(eligible > now, "the retry time is in the future");
    assert_eq!(
        waiting.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::RateLimit)
    );

    let terminal = wait_for(&service, "mreq_wait", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.final_response.unwrap().text, "resumed");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_budget_for_cooldown_reports_rate_limit_exhausted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![cred("cred_kira_01", "kira", "kira:shared")]);
    pool.record_rate_limit("cred_kira_01", Some(5_000), Timestamp::now_utc());

    let calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("must-not-run", Arc::clone(&calls)), None, &db)
            .unwrap()
            .with_pool(pool),
    );

    // The cooldown outlives the request budget: the pool reports a concrete
    // RateLimitExhausted error instead of dispatching.
    let request = create_request(
        "mreq_exhausted",
        "idem-exhausted",
        "hello",
        Some(200),
        "kira",
    );
    service.submit(&request).unwrap();

    let terminal = wait_for(&service, "mreq_exhausted", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    let error = terminal.error.expect("failure recorded");
    assert_eq!(error.kind, ProviderErrorKind::RateLimit);
    assert!(error.message_safe.contains("RateLimitExhausted"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// 4. Auth failure quarantines only the key, not the provider
// ---------------------------------------------------------------------------

#[test]
fn auth_failure_quarantines_one_key_and_uses_another() {
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01").with_priority(0),
        cred("cred_kira_02", "kira", "kira:key_02").with_priority(1),
    ]);
    let now = ts(1_800_000_000);

    let first = lease(&pool, "qwen", Some("kira"), now);
    pool.record_auth_failure(first.credential_id(), now);
    drop(first);

    let snapshot = pool.snapshot("cred_kira_01").unwrap();
    assert!(
        snapshot.quarantined_auth_failure,
        "the failing key is isolated"
    );

    // The provider is not down: the sibling key is still selected.
    let replacement = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(replacement.credential_id(), "cred_kira_02");

    // Operator override lifts the quarantine.
    pool.clear_quarantine("cred_kira_01");
    assert!(
        !pool
            .snapshot("cred_kira_01")
            .unwrap()
            .quarantined_auth_failure
    );
}

/// A 401 and a 429 are different facts, and isolating the key for the first must
/// not erase the evidence from the second: a key that was rate-limited and *then*
/// rejected on auth keeps its `(key, model)` backoff level and its `recovering`
/// flag, so the first dispatch after the quarantine lifts is still the single
/// half-open probe, and the next refusal escalates instead of restarting.
#[test]
fn an_auth_quarantine_preserves_the_rate_limit_cooldown_and_its_probe() {
    const MODEL: &str = "qwen3.8-pro";
    const KEY: &str = "cred_kira_01";
    let policy = QuotaPolicy {
        default_rate_limit_cooldown_ms: 500,
        auth_quarantine_ms: 2_000,
        probe_lease_ms: 1_000,
        ..QuotaPolicy::default()
    };
    // Concurrency 4 so a lost probe cannot hide behind a full key: the assertion
    // is about how many leases the pool hands out, not about the slot count.
    let pool = CredentialPool::with_policy(
        vec![cred(KEY, "kira", "kira:key_01").with_concurrency_limit(4)],
        policy,
    );
    let now = ts(1_800_000_000);

    // Two refusals on the same `(key, model)`: level 2, so the cooldown is
    // `base * 2` and ends at `now + 1_500`.
    pool.record_rate_limit_for_model(KEY, MODEL, None, now);
    let escalated = now.plus_millis(500).unwrap();
    pool.record_rate_limit_for_model(KEY, MODEL, None, escalated);
    // The broken secret is discovered on the very next dispatch, after that
    // cooldown has elapsed.
    pool.record_auth_failure(KEY, escalated);
    let lifted = now.plus_millis(2_501).unwrap();

    // The quarantine still blocks on its own: keeping the cooldowns cannot make
    // a quarantined key selectable, because `acquire` drops it before it ever
    // looks at a cooldown.
    match pool.acquire(MODEL, Some("kira"), now.plus_millis(1_501).unwrap()) {
        AcquireOutcome::Unavailable { .. } => {}
        other => panic!("a quarantined key must not be handed out, got {other:?}"),
    }

    // Quarantine lifted: exactly one lease, and it is the half-open probe.
    let probe = lease(&pool, MODEL, Some("kira"), lifted);
    assert!(
        probe.is_probe(),
        "the first dispatch after the quarantine lifts is still the probe"
    );
    // Single flight: the second request waits for the lease, it does not open a
    // second dispatch at the same instant.
    match pool.acquire(MODEL, Some("kira"), lifted) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::ProbeLease);
            assert_eq!(next_eligible_at_utc, lifted.plus_millis(1_000).unwrap());
        }
        other => panic!("the probe lease must stay single-flight, got {other:?}"),
    }
    drop(probe);

    // The escalation survived the quarantine as well: the next refusal on this
    // `(key, model)` is level 3 (`base * 4`), not a fresh level 1.
    let again = lifted.plus_millis(1_000).unwrap();
    pool.record_rate_limit_for_model(KEY, MODEL, None, again);
    match pool.acquire(MODEL, Some("kira"), again) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::Cooldown);
            assert_eq!(
                next_eligible_at_utc,
                again.plus_millis(2_000).unwrap(),
                "the backoff level must survive the auth quarantine"
            );
        }
        other => panic!("a refusal must park the model again, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 5. Concurrency limit
// ---------------------------------------------------------------------------

#[test]
fn concurrency_limit_parks_the_third_request_until_a_slot_frees() {
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01").with_concurrency_limit(2)
    ]);
    let now = ts(1_800_000_000);

    let first = lease(&pool, "qwen", Some("kira"), now);
    let second = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(pool.snapshot("cred_kira_01").unwrap().active_in_flight, 2);

    match pool.acquire("qwen", Some("kira"), now) {
        AcquireOutcome::Wait {
            reason: PoolWaitReason::Concurrency,
            ..
        } => {}
        other => panic!("expected a concurrency wait, got {other:?}"),
    }

    drop(first);
    let third = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(pool.snapshot("cred_kira_01").unwrap().active_in_flight, 2);
    drop(third);
    drop(second);
    assert_eq!(
        pool.snapshot("cred_kira_01").unwrap().active_in_flight,
        0,
        "every lease returns its slot"
    );
}

#[test]
fn concurrency_pressure_never_pulls_a_cooldown_wait_back_to_the_present() {
    // Invariant: a pool wait caused by CONCURRENCY must not turn into a busy
    // poll. `cred_kira_01` is at its ceiling (its slot frees as an event, with
    // no known time) while `cred_kira_02` is cooling for five minutes. The
    // concurrency skip must not win the minimum and report `now`, or the caller
    // re-polls at its own cadence for a cooldown that is minutes out.
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01").with_concurrency_limit(1),
        cred("cred_kira_02", "kira", "kira:key_02").with_concurrency_limit(1),
    ]);
    let now = ts(1_800_000_000);
    // The policy ceiling for a provider `Retry-After`, i.e. the longest real
    // cooldown the pool will ever report.
    let cooldown_ms: u64 = QuotaPolicy::default().max_rate_limit_cooldown_ms;

    let held = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(
        held.credential_id(),
        "cred_kira_01",
        "key 01 holds the slot"
    );
    pool.record_rate_limit("cred_kira_02", Some(cooldown_ms), now);
    let until = pool
        .snapshot("cred_kira_02")
        .unwrap()
        .cooldown_until_utc
        .expect("key 02 is cooling");
    assert_eq!(
        until,
        now.plus_millis(cooldown_ms as i64).unwrap(),
        "key 02 really is minutes away from eligible"
    );

    match pool.acquire("qwen", Some("kira"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_ne!(
                next_eligible_at_utc, now,
                "a concurrency skip must never report the present as the wake-up time"
            );
            assert_eq!(
                next_eligible_at_utc, until,
                "the earliest real deadline is what the caller waits for"
            );
            assert_eq!(reason, PoolWaitReason::Cooldown);
        }
        other => panic!("expected the cooldown deadline to win, got {other:?}"),
    }
    drop(held);
}

#[test]
fn a_concurrency_only_wait_reports_a_bounded_recheck_instead_of_the_present() {
    // The converse half of the same invariant: with no deadline among the
    // skipped candidates there is nothing to wait for, but the outcome still
    // must not claim a wake-up in the past (that is the busy poll) nor an
    // unbounded one (the request would park forever without a driver).
    let pool = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:key_01").with_concurrency_limit(1),
        cred("cred_kira_02", "kira", "kira:key_02").with_concurrency_limit(1),
    ]);
    let now = ts(1_800_000_000);

    let first = lease(&pool, "qwen", Some("kira"), now);
    let second = lease(&pool, "qwen", Some("kira"), now);
    assert_eq!(pool.snapshot("cred_kira_01").unwrap().active_in_flight, 1);
    assert_eq!(pool.snapshot("cred_kira_02").unwrap().active_in_flight, 1);

    match pool.acquire("qwen", Some("kira"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(reason, PoolWaitReason::Concurrency);
            assert!(
                next_eligible_at_utc > now,
                "the wait must not degenerate into an immediate re-poll, got {next_eligible_at_utc}"
            );
            assert!(
                next_eligible_at_utc <= now.plus_millis(1_000).unwrap(),
                "the re-check stays bounded (250ms by design) so the request cannot \
                 park forever while waiting for a slot, got {next_eligible_at_utc}"
            );
        }
        other => panic!("expected a concurrency wait, got {other:?}"),
    }

    drop(first);
    drop(second);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_never_exceed_the_key_limit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred("cred_scripted", "scripted", "scripted:key").with_concurrency_limit(2)
    ]);
    let current = Arc::new(AtomicU32::new(0));
    let max_seen = Arc::new(AtomicU32::new(0));
    let backend = counting_backend(
        Arc::clone(&current),
        Arc::clone(&max_seen),
        Duration::from_millis(150),
    );
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(pool),
    );

    for index in 0..3 {
        let request = create_request(
            &format!("mreq_conc_{index}"),
            &format!("idem-conc-{index}"),
            "hello",
            Some(5_000),
            "scripted",
        );
        service.submit(&request).unwrap();
    }

    for index in 0..3 {
        let id = format!("mreq_conc_{index}");
        let status = wait_for(&service, &id, |status| status.state.is_terminal()).await;
        assert_eq!(status.state, RequestState::Succeeded, "request {id}");
    }
    assert!(
        max_seen.load(Ordering::SeqCst) <= 2,
        "the configured concurrency limit of 2 must never be exceeded (saw {})",
        max_seen.load(Ordering::SeqCst)
    );
}

// ---------------------------------------------------------------------------
// 6. Half-open probe lease
// ---------------------------------------------------------------------------

#[test]
fn probe_lease_is_single_flight_and_auto_revokes() {
    let policy = QuotaPolicy {
        probe_lease_ms: 1_000,
        ..QuotaPolicy::default()
    };
    let pool = CredentialPool::with_policy(
        vec![cred("cred_kira_01", "kira", "kira:shared").with_concurrency_limit(1)],
        policy,
    );
    let now = ts(1_800_000_000);
    pool.record_rate_limit("cred_kira_01", Some(1_000), now);

    // Inside the cooldown: wait.
    match pool.acquire("qwen", Some("kira"), now) {
        AcquireOutcome::Wait {
            reason: PoolWaitReason::Cooldown,
            ..
        } => {}
        other => panic!("expected cooldown wait, got {other:?}"),
    }

    // Cooldown elapsed: exactly one probe lease.
    let probe_at = now.plus_millis(1_001).unwrap();
    let probe = lease(&pool, "qwen", Some("kira"), probe_at);
    assert!(
        probe.is_probe(),
        "the first post-cooldown dispatch is a probe"
    );
    let snapshot = pool.snapshot("cred_kira_01").unwrap();
    assert!(snapshot.probe_in_flight);
    assert_eq!(
        snapshot.probe_lease_expires_at_utc,
        probe_at.plus_millis(1_000)
    );

    // While the probe is live, a second request is blocked on the lease.
    match pool.acquire("qwen", Some("kira"), probe_at) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason: PoolWaitReason::ProbeLease,
        } => assert_eq!(
            next_eligible_at_utc,
            probe_at.plus_millis(1_000).unwrap(),
            "the waiter targets the probe lease expiry"
        ),
        other => panic!("expected a probe-lease wait, got {other:?}"),
    }

    // Simulate a crash: the lease is never released. After the lease timeout the
    // slot is reclaimed and a new probe is granted — it cannot stay stuck.
    std::mem::forget(probe);
    let after_timeout = probe_at.plus_millis(1_001).unwrap();
    let fresh = lease(&pool, "qwen", Some("kira"), after_timeout);
    assert!(fresh.is_probe(), "an expired probe lease is auto-revoked");
    assert_eq!(
        pool.snapshot("cred_kira_01").unwrap().active_in_flight,
        1,
        "the stale probe slot was reclaimed exactly once"
    );

    // A restart rebuilds the pool from configuration: no in-memory lease
    // survives, so the key is immediately selectable again.
    let restarted = CredentialPool::new(vec![
        cred("cred_kira_01", "kira", "kira:shared").with_concurrency_limit(1)
    ]);
    let after_restart = lease(&restarted, "qwen", Some("kira"), after_timeout);
    assert!(!after_restart.is_probe(), "restart clears all lease state");
}

// ---------------------------------------------------------------------------
// 7. Audit trail never leaks a secret
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audit_trail_exposes_only_credential_id() {
    const SECRET_REF: &str = "env://KIRA_API_KEY_1";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let config = CredentialConfig::new("cred_pool_07", SECRET_REF, "scripted", "kira:shared")
        .with_concurrency_limit(1);
    let pool = CredentialPool::new(vec![config]);
    let calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("ok", Arc::clone(&calls)), None, &db)
            .unwrap()
            .with_pool(pool.clone()),
    );

    let request = create_request(
        "mreq_secret",
        "idem-secret",
        "hello",
        Some(5_000),
        "scripted",
    );
    service.submit(&request).unwrap();
    wait_for(&service, "mreq_secret", |status| status.state.is_terminal()).await;

    // Attempt history stores the credential reference, never the secret.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let credential_ref: String = conn
        .query_row(
            "SELECT credential_ref FROM router_attempts WHERE request_id = ?1",
            ["mreq_secret"],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(credential_ref, "cred_pool_07");

    let blob: String = conn
        .query_row(
            "SELECT COALESCE((SELECT group_concat(payload_json, ' ') FROM router_requests), '') || \
             COALESCE((SELECT group_concat(event_json, ' ') FROM router_events), '') || \
             COALESCE((SELECT group_concat(credential_ref, ' ') FROM router_attempts), '')",
            [],
            |row| row.get(0),
        )
        .unwrap();

    let audit_text = format!("{:?}", pool.audit_events());
    assert!(audit_text.contains("cred_pool_07"));
    assert!(audit_text.contains("kira:shared"));

    for needle in [
        SECRET_REF,
        "KIRA_API_KEY_1",
        "sk-",
        "Bearer",
        "Authorization",
        "api_key",
    ] {
        assert!(
            !blob.contains(needle),
            "durable store leaked {needle:?}: {blob}"
        );
        assert!(
            !audit_text.contains(needle),
            "audit trail leaked {needle:?}: {audit_text}"
        );
    }
}

// ---------------------------------------------------------------------------
// 7b. The audit history is a bounded ring (Phase 4 H7)
// ---------------------------------------------------------------------------

/// The audit log grew for the life of the process with no reader to trim it, so
/// the pool now keeps the most recent [`AUDIT_CAPACITY`] events. A truncated
/// history must be *visible*: the retained rows are the recent ones, in
/// chronological order, and `audit_dropped()` counts what the ring threw away.
#[test]
fn the_audit_history_is_a_bounded_ring_that_reports_its_truncation() {
    let pool = CredentialPool::new(vec![cred("cred_kira_01", "kira", "kira:key_01")]);
    let first_at = ts(1_800_000_000);

    // Below the cap the log is complete, so a reader may believe it.
    pool.record_success("cred_kira_01", first_at);
    pool.record_success("cred_kira_01", first_at.plus_millis(1).unwrap());
    assert_eq!(pool.audit_dropped(), 0);
    assert_eq!(pool.audit_events().len(), 2);

    // One event per call, so the overflow is exactly one event.
    for index in 0..=(AUDIT_CAPACITY - 2) {
        pool.record_success(
            "cred_kira_01",
            first_at.plus_millis(2 + index as i64).unwrap(),
        );
    }
    let events = pool.audit_events();
    assert_eq!(
        events.len(),
        AUDIT_CAPACITY,
        "the audit history must be capped, not monotonic"
    );
    assert_eq!(
        pool.audit_dropped(),
        1,
        "truncation must be observable, not silent"
    );
    // Chronological order, oldest first, oldest surviving event included.
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].at_utc < pair[1].at_utc),
        "events must be returned oldest first"
    );
    assert_eq!(
        events[0].at_utc,
        first_at.plus_millis(1).unwrap(),
        "the retained window starts at the oldest surviving event"
    );
    assert_eq!(
        events[AUDIT_CAPACITY - 1].at_utc,
        first_at.plus_millis(AUDIT_CAPACITY as i64).unwrap(),
        "the newest event is always retained"
    );

    // The cap is invisible to dispatch: the key is still selectable and the
    // selection still lands in the ring.
    let lease = lease(
        &pool,
        "qwen",
        Some("kira"),
        first_at.plus_millis(10_000).unwrap(),
    );
    assert_eq!(lease.credential_id(), "cred_kira_01");
    assert_eq!(pool.audit_events().len(), AUDIT_CAPACITY);
    assert_eq!(pool.audit_dropped(), 2);
    drop(lease);
}

// ---------------------------------------------------------------------------
// 8. Selection primitives (moved out of `pool.rs` when it hit its size ceiling)
// ---------------------------------------------------------------------------

#[test]
fn globs_cover_exact_prefix_and_wildcard() {
    assert!(model_allowed(&[], "anything"));
    assert!(model_allowed(&["gpt-*".to_string()], "gpt-4o"));
    assert!(!model_allowed(&["gpt-*".to_string()], "claude-3"));
    assert!(model_allowed(&["claude-?".to_string()], "claude-3"));
    assert!(!model_allowed(&["claude-?".to_string()], "claude-35"));
    assert!(model_allowed(&["*".to_string()], "any/model"));
}

#[test]
fn priority_then_round_robin_balances_equal_keys() {
    let pool = CredentialPool::new(vec![
        cred("a", "p", "g").with_priority(1),
        cred("b", "p", "g").with_priority(1),
        cred("c", "p", "g").with_priority(2),
    ]);
    let now = ts(1_000);

    let mut seen = Vec::new();
    for _ in 0..4 {
        if let AcquireOutcome::Acquired(lease) = pool.acquire("m", Some("p"), now) {
            seen.push(lease.credential_id().to_string());
            lease.release();
        }
    }
    assert_eq!(seen, vec!["a", "b", "a", "b"], "priority 1 keys rotate");
}

#[test]
fn provider_and_model_constraints_filter_candidates() {
    let pool = CredentialPool::new(vec![
        cred("google_a", "google", "gcp:p1"),
        cred("kira_a", "kira", "kira:a"),
    ]);
    let now = ts(1_000);
    match pool.acquire("gpt-4o", Some("google"), now) {
        AcquireOutcome::Acquired(lease) => assert_eq!(lease.credential_id(), "google_a"),
        other => panic!("expected google_a, got {other:?}"),
    }
    match pool.acquire("gpt-4o", Some("missing"), now) {
        AcquireOutcome::Unavailable {
            error: PoolError::NoEligibleCredential { .. },
        } => {}
        other => panic!("expected no eligible credential, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Service-level helpers
// ---------------------------------------------------------------------------

type Runner = dyn Fn(
        &ModelRequest,
        &mut dyn GatewayConsumer,
        &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError>
    + Send
    + Sync;

struct FnBackend {
    runner: Box<Runner>,
}

impl FnBackend {
    fn new<F>(runner: F) -> Self
    where
        F: Fn(
                &ModelRequest,
                &mut dyn GatewayConsumer,
                &CancelToken,
            ) -> Result<GatewayOutcome, GatewayError>
            + Send
            + Sync
            + 'static,
    {
        Self {
            runner: Box::new(runner),
        }
    }
}

impl RouterBackend for FnBackend {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        (self.runner)(request, consumer, cancel)
    }
}

fn emit(consumer: &mut dyn GatewayConsumer, event: ModelStreamEvent) {
    let _ = consumer.on_event(&event);
}

fn emit_started(consumer: &mut dyn GatewayConsumer, request: &ModelRequest) {
    emit(
        consumer,
        ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "scripted".to_string(),
            model_id: request.model.clone(),
            attempt: 1,
            at: Timestamp::now_utc(),
        },
    );
}

fn emit_commit(consumer: &mut dyn GatewayConsumer) {
    emit(
        consumer,
        ModelStreamEvent::Committed {
            reason: CommitmentReason::UserVisibleContent,
            at: Timestamp::now_utc(),
        },
    );
}

fn attempt_record(request: &ModelRequest, committed: bool) -> AttemptRecord {
    AttemptRecord {
        instance_id: "scripted-main".to_string(),
        model_id: request.model.clone(),
        provider_id: "scripted".to_string(),
        attempt: 1,
        committed,
        error: None,
        elapsed_ms: 1,
        fallback: false,
        skipped: false,
        phase: None,
        cost_class: None,
        access_skip_reason: None,
    }
}

fn success_outcome(request: &ModelRequest, text: &str) -> GatewayOutcome {
    let now = Timestamp::now_utc();
    GatewayOutcome {
        response: ModelResponse {
            request_id: request.request_id.clone(),
            text: text.to_string(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            structured_output: None,
            usage: Usage {
                input_tokens: Some(3),
                output_tokens: Some(4),
                ..Usage::default()
            }
            .reconciled(),
            finish_reason: FinishReason::Stop,
            provider: ProviderMetadata {
                provider: "scripted".to_string(),
                model_id: request.model.clone(),
                provider_model_id: "scripted/v1".to_string(),
                provider_request_id: Some("scripted-local".to_string()),
                raw_finish_reason: Some("stop".to_string()),
                extra: serde_json::Map::new(),
            },
            commitment: CommitmentState::Committed {
                reason: CommitmentReason::UserVisibleContent,
                at: now,
            },
            started_at: now,
            finished_at: now,
        },
        instance_id: "scripted-main".to_string(),
        attempts: vec![attempt_record(request, true)],
        committed: true,
    }
}

fn text_backend(text: &'static str, calls: Arc<AtomicU32>) -> Arc<FnBackend> {
    Arc::new(FnBackend::new(move |request, consumer, _cancel| {
        calls.fetch_add(1, Ordering::SeqCst);
        emit_started(consumer, request);
        emit(
            consumer,
            ModelStreamEvent::TextDelta {
                text: text.to_string(),
            },
        );
        emit_commit(consumer);
        emit(
            consumer,
            ModelStreamEvent::Completed {
                finish_reason: FinishReason::Stop,
                usage: Usage::default(),
                provider_request_id: None,
            },
        );
        Ok(success_outcome(request, text))
    }))
}

fn counting_backend(
    current: Arc<AtomicU32>,
    max_seen: Arc<AtomicU32>,
    delay: Duration,
) -> Arc<FnBackend> {
    Arc::new(FnBackend::new(move |request, consumer, _cancel| {
        let now = current.fetch_add(1, Ordering::SeqCst) + 1;
        max_seen.fetch_max(now, Ordering::SeqCst);
        emit_started(consumer, request);
        emit(
            consumer,
            ModelStreamEvent::TextDelta {
                text: "ok".to_string(),
            },
        );
        emit_commit(consumer);
        std::thread::sleep(delay);
        current.fetch_sub(1, Ordering::SeqCst);
        emit(
            consumer,
            ModelStreamEvent::Completed {
                finish_reason: FinishReason::Stop,
                usage: Usage::default(),
                provider_request_id: None,
            },
        );
        Ok(success_outcome(request, "ok"))
    }))
}

fn create_request(
    request_id: &str,
    idempotency_key: &str,
    text: &str,
    time_budget_ms: Option<u64>,
    provider_id: &str,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_quota_pool").unwrap(),
        turn_id: TurnId::new("trn_quota_pool").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some(provider_id.to_string()),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget {
            time_budget_ms,
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: "corr_quota_pool".to_string(),
    }
    .with_computed_hash()
}

async fn wait_for<F>(
    service: &RouterService,
    request_id: &str,
    predicate: F,
) -> wind_router::RequestStatusResponse
where
    F: Fn(&wind_router::RequestStatusResponse) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if predicate(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "request {request_id} never satisfied the predicate (state={:?})",
            status.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
