//! Phase 5 §6.4 — quota window: a *prediction* the router acts on before it
//! spends an attempt, as opposed to a cooldown which only exists after a 429.
//!
//! The properties under test, in the order the plan names them:
//!
//! 1. an exhausted group is dropped before dispatch, so traffic moves to another
//!    group and **zero attempts** are opened against it
//! 2. the window rolls over on its own at `resets_at_utc` — no restart, no
//!    background task, no operator action
//! 3. every group out of window is a distinct error carrying the reset instant,
//!    not a reuse of `RateLimitExhausted`
//! 4. an absent window and an unusable one are *different* answers, and neither
//!    is a silent one
//! 5. a declared window that a cheaper group still has room in wins selection
//!
//! Selection scenarios run against the pool directly (deterministic clock); the
//! attempt-budget property runs through a full `RouterService` over a file-backed
//! store, because "no attempt was opened" is only observable on the durable
//! attempt counter.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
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
use wind_router::pool::QuotaWindow;
use wind_router::production::{build_service_with_config_path, validate_config, RouterConfig};
use wind_router::{
    AcquireOutcome, CreateRequest, CredentialConfig, CredentialLease, CredentialPool, PoolError,
    QuotaWindowStore, RequestBudget, RequestState, RouterAdmin, RouterBackend, RouterService,
};

/// Fixed clock base: 2027-01-01T00:00:00Z, so a 5h window boundary is readable.
const BASE: i64 = 1_799_529_600;
const WINDOW_SECONDS: u64 = 18_000;

fn ts(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

fn cred(id: &str, provider: &str, group: &str) -> CredentialConfig {
    CredentialConfig::new(id, format!("env://{id}_KEY"), provider, group).with_concurrency_limit(1)
}

fn window(group: &str, ceiling: u64, resets_at: Timestamp) -> QuotaWindow {
    QuotaWindow::new(group, WINDOW_SECONDS, ceiling, resets_at)
}

/// Provider-reported usage of `tokens` at a reported cost. Only this shape — a
/// real token count plus a real price — is ever banked against a window.
fn reported(tokens: u64, usd: f64) -> Usage {
    Usage {
        input_tokens: Some(tokens),
        output_tokens: Some(0),
        cost_usd: Some(usd),
        cost_source: Some("provider-usage".to_string()),
        ..Usage::default()
    }
}

fn lease(pool: &CredentialPool, now: Timestamp) -> CredentialLease {
    match pool.acquire("scripted/main", Some("scripted"), now) {
        AcquireOutcome::Acquired(lease) => lease,
        other => panic!("expected an acquired lease, got {other:?}"),
    }
}

fn unavailable(pool: &CredentialPool, now: Timestamp) -> PoolError {
    match pool.acquire("scripted/main", Some("scripted"), now) {
        AcquireOutcome::Unavailable { error } => error,
        other => panic!("expected an unavailable outcome, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 1. An exhausted window is removed before dispatch
// ---------------------------------------------------------------------------

/// The headline: group A is out of window, so the request goes to group B and
/// **no attempt is opened against A at all**.
///
/// The attempt count is asserted on the durable record, not inferred from the
/// outcome, and the pool is asked for a snapshot of A afterwards: the gate skips
/// the group before any state entry is created, so there is nothing to dispatch
/// and nothing to dispatch *with*.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_window_moves_traffic_to_another_group_and_opens_no_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred("key_a", "scripted", "grp:a"),
        cred("key_b", "scripted", "grp:b"),
    ]);
    let now = Timestamp::now_utc();
    let resets_at = now.plus_seconds(WINDOW_SECONDS as i64).unwrap();
    pool.apply_windows(vec![
        window("grp:a", 100, resets_at),
        window("grp:b", 100_000, resets_at),
    ]);
    // Group A is out of tokens in its current window.
    pool.record_window_usage("grp:a", &reported(100, 0.5));
    assert!(pool.quota_window("grp:a").unwrap().used_tokens >= 100);

    let calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("served-by-b", Arc::clone(&calls)), None, &db)
            .unwrap()
            .with_pool(pool.clone()),
    );

    let request = create_request("mreq_window", "idem-window");
    service.submit(&request).unwrap();
    let terminal = wait_for(&service, "mreq_window", |status| status.state.is_terminal()).await;

    assert_eq!(terminal.state, RequestState::Succeeded);
    // One physical attempt, and it was the one on group B.
    assert_eq!(
        terminal.attempts_count, 1,
        "only the group with window left may be dispatched"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Zero attempts for group A: no lease was ever handed out for its key, so the
    // pool holds no state for it at all.
    let audit = pool.audit_events();
    let selected: Vec<&str> = audit
        .iter()
        .filter(|event| matches!(event.action.as_str(), "selected" | "probe_selected"))
        .map(|event| event.credential_id.as_str())
        .collect();
    assert_eq!(
        selected,
        vec!["key_b"],
        "the only credential handed out must be the one with window left"
    );
    assert!(
        pool.snapshot("key_a").is_none(),
        "an exhausted group must not even create key state: nothing was dispatched to it"
    );
    assert!(pool.group_snapshot("grp:a").is_none());
    // And A's window did not move: the request never touched it.
    assert_eq!(pool.quota_window("grp:a").unwrap().used_tokens, 100);
}

