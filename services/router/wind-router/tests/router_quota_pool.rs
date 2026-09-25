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
use wind_router::{
    AcquireOutcome, CreateRequest, CredentialConfig, CredentialLease, CredentialPool,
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