/// The gate is on the group, not the key: a second key in the same exhausted
/// group is dropped too, and one key in the *other* group is still served.
#[test]
fn an_exhausted_window_drops_every_key_of_that_group() {
    let pool = CredentialPool::new(vec![
        cred("a1", "scripted", "grp:a"),
        cred("a2", "scripted", "grp:a"),
        cred("b1", "scripted", "grp:b"),
    ]);
    let now = ts(BASE);
    let resets_at = ts(BASE + WINDOW_SECONDS as i64);
    pool.apply_windows(vec![
        window("grp:a", 10, resets_at),
        window("grp:b", 10, resets_at),
    ]);
    pool.set_window_usage("grp:a", 10, 0.0);

    // Four acquisitions in a row, alternating so a key-level gate would show up.
    for _ in 0..2 {
        let held = lease(&pool, now);
        assert_eq!(held.quota_group(), "grp:b");
        assert_eq!(held.credential_id(), "b1");
        drop(held);
    }
    assert!(pool.snapshot("a1").is_none());
    assert!(pool.snapshot("a2").is_none());
}

// ---------------------------------------------------------------------------
// 2. Expiry resets usage with no restart
// ---------------------------------------------------------------------------

/// The window rolls over on the clock alone. Nothing restarts, nothing is
/// scheduled, and the reset is also written down so the next boot — or a peer
/// reading the table — agrees the group has its whole ceiling back.
#[test]
fn an_expired_window_resets_usage_with_no_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(QuotaWindowStore::open(dir.path().join("windows.db")).unwrap());
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);

    let resets_at = ts(BASE + WINDOW_SECONDS as i64);
    pool.attach_window_store(Arc::clone(&store), vec![window("grp:a", 100, resets_at)])
        .unwrap();
    pool.record_window_usage("grp:a", &reported(100, 0.25));

    // Exhausted one second before the boundary.
    let before = pool.acquire(
        "scripted/main",
        Some("scripted"),
        ts(BASE + WINDOW_SECONDS as i64 - 1),
    );
    assert!(
        matches!(
            before,
            AcquireOutcome::Unavailable {
                error: PoolError::QuotaExhausted { .. }
            }
        ),
        "a spent group must not be selectable: {before:?}"
    );
    assert_eq!(store.load("grp:a").unwrap().unwrap().used_tokens, 100);

    // The boundary itself, with no restart, no notify and no background task:
    // the next selection is the thing that notices the clock moved.
    let held = lease(&pool, resets_at);
    assert_eq!(held.credential_id(), "key_a");
    drop(held);

    let after = pool.quota_window("grp:a").unwrap();
    assert_eq!(
        after.used_tokens, 0,
        "usage is scoped to the window it was spent in"
    );
    assert_eq!(after.used_usd, 0.0);
    assert_eq!(
        after.resets_at_utc,
        ts(BASE + 2 * WINDOW_SECONDS as i64),
        "the next boundary is one window after the old one, so a restart never shifts it"
    );
    let durable = store.load("grp:a").unwrap().unwrap();
    assert_eq!(
        durable.used_tokens, 0,
        "the reset must be written down, not just in memory"
    );
}

/// A long outage does not walk the window one step at a time and does not shift
/// the boundary: the arithmetic skips whole windows, so the grid an operator
/// declared is the grid the router lands back on.
#[test]
fn a_long_gap_skips_whole_windows_onto_the_same_boundary_grid() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let resets_at = ts(BASE + WINDOW_SECONDS as i64);
    pool.apply_windows(vec![window("grp:a", 100, resets_at)]);
    pool.set_window_usage("grp:a", 100, 0.0);

    // 40 windows later, in one step.
    let long_after = ts(BASE + 41 * WINDOW_SECONDS as i64);
    let held = lease(&pool, long_after);
    drop(held);
    assert_eq!(
        pool.quota_window("grp:a").unwrap().resets_at_utc,
        ts(BASE + 42 * WINDOW_SECONDS as i64)
    );
    assert_eq!(pool.quota_window("grp:a").unwrap().used_tokens, 0);
}

// ---------------------------------------------------------------------------
// 3. Every window spent is its own error
// ---------------------------------------------------------------------------

#[test]
fn every_exhausted_window_reports_the_earliest_reset_instant() {
    let pool = CredentialPool::new(vec![
        cred("a1", "scripted", "grp:a"),
        cred("b1", "scripted", "grp:b"),
    ]);
    let now = ts(BASE);
    pool.apply_windows(vec![
        window("grp:a", 10, ts(BASE + 9_000)),
        window("grp:b", 10, ts(BASE + 3_600)),
    ]);
    pool.set_window_usage("grp:a", 10, 0.0);
    pool.set_window_usage("grp:b", 10, 0.0);

    let error = unavailable(&pool, now);
    assert_eq!(
        error,
        PoolError::QuotaExhausted {
            resets_at: ts(BASE + 3_600)
        },
        "the reported instant must be the earliest one a retry could use"
    );
    // A distinct variant, so a caller can tell a spent window from a refusal: the
    // message says the window, not a cooldown.
    let rendered = error.to_string();
    assert!(rendered.contains("quota window is exhausted"), "{rendered}");
    assert!(!rendered.contains("RateLimitExhausted"), "{rendered}");
}

/// A cooldown earlier than the reset is still a cooldown: the pool must not
/// report a 3-hour window when a 30-second cooldown is the real answer.
#[test]
fn a_cooldown_earlier_than_the_reset_wins_over_the_quota_error() {
    let pool = CredentialPool::new(vec![
        cred("a1", "scripted", "grp:a"),
        cred("b1", "scripted", "grp:b"),
    ]);
    let now = ts(BASE);
    pool.apply_windows(vec![
        window("grp:a", 10, ts(BASE + 9_000)),
        window("grp:b", 10, ts(BASE + 9_000)),
    ]);
    pool.set_window_usage("grp:a", 10, 0.0);
    pool.record_rate_limit("b1", Some(30_000), now);

    match pool.acquire("scripted/main", Some("scripted"), now) {
        AcquireOutcome::Wait {
            next_eligible_at_utc,
            reason,
        } => {
            assert_eq!(next_eligible_at_utc, ts(BASE + 30));
            assert_eq!(reason, wind_router::PoolWaitReason::Cooldown);
        }
        other => panic!("a 30s cooldown must beat a 2.5h window: {other:?}"),
    }
}

/// Through the service, a fully exhausted pool is a `Quota` failure naming the
/// reset — the shape a CLI prints "quota resets after …" from. Zero attempts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fully_exhausted_pool_fails_the_request_with_a_quota_error_and_no_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let now = Timestamp::now_utc();
    let resets_at = now.plus_seconds(7_200).unwrap();
    pool.apply_windows(vec![window("grp:a", 10, resets_at)]);
    pool.record_window_usage("grp:a", &reported(10, 0.0));

    let calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("must-not-run", Arc::clone(&calls)), None, &db)
            .unwrap()
            .with_pool(pool),
    );
    service
        .submit(&create_request("mreq_spent", "idem-spent"))
        .unwrap();
    let terminal = wait_for(&service, "mreq_spent", |status| status.state.is_terminal()).await;

    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        terminal.attempts_count, 0,
        "a spent window costs no attempt"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let error = terminal.error.expect("failure recorded");
    assert_eq!(error.kind, ProviderErrorKind::Quota);
    assert!(error.message_safe.contains("QuotaExhausted"), "{error:?}");
    assert!(
        error.message_safe.contains(&resets_at.to_rfc3339_utc()),
        "the message must carry the reset instant so a CLI can print a countdown: {error:?}"
    );
}

// ---------------------------------------------------------------------------
// 4. Absent vs unusable: two different, neither silent
// ---------------------------------------------------------------------------

/// No declared window = the pool holds no opinion. It never excludes the group,
/// and the state is *readable* (`quota_window` is `None`, the admin endpoint
/// lists the group with no window) rather than something an operator has to infer.
#[test]
fn a_group_without_a_declared_window_is_never_excluded_and_says_so() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let now = ts(BASE);
    // No `apply_windows` at all: this is the pool of every deployment that has not
    // opted in.
    let held = lease(&pool, now);
    assert_eq!(held.credential_id(), "key_a");
    drop(held);
    assert!(
        pool.quota_window("grp:a").is_none(),
        "'no window' must be a state a reader can observe, not an absence"
    );
    assert!(pool.quota_windows().is_empty());
}

/// A declared-but-unusable window is neither reading: the service refuses to
/// start and names the field. Silently dropping it would remove a ceiling the
/// operator asked for; silently exhausting it would take the router offline.
#[test]
fn an_unusable_window_is_a_startup_error_naming_the_field() {
    let base = r#"{
      "providers": [{"id":"p","provider":"scripted","protocol":"scripted","model":"scripted/main"}],
      "credentials": [{"credential_id":"k","secret_ref":"env://K","provider_id":"scripted","quota_group":"grp:a"}],
      "quota_groups": { "grp:a": QUOTA }
    }"#;
    for (quota, expected) in [
        (
            r#"{"window_seconds": 0, "token_ceiling": 100, "resets_at_utc": "2027-01-01T05:00:00Z"}"#,
            "quota_groups.grp:a.window_seconds",
        ),
        (
            r#"{"window_seconds": 18000, "token_ceiling": 0, "resets_at_utc": "2027-01-01T05:00:00Z"}"#,
            "quota_groups.grp:a.token_ceiling",
        ),
        (
            r#"{"window_seconds": 18000, "token_ceiling": 100, "resets_at_utc": "tomorrow"}"#,
            "quota_groups.grp:a.resets_at_utc",
        ),
    ] {
        let raw = base.replace("QUOTA", quota);
        let error =
            validate_config(&serde_json::from_str::<RouterConfig>(&raw).expect("shape parses"))
                .expect_err("an unusable window must not start");
        let message = error.to_string();
        assert!(
            message.contains(expected),
            "expected {expected} to be named, got {message}"
        );
    }
}

/// A window declared for a scope no key shares would be a ceiling nothing
/// enforces, or a typo that silently gates nothing. Both are startup errors.
#[test]
fn a_window_for_a_group_no_credential_uses_is_rejected() {
    let raw = r#"{
      "providers": [{"id":"p","provider":"scripted","protocol":"scripted","model":"scripted/main"}],
      "credentials": [{"credential_id":"k","secret_ref":"env://K","provider_id":"scripted","quota_group":"grp:a"}],
      "quota_groups": {
        "grp:a": {"window_seconds": 18000, "token_ceiling": 100, "resets_at_utc": "2027-01-01T05:00:00Z"},
        "grp:typo": {"window_seconds": 18000, "token_ceiling": 100, "resets_at_utc": "2027-01-01T05:00:00Z"}
      }
    }"#;
    let error = validate_config(&serde_json::from_str::<RouterConfig>(raw).expect("shape parses"))
        .expect_err("an unshared window must not start");
    assert!(error.to_string().contains("grp:typo"), "{error}");
}

/// A well-formed window parses into exactly the three configured fields — usage
/// is not configuration, so a file cannot hand a group a fresh ceiling. The
/// rejection happens at parse time: `deny_unknown_fields` names the offending
/// key, so there is no half-applied window object for the rest of the config to
/// act on.
#[test]
fn a_configured_window_carries_no_usage_and_rejects_one() {
    let raw = r#"{
      "providers": [{"id":"p","provider":"scripted","protocol":"scripted","model":"scripted/main"}],
      "credentials": [{"credential_id":"k","secret_ref":"env://K","provider_id":"scripted","quota_group":"grp:a"}],
      "quota_groups": {
        "grp:a": {"window_seconds": 18000, "token_ceiling": 400000,
                  "resets_at_utc": "2027-01-01T05:00:00Z", "used_tokens": 0}
      }
    }"#;
    let parse = serde_json::from_str::<RouterConfig>(raw).expect_err("usage is not configurable");
    assert!(parse.to_string().contains("used_tokens"), "{parse}");

    let clean = raw.replace(r#", "used_tokens": 0"#, "");
    let config: RouterConfig = serde_json::from_str(&clean).expect("shape parses");
    validate_config(&config).expect("the three declared fields are a valid window");
    let windows = config.quota_windows().expect("parses");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].token_ceiling, 400_000);
    assert_eq!(
        windows[0].used_tokens, 0,
        "configuration never declares usage"
    );
}

// ---------------------------------------------------------------------------
// 5. Preference, and what is allowed to count against the ceiling
// ---------------------------------------------------------------------------

/// Two groups with the same priority and the same in-flight count: the one with
/// more window left wins. This is ADR-016 §5 step 6 with the window in it.
#[test]
fn selection_prefers_the_group_with_the_most_window_left() {
    let pool = CredentialPool::new(vec![
        cred("a1", "scripted", "grp:a"),
        cred("b1", "scripted", "grp:b"),
    ]);
    let now = ts(BASE);
    let resets_at = ts(BASE + WINDOW_SECONDS as i64);
    pool.apply_windows(vec![
        window("grp:a", 1_000, resets_at),
        window("grp:b", 1_000, resets_at),
    ]);
    pool.set_window_usage("grp:a", 900, 0.0);

    let held = lease(&pool, now);
    assert_eq!(
        held.quota_group(),
        "grp:b",
        "the emptier window must win over an equally idle key of a spent group"
    );
}

/// A group with no declared window ties with a fresh one instead of being ranked
/// as if it had the most room in the fleet — the pool holds no opinion where the
/// operator expressed none, and never gets *harsher* than it was before windows
/// existed.
#[test]
fn a_group_without_a_window_is_not_ranked_as_the_emptiest() {
    let pool = CredentialPool::new(vec![
        cred("a1", "scripted", "grp:a"),
        cred("b1", "scripted", "grp:b"),
    ]);
    let now = ts(BASE);
    pool.apply_windows(vec![window(
        "grp:b",
        1_000,
        ts(BASE + WINDOW_SECONDS as i64),
    )]);
    pool.set_window_usage("grp:b", 900, 0.0);

    let held = lease(&pool, now);
    assert_eq!(held.quota_group(), "grp:a");
    drop(held);
}

/// Only provider-reported usage is banked. §6.3's estimator derives *tokens* as
/// well as cost (`ceil(chars / 4)`), and a window is a hard ceiling, so an
/// `Estimated` usage banks nothing at all — the wrong direction to be wrong in
/// is the one that hands the group budget the operator never granted.
#[test]
fn an_estimated_cost_is_never_banked_against_a_window() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    pool.apply_windows(vec![window(
        "grp:a",
        1_000,
        ts(BASE + WINDOW_SECONDS as i64),
    )]);

    let estimated = Usage {
        input_tokens: Some(10),
        output_tokens: Some(5),
        cost_usd: Some(0.99),
        cost_source: Some("estimated".to_string()),
        ..Usage::default()
    };
    assert_eq!(estimated.reported_cost_usd(), None);
    assert_eq!(
        pool.record_window_usage("grp:a", &estimated),
        None,
        "an estimate is not evidence and must not move a ceiling"
    );

    let banked = pool.quota_window("grp:a").unwrap();
    assert_eq!(
        banked.used_tokens, 0,
        "the estimated token count is a char/4 guess, so it banks no tokens either"
    );
    assert_eq!(banked.used_usd, 0.0);

    // A partial report banks nothing rather than a guess: `reconciled()` refuses
    // to invent a total from half a report.
    let partial = Usage {
        input_tokens: Some(7),
        ..Usage::default()
    };
    assert_eq!(pool.record_window_usage("grp:a", &partial), None);
    assert_eq!(pool.quota_window("grp:a").unwrap().used_tokens, 0);
}

/// The consequence of the rule above, stated rather than hidden: a provider that
/// reports no usage never advances its window, so the ceiling is the operator's
/// to apply by hand — and the write endpoint is what makes that possible without
/// a restart.
#[test]
fn a_provider_that_reports_no_usage_leaves_the_window_for_the_operator() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let resets_at = ts(BASE + WINDOW_SECONDS as i64);
    pool.apply_windows(vec![window("grp:a", 1_000, resets_at)]);

    let silent = Usage {
        cost_usd: Some(0.5),
        cost_source: Some("estimated".to_string()),
        ..Usage::default()
    };
    pool.record_window_usage("grp:a", &silent);
    let frozen = pool.quota_window("grp:a").unwrap();
    assert_eq!(frozen.used_tokens, 0);
    assert!(!frozen.is_exhausted(), "a guess must never park a group");

    // The operator knows the real number; the gate follows it with no restart.
    assert!(pool.set_window_usage("grp:a", 1_000, 0.0));
    assert!(pool.quota_window("grp:a").unwrap().is_exhausted());
    assert!(matches!(
        pool.acquire("scripted/main", Some("scripted"), ts(BASE)),
        AcquireOutcome::Unavailable {
            error: PoolError::QuotaExhausted { .. }
        }
    ));
}

/// A group with no window has nothing to account against, so an observation for
/// it is dropped instead of creating a window the operator never declared.
#[test]
fn usage_for_a_group_with_no_window_is_dropped_not_invented() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    assert!(pool
        .record_window_usage("grp:a", &reported(10, 0.1))
        .is_none());
    assert!(pool.quota_window("grp:a").is_none());
    assert!(!pool.set_window_usage("grp:a", 10, 0.1));
}

/// `used_usd` is recorded and reported, never a gate: nothing in the selection
/// path reads it, so a provider that prices its quota in dollars needs a new
/// declared field rather than an implicit money gate.
#[test]
fn used_usd_alone_never_excludes_a_group() {
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let now = ts(BASE);
    pool.apply_windows(vec![window(
        "grp:a",
        1_000,
        ts(BASE + WINDOW_SECONDS as i64),
    )]);
    pool.record_window_usage("grp:a", &reported(1, 1_000.0));
    let banked = pool.quota_window("grp:a").unwrap();
    assert_eq!(banked.used_usd, 1_000.0);
    assert!(!banked.is_exhausted());
    let held = lease(&pool, now);
    assert_eq!(held.credential_id(), "key_a");
}

/// A restart resumes the window the router was in: the durable usage is overlaid
/// onto the declared window, so a crash cannot hand a group a fresh ceiling.
#[test]
fn durable_usage_is_resumed_on_the_next_boot() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let resets_at = ts(BASE + WINDOW_SECONDS as i64);

    let first_store = QuotaWindowStore::open(&db).unwrap();
    let first = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    first
        .attach_window_store(Arc::new(first_store), vec![window("grp:a", 100, resets_at)])
        .unwrap();
    first.record_window_usage("grp:a", &reported(100, 0.3));

    // Rebuilt exactly as `build_service` does: one call that declares the window
    // and resumes the durable observation, in that order.
    let second_store = QuotaWindowStore::open(&db).unwrap();
    let second = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    second
        .attach_window_store(
            Arc::new(second_store),
            vec![window("grp:a", 100, resets_at)],
        )
        .unwrap();

    assert_eq!(second.quota_window("grp:a").unwrap().used_tokens, 100);
    assert_eq!(second.quota_window("grp:a").unwrap().used_usd, 0.3);
    assert!(
        matches!(
            second.acquire(
                "scripted/main",
                Some("scripted"),
                ts(BASE + WINDOW_SECONDS as i64 - 1)
            ),
            AcquireOutcome::Unavailable {
                error: PoolError::QuotaExhausted { .. }
            }
        ),
        "the resumed window is one dispatch away from exhausted, not a fresh ceiling"
    );
}

/// A table created by an earlier build has no `router_quota_windows`; opening
/// the store on it adds the table and keeps everything else. This is the whole
/// migration — the same `IF NOT EXISTS`-on-every-open story as the rest of the
/// schema, with no version marker and no operator step.
#[test]
fn a_store_created_by_an_earlier_build_gains_the_table_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE router_requests (request_id TEXT PRIMARY KEY);")
            .unwrap();
        conn.execute("INSERT INTO router_requests VALUES ('kept')", [])
            .unwrap();
    }
    let store = QuotaWindowStore::open(&db).expect("the table is created on open");
    assert!(store.load_all().unwrap().is_empty());
    store
        .upsert(&window("grp:a", 10, ts(BASE + WINDOW_SECONDS as i64)))
        .unwrap();

    // Re-opening is a no-op, and the pre-existing table is untouched.
    let again = QuotaWindowStore::open(&db).unwrap();
    assert_eq!(again.load_all().unwrap().len(), 1);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let kept: String = conn
        .query_row("SELECT request_id FROM router_requests", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kept, "kept");
}

/// A stored reset instant that no longer parses fails the read rather than
/// defaulting the window to something the operator never wrote.
#[test]
fn a_corrupt_stored_window_is_reported_not_defaulted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let store = QuotaWindowStore::open(&db).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO router_quota_windows VALUES ('grp:a', 18000, 100, 'tomorrow', 0, 0.0)",
            [],
        )
        .unwrap();
    let error = store
        .load("grp:a")
        .expect_err("a corrupt row must not read as a window");
    assert!(error.to_string().contains("resets_at_utc"), "{error}");
    assert!(
        store.load_all().is_err(),
        "and it must not be silently skipped"
    );
}

// ---------------------------------------------------------------------------
// 6. The operator surface: read and write a window by hand
// ---------------------------------------------------------------------------

/// An operator manages a window over the admin surface without restarting and
/// without editing the file, and the gate follows the edit immediately.
#[test]
fn the_admin_surface_reads_and_writes_a_window_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let now = Timestamp::now_utc();
    let resets_at = now.plus_seconds(WINDOW_SECONDS as i64).unwrap();
    pool.apply_windows(vec![window("grp:a", 100, resets_at)]);
    pool.record_window_usage("grp:a", &reported(100, 0.5));

    let service = Arc::new(
        RouterService::open(
            text_backend("unused", Arc::new(AtomicU32::new(0))),
            None,
            &db,
        )
        .unwrap()
        .with_pool(pool.clone()),
    );
    let server = wind_router::http::spawn(service, "127.0.0.1:0".parse().unwrap()).unwrap();
    let admin = RouterAdmin::new(format!("http://{}", server.addr), None).unwrap();

    // Read: the operator sees the ceiling, the spend and the boundary.
    let listed = admin.quota_windows().expect("windows are listable");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].group_id, "grp:a");
    assert_eq!(listed[0].used_tokens, 100);
    assert_eq!(listed[0].resets_at_utc, resets_at);
    let one = admin
        .quota_window("grp:a")
        .expect("one window")
        .expect("declared");
    assert_eq!(one.token_ceiling, 100);

    // A group that declares nothing is `None`, not "unlimited".
    assert!(admin
        .quota_window("grp:undeclared")
        .expect("lookup")
        .is_none());

    // Write: an operator raising the ceiling unblocks the group with no restart.
    let raised = admin
        .put_quota_window(&QuotaWindow {
            used_tokens: 100,
            token_ceiling: 1_000,
            ..one
        })
        .expect("the write is accepted");
    assert_eq!(raised.token_ceiling, 1_000);
    assert_eq!(pool.quota_window("grp:a").unwrap().token_ceiling, 1_000);
    let held = lease(&pool, now);
    assert_eq!(
        held.credential_id(),
        "key_a",
        "a raised ceiling must make the group selectable again, live"
    );
}

/// The endpoint applies the same rules a configuration file does, so a
/// hand-written window can never be one the config would have refused — and a
/// refusal stores nothing.
#[test]
fn the_admin_endpoint_refuses_an_unusable_window_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let pool = CredentialPool::new(vec![cred("key_a", "scripted", "grp:a")]);
    let now = Timestamp::now_utc();
    let declared = window("grp:a", 100, now.plus_seconds(3_600).unwrap());
    pool.apply_windows(vec![declared.clone()]);

    let service = Arc::new(
        RouterService::open(
            text_backend("unused", Arc::new(AtomicU32::new(0))),
            None,
            &db,
        )
        .unwrap()
        .with_pool(pool.clone()),
    );
    let server = wind_router::http::spawn(service, "127.0.0.1:0".parse().unwrap()).unwrap();
    let admin = RouterAdmin::new(format!("http://{}", server.addr), None).unwrap();

    for bad in [
        QuotaWindow {
            window_seconds: 0,
            ..declared.clone()
        },
        QuotaWindow {
            token_ceiling: 0,
            ..declared.clone()
        },
    ] {
        let error = admin
            .put_quota_window(&bad)
            .expect_err("an unusable window must be refused");
        assert!(
            error.to_string().contains(&bad.group_id),
            "the refusal must name the group: {error}"
        );
    }
    assert_eq!(
        pool.quota_window("grp:a").unwrap(),
        declared,
        "a refused write changes nothing"
    );
}

// ---------------------------------------------------------------------------
// 7. A window is a live section: a reload applies it
// ---------------------------------------------------------------------------

/// `quota_groups` must survive `POST /v1/admin/reload`. A file that changed a
/// window and got a `200` with a bumped revision while the pool kept the old
/// ceiling is the Phase 2 §3.2 bug in a new section: the operator is told their
/// edit is live and the gate says otherwise.
#[test]
fn a_reload_applies_an_edited_quota_window_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, production_config(100)).unwrap();

    let service = build_service_with_config_path(
        &RouterConfig::load(&config_path).expect("load config"),
        &BTreeMap::from([("SCRIPTED_KEY".to_string(), "test-key".to_string())]),
        &dir.path().join("router.db"),
        Some("local-token".to_string()),
        Some(&config_path),
    )
    .expect("build production service");
    let server =
        wind_router::http::spawn(Arc::clone(&service), "127.0.0.1:0".parse().unwrap()).unwrap();
    let admin = RouterAdmin::new(
        format!("http://{}", server.addr),
        Some("local-token".to_string()),
    )
    .unwrap();

    let before = admin
        .quota_window("scripted:one")
        .expect("read")
        .expect("declared");
    assert_eq!(before.token_ceiling, 100);

    // The operator raises the ceiling in the file and asks for a reload.
    std::fs::write(&config_path, production_config(5_000)).unwrap();
    let revision = admin.reload().expect("the reload is accepted");
    assert_eq!(
        revision, 2,
        "a reload that applies a window bumps the revision"
    );

    let after = admin
        .quota_window("scripted:one")
        .expect("read")
        .expect("declared");
    assert_eq!(
        after.token_ceiling, 5_000,
        "the file's window must be the pool's window after the reload reported success"
    );
    assert_eq!(
        after.used_tokens, 0,
        "and the observed spend survives the edit"
    );
}

// ---------------------------------------------------------------------------
// Harness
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

fn text_backend(text: &'static str, calls: Arc<AtomicU32>) -> Arc<FnBackend> {
    Arc::new(FnBackend::new(move |request, consumer, _cancel| {
        calls.fetch_add(1, Ordering::SeqCst);
        let _ = consumer.on_event(&ModelStreamEvent::TextDelta {
            text: text.to_string(),
        });
        let _ = consumer.on_event(&ModelStreamEvent::Committed {
            reason: CommitmentReason::UserVisibleContent,
            at: Timestamp::now_utc(),
        });
        let _ = consumer.on_event(&ModelStreamEvent::Completed {
            finish_reason: FinishReason::Stop,
            usage: reported(3, 0.001),
            provider_request_id: None,
        });
        Ok(success_outcome(request, text))
    }))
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
            usage: reported(3, 0.001),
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
        attempts: vec![AttemptRecord {
            instance_id: "scripted-main".to_string(),
            model_id: request.model.clone(),
            provider_id: "scripted".to_string(),
            attempt: 1,
            committed: true,
            error: None,
            elapsed_ms: 1,
            fallback: false,
            skipped: false,
            phase: None,
            cost_class: None,
            access_skip_reason: None,
        }],
        committed: true,
    }
}

fn create_request(request_id: &str, key: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_quota_window").unwrap(),
        turn_id: TurnId::new("trn_quota_window").unwrap(),
        idempotency_key: key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some("scripted".to_string()),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_quota_window".to_string(),
    }
    .with_computed_hash()
}

/// A real `WIND_ROUTER_CONFIG` file with one declared window on `scripted:one`,
/// the group the single credential uses. Offline: the `scripted` protocol.
fn production_config(token_ceiling: u64) -> String {
    format!(
        r#"{{
      "providers": [
        {{ "id": "scripted-main", "provider": "scripted", "protocol": "scripted",
           "scenario": "text-basic", "credential_ref": "env://SCRIPTED_KEY",
           "model": "scripted/main" }}
      ],
      "credentials": [
        {{ "credential_id": "cred_scripted_primary", "secret_ref": "env://SCRIPTED_KEY",
           "provider_id": "scripted", "quota_group": "scripted:one", "concurrency_limit": 1 }}
      ],
      "quota_groups": {{
        "scripted:one": {{
          "window_seconds": 18000,
          "token_ceiling": {token_ceiling},
          "resets_at_utc": "2099-01-01T05:00:00Z"
        }}
      }},
      "access": {{ "mode": "free_only", "unknown_model_policy": "deny" }}
    }}"#
    )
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
