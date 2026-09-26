//! Phase 7 — integration acceptance suite (ADR-017 §9, `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md`).
//!
//! Twelve mandatory scenarios, exercised at both the `RouterService` seam and
//! over the real REST/SSE surface:
//!
//! 1. `429` with `Retry-After` — the cooldown is honoured exactly and the key
//!    is never retried early.
//! 2. two independent keys vs two keys sharing one quota group.
//! 3. every key cooling -> `WaitingRetry` -> automatic resume.
//! 4. credential auth failure isolates one key; the provider stays up.
//! 5. provider failure before commitment (retry) and after commitment
//!    (terminal `Interrupted`, never stitched).
//! 6. a tool-call stream cut mid-fragment is terminal and never stitched.
//! 7. router "death" while waiting / while streaming / after a stored result.
//! 8. a client that loses the submit response reconnects by idempotency key.
//! 9. cancel racing completion always yields one consistent terminal outcome.
//! 10. a paid route under `FreeOnly` receives no physical dispatch (fail-closed).
//! 11. a database that cannot persist a write is never confirmed as accepted.
//! 12. a transport worker that refuses to stop is abandoned after the cleanup
//!     grace; it keeps its transport slot until it actually returns, so the
//!     physical concurrency ceiling holds.
//!
//! Multi-process integration lives in `router_phase7_multiprocess.rs`.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use wind_adapters::providers::ScriptedAdapter;
use wind_kernel::{IdSource, SessionId, TurnId};
use wind_model::application::{
    AttemptRecord, GatewayConsumer, GatewayError, GatewayLimits, GatewayOutcome,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ModelRecord, ProviderProtocol, ProviderRecord, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    CostRoutingMode, CredentialError, CredentialMaterial, CredentialReference, FinishReason,
    GenerationOptions, ModelAccessSkipReason, ModelCapability, ModelCapabilitySet, ModelCostClass,
    ModelCostEvidence, ModelRequest, ModelResponse, ModelStreamEvent, PaidModelAuthorization,
    ProviderError, ProviderErrorKind, ProviderInstanceId, ProviderMetadata, RequestTimeouts,
    Timestamp, UnknownCostPolicy, Usage,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{ModelAccessPolicy, ReliabilityPolicy};
use wind_router::{
    CreateRequest, CredentialConfig, CredentialPool, DispatchPolicy, PersistedAttempt,
    RequestBudget, RequestState, RequestStatusResponse, RouterBackend, RouterClient,
    RouterClientError, RouterIdSource, RouterService, TimeoutKind, TimeoutProfile, ATTEMPT_UNKNOWN,
};

// ---------------------------------------------------------------------------
// Shared fixtures
// ---------------------------------------------------------------------------

const KEY_A: &str = "key_a";
const KEY_B: &str = "key_b";

fn cred(id: &str, group: &str) -> CredentialConfig {
    CredentialConfig::new(id, format!("env://{id}_KEY"), "scripted", group)
}

fn emit(consumer: &mut dyn GatewayConsumer, event: ModelStreamEvent) {
    let _ = consumer.on_event(&event);
}

fn emit_commit(consumer: &mut dyn GatewayConsumer, reason: CommitmentReason) {
    emit(
        consumer,
        ModelStreamEvent::Committed {
            reason,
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

fn failed(kind: ProviderErrorKind, message: &str, retry_after_ms: Option<u64>) -> GatewayError {
    let mut error = ProviderError::new(kind, message);
    if let Some(ms) = retry_after_ms {
        error = error.with_retry_after_ms(ms);
    }
    GatewayError {
        error,
        committed: false,
        commitment_reason: None,
        attempts: Vec::new(),
        exhausted: false,
    }
}

fn committed_failure(kind: ProviderErrorKind, message: &str) -> GatewayError {
    GatewayError {
        error: ProviderError::new(kind, message),
        committed: true,
        commitment_reason: Some(CommitmentReason::UserVisibleContent),
        attempts: Vec::new(),
        exhausted: false,
    }
}

type BackendRunner = dyn Fn(
        Option<&str>,
        &ModelRequest,
        &mut dyn GatewayConsumer,
        &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError>
    + Send
    + Sync;

/// Backend whose behaviour can depend on the pool-selected `credential_id`.
struct ScriptedBackend {
    runner: Box<BackendRunner>,
}

impl ScriptedBackend {
    fn new<F>(runner: F) -> Self
    where
        F: Fn(
                Option<&str>,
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

impl RouterBackend for ScriptedBackend {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        (self.runner)(None, request, consumer, cancel)
    }

    fn run_with_credential(
        &self,
        credential_id: Option<&str>,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        (self.runner)(credential_id, request, consumer, cancel)
    }
}

#[allow(clippy::too_many_arguments)]
fn create_request(
    request_id: &str,
    idempotency_key: &str,
    session_id: &str,
    provider_id: Option<&str>,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new(session_id).unwrap(),
        turn_id: TurnId::new("trn_phase7").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: provider_id.map(str::to_string),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "phase7".to_string(),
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
        correlation_id: "corr_phase7".to_string(),
    }
    .with_computed_hash()
}

async fn wait_for<F>(
    service: &RouterService,
    request_id: &str,
    predicate: F,
) -> RequestStatusResponse
where
    F: Fn(&RequestStatusResponse) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(20);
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
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_for_client<F>(
    client: &RouterClient,
    request_id: &str,
    predicate: F,
) -> RequestStatusResponse
where
    F: Fn(&RequestStatusResponse) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match client.status(request_id).await {
            Ok(status) if predicate(&status) => return status,
            Ok(status) => assert!(
                Instant::now() < deadline,
                "request {request_id} never satisfied the predicate (state={:?})",
                status.state
            ),
            Err(error) => assert!(
                Instant::now() < deadline,
                "status query for {request_id} failed: {error}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn collect_events(
    registry: &wind_router::RequestRegistry,
    request_id: &str,
) -> Vec<ModelStreamEvent> {
    registry
        .events_after(request_id, 0)
        .expect("events query")
        .map(|(events, _)| events.into_iter().map(|(_, event)| event).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// S1 — 429 with Retry-After is honoured, never retried early
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_after_cooldown_is_honoured_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let retry_after_ms = 400u64;

    let pool = CredentialPool::new(vec![cred(KEY_A, "scripted:a")]);
    let calls: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, request, consumer, _cancel| {
            calls.lock().unwrap().push(Instant::now());
            if calls.lock().unwrap().len() == 1 {
                Err(failed(
                    ProviderErrorKind::RateLimit,
                    "429 rate limited",
                    Some(retry_after_ms),
                ))
            } else {
                emit(
                    consumer,
                    ModelStreamEvent::TextDelta {
                        text: "after-cooldown".to_string(),
                    },
                );
                emit_commit(consumer, CommitmentReason::UserVisibleContent);
                Ok(success_outcome(request, "after-cooldown"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 4,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_retry_after",
            "idem-retry-after",
            "ses_retry_after",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();

    let waiting = wait_for(&service, "mreq_retry_after", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;
    let next = waiting
        .next_eligible_at_utc
        .expect("the cooldown deadline is recorded");
    let remaining = next.unix_seconds() - Timestamp::now_utc().unix_seconds();
    // The hint is never shortened. Allow only sub-second clock rounding.
    assert!(
        remaining >= 0,
        "cooldown must not be scheduled in the past: {remaining}s"
    );

    let terminal = wait_for(&service, "mreq_retry_after", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.attempts_count, 2, "exactly one retry");

    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "no early retry beyond the cooldown");
    let gap = calls[1].duration_since(calls[0]);
    assert!(
        gap >= Duration::from_millis(retry_after_ms - 60),
        "the key was retried after {gap:?}, earlier than the Retry-After hint"
    );
    assert!(
        gap < Duration::from_secs(3),
        "the cooldown should not be stretched gratuitously: {gap:?}"
    );

    // The pool recorded the rate limit against the key (secret-free audit).
    assert!(pool
        .audit_events()
        .iter()
        .any(|event| event.action.as_str() == "rate_limited"));
}

// ---------------------------------------------------------------------------
// S2a — two independent keys: a sibling is selected immediately
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn independent_keys_are_not_blocked_by_a_sibling_rate_limit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred(KEY_A, "scripted:a").with_priority(0),
        cred(KEY_B, "scripted:b").with_priority(1),
    ]);
    let calls: Arc<Mutex<Vec<(String, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |credential, request, consumer, _cancel| {
            calls
                .lock()
                .unwrap()
                .push((credential.unwrap_or("none").to_string(), Instant::now()));
            if credential == Some(KEY_A) {
                Err(failed(
                    ProviderErrorKind::RateLimit,
                    "429 on key A",
                    Some(5_000),
                ))
            } else {
                emit_commit(consumer, CommitmentReason::UserVisibleContent);
                Ok(success_outcome(request, "key-b-served"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool)
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 4,
                ..DispatchPolicy::default()
            }),
    );

    let started = Instant::now();
    service
        .submit(&create_request(
            "mreq_independent",
            "idem-independent",
            "ses_independent",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_independent", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);

    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "key A then an independent key B");
    assert_eq!(calls[0].0, KEY_A);
    assert_eq!(calls[1].0, KEY_B);
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "an independent key must be used without waiting out key A's 5s cooldown"
    );
}

// ---------------------------------------------------------------------------
// S2b — two keys in one quota group cool together
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_quota_group_cools_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred(KEY_A, "scripted:shared").with_priority(0),
        cred(KEY_B, "scripted:shared").with_priority(1),
    ]);
    let calls: Arc<Mutex<Vec<(String, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |credential, request, consumer, _cancel| {
            let mut calls = calls.lock().unwrap();
            calls.push((credential.unwrap_or("none").to_string(), Instant::now()));
            if calls.len() == 1 {
                Err(failed(
                    ProviderErrorKind::RateLimit,
                    "429 cools the whole group",
                    Some(400),
                ))
            } else {
                drop(calls);
                emit_commit(consumer, CommitmentReason::UserVisibleContent);
                Ok(success_outcome(request, "shared-group-served"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool)
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 4,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_shared",
            "idem-shared",
            "ses_shared",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();

    let waiting = wait_for(&service, "mreq_shared", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;
    assert!(waiting.next_eligible_at_utc.is_some());
    // While the group is cooling, the sibling key must not be dispatched.
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "a sibling in the same quota group must not be used early"
    );

    let terminal = wait_for(&service, "mreq_shared", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    let gap = calls[1].1.duration_since(calls[0].1);
    assert!(
        gap >= Duration::from_millis(340),
        "the group cooldown must be respected before any retry: {gap:?}"
    );
}

// ---------------------------------------------------------------------------
// S3 — every key cooling -> WaitingRetry -> automatic resume
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_keys_cooling_waits_and_resumes_automatically() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred(KEY_A, "scripted:independent-a"),
        cred(KEY_B, "scripted:independent-b"),
    ]);
    // Both independent keys are already cooling when the request arrives.
    // The window has to be wide enough for the test to actually observe the
    // transient `WaitingRetry` state: at 350ms a loaded machine could let the
    // cooldown lapse before the first poll, and the request would go straight to
    // Succeeded, which is a flake, not a behaviour change. 1.5s sits well inside
    // the 8s request budget this test already uses.
    pool.record_rate_limit(KEY_A, Some(1_500), Timestamp::now_utc());
    pool.record_rate_limit(KEY_B, Some(1_500), Timestamp::now_utc());

    let calls = Arc::new(AtomicU32::new(0));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            Ok(success_outcome(request, "resumed"))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool),
    );

    service
        .submit(&create_request(
            "mreq_all_cool",
            "idem-all-cool",
            "ses_all_cool",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();

    let waiting = wait_for(&service, "mreq_all_cool", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;
    assert!(
        waiting.next_eligible_at_utc.is_some(),
        "the earliest retry moment is persisted"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "waiting for quota opens no physical attempt"
    );

    // No client action: the request resumes on its own inside the deadline.
    let terminal = wait_for(&service, "mreq_all_cool", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(terminal.attempts_count, 1);
}

// ---------------------------------------------------------------------------
// S4 — credential auth failure quarantines one key; provider stays up
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_failure_quarantines_only_the_failing_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred(KEY_A, "scripted:a").with_priority(0),
        cred(KEY_B, "scripted:b").with_priority(1),
    ]);
    let calls = Arc::new(AtomicU32::new(0));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |credential, request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            if credential == Some(KEY_A) {
                Err(failed(
                    ProviderErrorKind::Authentication,
                    "401 invalid api key",
                    None,
                ))
            } else {
                emit_commit(consumer, CommitmentReason::UserVisibleContent);
                Ok(success_outcome(request, "served-by-b"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 4,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_auth",
            "idem-auth",
            "ses_auth",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_auth", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "A quarantined, B served");
    assert!(
        pool.snapshot(KEY_A)
            .expect("key A snapshot")
            .quarantined_auth_failure,
        "the failing key must be isolated"
    );
    assert!(
        !pool
            .snapshot(KEY_B)
            .expect("key B snapshot")
            .quarantined_auth_failure
    );

    // A later request never touches the quarantined key; the provider is not down.
    service
        .submit(&create_request(
            "mreq_auth_2",
            "idem-auth-2",
            "ses_auth",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let second = wait_for(&service, "mreq_auth_2", |status| status.state.is_terminal()).await;
    assert_eq!(second.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 3, "only key B was used again");
}

// ---------------------------------------------------------------------------
// S5a — a pre-commitment provider failure retries inside the budget
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pre_commitment_failure_retries_within_budget() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, request, consumer, _cancel| {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                Err(failed(
                    ProviderErrorKind::ServiceUnavailable,
                    "HTTP 503 before commitment",
                    None,
                ))
            } else {
                emit_commit(consumer, CommitmentReason::UserVisibleContent);
                Ok(success_outcome(request, "retried"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")]))
            .with_dispatch_policy(DispatchPolicy {
                retry: RetryPolicy {
                    max_attempts: 3,
                    base_backoff_ms: 10,
                    max_backoff_ms: 20,
                },
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_pre_commit",
            "idem-pre-commit",
            "ses_pre_commit",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_pre_commit", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// S5b — a post-commitment provider failure is terminal and never stitched
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_commitment_failure_is_terminal_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, _request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "visible partial".to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            Err(committed_failure(
                ProviderErrorKind::StreamInterrupted,
                "stream cut after commitment",
            ))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")])),
    );

    service
        .submit(&create_request(
            "mreq_post_commit",
            "idem-post-commit",
            "ses_post_commit",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_post_commit", |status| {
        status.state.is_terminal()
    })
    .await;

    assert_eq!(terminal.state, RequestState::Failed);
    assert!(terminal.committed, "the commitment barrier was crossed");
    assert!(
        terminal.final_response.is_none(),
        "a committed failure is never stitched into a response"
    );
    assert_eq!(
        terminal.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::StreamInterrupted)
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a committed attempt is never retried"
    );

    let events = collect_events(service.registry(), "mreq_post_commit");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelStreamEvent::Completed { .. })),
        "no completion marker may follow a committed failure"
    );
}

// ---------------------------------------------------------------------------
// S6 — a tool-call stream cut mid-fragment is terminal and never stitched
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn truncated_tool_call_stream_is_terminal_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, _request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit(
                consumer,
                ModelStreamEvent::ToolCallStarted {
                    index: 0,
                    provider_call_id: Some("call_cut".to_string()),
                    tool_name: Some("read_file".to_string()),
                },
            );
            emit(
                consumer,
                ModelStreamEvent::ToolCallArgumentsDelta {
                    index: 0,
                    arguments_delta: "{\"path\":\"RE".to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::ExternalAction);
            Err(GatewayError {
                error: ProviderError::new(
                    ProviderErrorKind::StreamInterrupted,
                    "provider dropped the connection mid tool-call",
                ),
                committed: true,
                commitment_reason: Some(CommitmentReason::ExternalAction),
                attempts: Vec::new(),
                exhausted: false,
            })
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")]))
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 3,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_tool_cut",
            "idem-tool-cut",
            "ses_tool_cut",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_tool_cut", |status| {
        status.state.is_terminal()
    })
    .await;

    assert_eq!(terminal.state, RequestState::Failed);
    assert!(terminal.committed);
    assert!(terminal.final_response.is_none());
    assert_eq!(
        terminal.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::StreamInterrupted)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no retry after commitment");
    assert_eq!(
        terminal.commitment_reason,
        Some(CommitmentReason::ExternalAction)
    );

    let events = collect_events(service.registry(), "mreq_tool_cut");
    let fragments: String = events
        .iter()
        .filter_map(|event| match event {
            ModelStreamEvent::ToolCallArgumentsDelta {
                arguments_delta, ..
            } => Some(arguments_delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        fragments, "{\"path\":\"RE",
        "only the fragments of the single committed attempt survive"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelStreamEvent::ToolCallCompleted { .. })),
        "a truncated tool call is never completed from another attempt"
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::Completed { .. })));
}

// ---------------------------------------------------------------------------
// S7 — router "death" while waiting / streaming / after a stored result
// ---------------------------------------------------------------------------

/// Backend that streams text, commits and then blocks until released.
fn blocking_committed_backend(gate: Arc<Gate>, calls: Arc<AtomicU32>) -> Arc<ScriptedBackend> {
    Arc::new(ScriptedBackend::new(
        move |_cred, request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "partial".to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            gate.wait();
            Ok(success_outcome(request, "partial"))
        },
    ))
}

fn immediate_text_backend(text: &'static str, calls: Arc<AtomicU32>) -> Arc<ScriptedBackend> {
    Arc::new(ScriptedBackend::new(
        move |_cred, request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: text.to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            Ok(success_outcome(request, text))
        },
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_while_waiting_resumes_at_next_eligible_at() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_restart_wait";

    // Seed a request parked in WaitingRetry with a cooldown in the future.
    {
        let registry = wind_router::RequestRegistry::open(&db).unwrap();
        registry
            .submit(&create_request(
                request_id,
                "idem-restart-wait",
                "ses_restart_wait",
                Some("scripted"),
                Some(8_000),
            ))
            .unwrap();
        let input = registry.begin_run(request_id).unwrap().unwrap();
        let eligible = Timestamp::now_utc().plus_millis(600).unwrap();
        let error = ProviderError::new(ProviderErrorKind::RateLimit, "cooldown");
        assert!(registry
            .schedule_retry(request_id, input.generation, eligible, &error)
            .unwrap());
        assert_eq!(
            registry.status(request_id).unwrap().unwrap().state,
            RequestState::WaitingRetry
        );
    }

    let calls: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(ScriptedBackend::new({
        let calls = Arc::clone(&calls);
        move |_cred, request, consumer, _cancel| {
            calls.lock().unwrap().push(Instant::now());
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            Ok(success_outcome(request, "resumed-after-restart"))
        }
    }));

    let restarted_at = Instant::now();
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")])),
    );
    service.resume();

    let terminal = wait_for(&service, request_id, |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(
        terminal.final_response.unwrap().text,
        "resumed-after-restart"
    );
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].duration_since(restarted_at) >= Duration::from_millis(400),
        "the restart must continue waiting until next_eligible_at, not run early"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_while_streaming_marks_unknown_and_interrupts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_restart_stream";

    let (gate, release) = gate();
    let calls = Arc::new(AtomicU32::new(0));
    let service_a = Arc::new(
        RouterService::open(
            blocking_committed_backend(Arc::clone(&gate), Arc::clone(&calls)),
            None,
            &db,
        )
        .unwrap()
        .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")])),
    );
    service_a
        .submit(&create_request(
            request_id,
            "idem-restart-stream",
            "ses_restart_stream",
            Some("scripted"),
            Some(60_000),
        ))
        .unwrap();
    let committed = wait_for(&service_a, request_id, |status| status.committed).await;
    assert_eq!(committed.state, RequestState::Running);
    drop(service_a);

    // The router "dies" mid-stream; a fresh owner recovers the database.
    let service_b = Arc::new(
        RouterService::open(
            immediate_text_backend("must-not-run", Arc::new(AtomicU32::new(0))),
            None,
            &db,
        )
        .unwrap()
        .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")])),
    );
    service_b.resume();

    let recovered = service_b.status(request_id).unwrap().unwrap();
    assert_eq!(recovered.state, RequestState::Failed);
    assert!(recovered.final_response.is_none(), "never stitched");
    assert_eq!(
        recovered.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::StreamInterrupted)
    );

    let attempts: Vec<PersistedAttempt> = service_b
        .registry()
        .store()
        .attempts_for(request_id)
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        attempts[0].outcome, ATTEMPT_UNKNOWN,
        "an in-flight attempt has an unknown outcome after a crash"
    );

    // The stale worker is fenced and cannot commit after recovery.
    release.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = service_b.status(request_id).unwrap().unwrap();
    assert_eq!(after.state, RequestState::Failed);
    assert!(after.final_response.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_after_a_stored_result_returns_it_without_a_new_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_restart_stored";

    let first_calls = Arc::new(AtomicU32::new(0));
    {
        let service = Arc::new(
            RouterService::open(
                immediate_text_backend("stored-result", Arc::clone(&first_calls)),
                None,
                &db,
            )
            .unwrap(),
        );
        service
            .submit(&create_request(
                request_id,
                "idem-restart-stored",
                "ses_restart_stored",
                Some("scripted"),
                Some(8_000),
            ))
            .unwrap();
        let status = wait_for(&service, request_id, |status| status.state.is_terminal()).await;
        assert_eq!(status.state, RequestState::Succeeded);
        assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    }

    let second_calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open(
            immediate_text_backend("must-not-run", Arc::clone(&second_calls)),
            None,
            &db,
        )
        .unwrap(),
    );
    service.resume();
    let status = service.status(request_id).unwrap().unwrap();
    assert_eq!(status.state, RequestState::Succeeded);
    assert_eq!(status.final_response.unwrap().text, "stored-result");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        0,
        "a stored result must never be recomputed"
    );
}

// ---------------------------------------------------------------------------
// S8 — a client that loses the submit response reconnects by idempotency key
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_that_loses_the_submit_response_reconnects_by_idempotency() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = immediate_text_backend("detached-response", Arc::clone(&calls));
    let service =
        Arc::new(RouterService::open(backend, Some("p7-token".to_string()), &db).unwrap());
    let router = start_http(Arc::clone(&service), "p7-token");

    let create = create_request(
        "mreq_submit_lost",
        "idem-submit-lost",
        "ses_submit_lost",
        Some("scripted"),
        Some(8_000),
    );
    let body = serde_json::to_string(&create).unwrap();
    let addr = router
        .base_url
        .strip_prefix("http://")
        .expect("plain http base url")
        .to_string();
    let request = format!(
        "POST /v1/model-requests HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Authorization: Bearer p7-token\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        len = body.len()
    );
    {
        use std::io::Write;
        let mut socket = std::net::TcpStream::connect(&addr).expect("connect to the router");
        socket.write_all(request.as_bytes()).expect("send request");
        socket.flush().unwrap();
        // Hold the connection briefly so the request is definitely delivered,
        // then drop it without ever reading the submit response.
        std::thread::sleep(Duration::from_millis(300));
    }

    // Reconnect with the same idempotency key: it resolves to the same logical
    // request and creates no second physical attempt.
    let client = router.client();
    let admitted = client.submit(&create).await.expect("idempotent replay");
    assert_eq!(admitted.request_id, "mreq_submit_lost");
    let terminal = wait_for_client(&client, "mreq_submit_lost", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.final_response.unwrap().text, "detached-response");
    assert_eq!(terminal.attempts_count, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    router.stop();
}

// ---------------------------------------------------------------------------
// S9 — cancel racing completion yields one consistent terminal outcome
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_before_finalize_wins_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let (gate, release) = gate();
    let committed = Arc::new(AtomicBool::new(false));
    let backend = Arc::new(ScriptedBackend::new({
        let committed = Arc::clone(&committed);
        move |_cred, request, consumer, _cancel| {
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "about to finish".to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            committed.store(true, Ordering::SeqCst);
            gate.wait();
            Ok(success_outcome(request, "about to finish"))
        }
    }));
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![cred(KEY_A, "scripted:a")])),
    );

    service
        .submit(&create_request(
            "mreq_cancel_race",
            "idem-cancel-race",
            "ses_cancel_race",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !committed.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "backend never committed");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Cancel lands before the worker reports its success.
    let cancelled = service.cancel("mreq_cancel_race").unwrap().unwrap();
    assert_eq!(cancelled.state, RequestState::Cancelled);
    release.send(()).unwrap();

    let terminal = wait_for(&service, "mreq_cancel_race", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Cancelled);
    assert!(
        terminal.final_response.is_none(),
        "a cancelled request owns no final response even after the worker returns"
    );
    // Repeated reads keep the same single terminal outcome.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        service.status("mreq_cancel_race").unwrap().unwrap().state,
        RequestState::Cancelled
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completion_before_cancel_wins_and_cancel_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let backend = immediate_text_backend("already-done", Arc::new(AtomicU32::new(0)));
    let service = Arc::new(RouterService::open(backend, None, &db).unwrap());

    service
        .submit(&create_request(
            "mreq_complete_race",
            "idem-complete-race",
            "ses_complete_race",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_complete_race", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);

    // A late cancel cannot rewrite a completed request.
    let after = service.cancel("mreq_complete_race").unwrap().unwrap();
    assert_eq!(after.state, RequestState::Succeeded);
    assert!(after.final_response.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn cancel_and_completion_stress_keeps_one_consistent_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let backend = Arc::new(ScriptedBackend::new(|_cred, request, consumer, _cancel| {
        // A short lived attempt so cancel and completion genuinely race.
        std::thread::sleep(Duration::from_millis(15));
        emit(
            consumer,
            ModelStreamEvent::TextDelta {
                text: "raced".to_string(),
            },
        );
        emit_commit(consumer, CommitmentReason::UserVisibleContent);
        Ok(success_outcome(request, "raced"))
    }));
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(CredentialPool::new(vec![
                cred(KEY_A, "scripted:a").with_concurrency_limit(8)
            ]))
            .with_dispatch_policy(DispatchPolicy {
                max_transport_slots: 8,
                max_pending_requests: 256,
                ..DispatchPolicy::default()
            }),
    );

    let total = 24u32;
    for index in 0..total {
        service
            .submit(&create_request(
                &format!("mreq_race_{index}"),
                &format!("idem-race-{index}"),
                &format!("ses_race_{}", index % 4),
                Some("scripted"),
                Some(8_000),
            ))
            .unwrap();
    }
    // Race a cancel against roughly half of the requests.
    for index in 0..total {
        if index % 2 == 0 {
            let _ = service.cancel(&format!("mreq_race_{index}"));
        }
    }

    for index in 0..total {
        let request_id = format!("mreq_race_{index}");
        let terminal = wait_for(&service, &request_id, |status| status.state.is_terminal()).await;
        assert!(
            matches!(
                terminal.state,
                RequestState::Succeeded | RequestState::Cancelled
            ),
            "unexpected terminal state {:?} for {request_id}",
            terminal.state
        );
        if terminal.state == RequestState::Cancelled {
            assert!(
                terminal.final_response.is_none(),
                "cancelled request {request_id} must not carry a response"
            );
        } else {
            assert!(
                terminal.final_response.is_some(),
                "succeeded request {request_id} must carry a response"
            );
        }
        // Re-reading never flips the outcome.
        let again = service.status(&request_id).unwrap().unwrap();
        assert_eq!(again.state, terminal.state);
    }
}

// ---------------------------------------------------------------------------
// S10 — a paid route under FreeOnly receives no physical dispatch
// ---------------------------------------------------------------------------

const PAID_MODEL: &str = "acme/paid-model";
const PAID_PROVIDER: &str = "acme";

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

fn paid_catalog() -> StaticModelCatalog {
    let provider = ProviderRecord {
        provider_id: PAID_PROVIDER.to_string(),
        protocol: ProviderProtocol::Scripted,
        display_name: "Acme".to_string(),
        default_endpoint: None,
    };
    let model = ModelRecord {
        model_id: PAID_MODEL.to_string(),
        provider_id: PAID_PROVIDER.to_string(),
        provider_model_id: "paid-model".to_string(),
        display_name: "Paid Model".to_string(),
        aliases: vec!["paid-model".to_string()],
        capabilities: ModelCapabilitySet::new()
            .supported(ModelCapability::Text)
            .supported(ModelCapability::Streaming),
        context_limit: Some(8_192),
        max_output_tokens: Some(1_024),
        pricing: None,
        cost_class: ModelCostClass::Paid,
        cost_evidence: Some(ModelCostEvidence::new(
            "phase7-paid-fixture",
            Timestamp::now_utc(),
        )),
    };
    StaticModelCatalog::new(vec![provider], vec![model]).expect("paid catalog is valid")
}

fn paid_gateway(
    adapter: Arc<ScriptedAdapter>,
    access: ModelAccessPolicy,
) -> Arc<ModelGatewayService> {
    let instance = ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new("acme-paid"),
        provider_id: PAID_PROVIDER.to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: PAID_MODEL.to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    };
    Arc::new(ModelGatewayService::new(
        Arc::new(paid_catalog()),
        wind_model::application::GatewayConfig {
            instances: vec![instance],
            default_instance_id: Some("acme-paid".to_string()),
            limits: GatewayLimits::default(),
            retry: RetryPolicy {
                max_attempts: 1,
                base_backoff_ms: 1,
                max_backoff_ms: 2,
            },
            fallback_enabled: false,
            buffer_events: 64,
            reliability: ReliabilityPolicy::default(),
            access,
        },
        vec![adapter],
        Arc::new(NoCredentials),
        Arc::new(RouterIdSource::new()) as Arc<dyn IdSource>,
    ))
}

fn paid_request(request_id: &str, idempotency_key: &str) -> CreateRequest {
    let mut create = create_request(request_id, idempotency_key, "ses_paid", None, Some(8_000));
    create.model_id = PAID_MODEL.to_string();
    create.with_computed_hash()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paid_route_under_free_only_is_never_physically_dispatched() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let gateway = paid_gateway(Arc::clone(&adapter), ModelAccessPolicy::free_only());
    let service = Arc::new(RouterService::open(gateway, None, &db).unwrap());

    service
        .submit(&paid_request("mreq_paid_denied", "idem-paid-denied"))
        .unwrap();
    let terminal = wait_for(&service, "mreq_paid_denied", |status| {
        status.state.is_terminal()
    })
    .await;

    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        adapter.call_count(),
        0,
        "a denied paid route must never reach the provider"
    );
    assert!(
        terminal
            .attempts
            .iter()
            .any(|attempt| attempt.access_skip_reason
                == Some(ModelAccessSkipReason::PaidNotAuthorized)),
        "the attempt ledger explains the access skip: {:?}",
        terminal.attempts
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicitly_authorized_paid_route_is_dispatched() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let access = ModelAccessPolicy::new(
        CostRoutingMode::AuthorizedPaidFallback,
        UnknownCostPolicy::Deny,
        vec![PaidModelAuthorization::new(PAID_PROVIDER, PAID_MODEL)],
    );
    let gateway = paid_gateway(Arc::clone(&adapter), access);
    let service = Arc::new(RouterService::open(gateway, None, &db).unwrap());

    service
        .submit(&paid_request(
            "mreq_paid_authorized",
            "idem-paid-authorized",
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_paid_authorized", |status| {
        status.state.is_terminal()
    })
    .await;

    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(adapter.call_count(), 1);
}

// ---------------------------------------------------------------------------
// S11 — an unpersistable request is never confirmed as accepted
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_write_failure_is_never_confirmed_as_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = immediate_text_backend("must-not-run", Arc::clone(&calls));
    let service =
        Arc::new(RouterService::open(backend, Some("p7-token".to_string()), &db).unwrap());
    let router = start_http(Arc::clone(&service), "p7-token");
    let client = router.client();

    // A second connection holds the single WAL write lock, so every durable
    // write from the service is refused.
    let locker = rusqlite::Connection::open(&db).unwrap();
    locker.busy_timeout(Duration::from_millis(100)).unwrap();
    locker.execute_batch("BEGIN IMMEDIATE;").unwrap();

    let create = create_request(
        "mreq_store_fail",
        "idem-store-fail",
        "ses_store_fail",
        Some("scripted"),
        Some(8_000),
    );
    let result = client.submit(&create).await;
    assert_eq!(
        result,
        Err(RouterClientError::HttpStatus(500)),
        "the service must not confirm a request it could not persist"
    );

    // Release the lock: the same idempotency key now persists normally.
    locker.execute_batch("ROLLBACK;").unwrap();
    drop(locker);
    let admitted = client.submit(&create).await.expect("submit after recovery");
    assert_eq!(admitted.request_id, "mreq_store_fail");
    let terminal = wait_for_client(&client, "mreq_store_fail", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    router.stop();
}

// ---------------------------------------------------------------------------
// S12 — a transport that refuses to stop cannot exceed the concurrency ceiling
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transport_that_refuses_to_stop_holds_its_slot_until_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![cred(KEY_A, "scripted:a").with_concurrency_limit(1)]);
    let stubborn_running = Arc::new(AtomicBool::new(false));
    let backend = Arc::new(ScriptedBackend::new({
        let stubborn_running = Arc::clone(&stubborn_running);
        move |_cred, request, consumer, _cancel| {
            if request.request_id == "mreq_stubborn" {
                stubborn_running.store(true, Ordering::SeqCst);
                emit(
                    consumer,
                    ModelStreamEvent::ReasoningDelta {
                        text: "ignoring cancellation".to_string(),
                    },
                );
                // Deliberately ignore the cancel token for well past the grace.
                std::thread::sleep(Duration::from_millis(2_500));
                stubborn_running.store(false, Ordering::SeqCst);
                return Err(failed(ProviderErrorKind::Cancelled, "late cancel", None));
            }
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "second-served".to_string(),
                },
            );
            emit_commit(consumer, CommitmentReason::UserVisibleContent);
            Ok(success_outcome(request, "second-served"))
        }
    }));
    let service = Arc::new(
        RouterService::open(backend, None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_transport_slots: 1,
                ..DispatchPolicy::default()
            })
            .with_timeout_profile(TimeoutProfile {
                attempt_timeout_ms: 5_000,
                first_meaningful_event_timeout_ms: 2_000,
                stream_idle_timeout_ms: 120,
                transport_cleanup_grace_ms: 100,
                min_viable_attempt_budget_ms: 50,
            }),
    );

    // Sample the router's transport gate and the credential accounting while
    // the unresponsive worker is still alive.
    let max_transport = Arc::new(AtomicU32::new(0));
    let max_credential = Arc::new(AtomicU32::new(0));
    let watcher_stop = Arc::new(AtomicBool::new(false));
    let watcher = tokio::spawn({
        let service = Arc::clone(&service);
        let pool = pool.clone();
        let max_transport = Arc::clone(&max_transport);
        let max_credential = Arc::clone(&max_credential);
        let watcher_stop = Arc::clone(&watcher_stop);
        async move {
            while !watcher_stop.load(Ordering::SeqCst) {
                let in_flight = service.scheduler().in_flight() as u32;
                max_transport.fetch_max(in_flight, Ordering::SeqCst);
                if let Some(snapshot) = pool.snapshot(KEY_A) {
                    max_credential.fetch_max(snapshot.active_in_flight, Ordering::SeqCst);
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    });

    service
        .submit(&create_request(
            "mreq_stubborn",
            "idem-stubborn",
            "ses_stubborn",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let first = wait_for(&service, "mreq_stubborn", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(first.state, RequestState::Failed);
    assert_eq!(
        first.timeout_diagnostics().map(|d| d.kind),
        Some(TimeoutKind::StreamIdleTimeout)
    );
    assert!(
        stubborn_running.load(Ordering::SeqCst),
        "the provider worker is still running after abandonment"
    );

    // The abandoned worker keeps its transport slot (and credential lease)
    // until it returns: the next request must wait for the physical worker
    // instead of overlapping it. This is the hard bound behind S12.
    let abandoned = service.metrics_snapshot().unwrap();
    assert!(
        abandoned.abandoned_workers_active >= 1,
        "the abandoned worker must be tracked while it runs"
    );
    assert_eq!(
        service.scheduler().in_flight(),
        1,
        "the abandoned worker still holds the only transport slot"
    );

    service
        .submit(&create_request(
            "mreq_after_abandon",
            "idem-after-abandon",
            "ses_after_abandon",
            Some("scripted"),
            Some(8_000),
        ))
        .unwrap();
    let mut queued = false;
    for _ in 0..200 {
        if service.scheduler().waiting() >= 1 {
            queued = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        queued,
        "the second request must queue behind the abandoned worker's slot"
    );
    assert!(
        stubborn_running.load(Ordering::SeqCst),
        "the second request was queued while the zombie was still alive"
    );

    let second = wait_for(&service, "mreq_after_abandon", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(second.state, RequestState::Succeeded);
    assert_eq!(second.final_response.unwrap().text, "second-served");

    // Let the zombie finish, then stop sampling.
    let drain = Instant::now() + Duration::from_secs(3);
    while stubborn_running.load(Ordering::SeqCst) && Instant::now() < drain {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    watcher_stop.store(true, Ordering::SeqCst);
    watcher.await.unwrap();

    assert!(
        max_transport.load(Ordering::SeqCst) <= 1,
        "the transport gate never exceeded its ceiling"
    );
    assert!(
        max_credential.load(Ordering::SeqCst) <= 1,
        "credential concurrency accounting never exceeded the limit"
    );
}

// ---------------------------------------------------------------------------
// HTTP harness
// ---------------------------------------------------------------------------

/// Handle to a router service serving on a background thread. Dropping it
/// detaches the thread; `stop` ends the accept loop.
struct TestRouter {
    base_url: String,
    token: Option<String>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl TestRouter {
    fn client(&self) -> RouterClient {
        RouterClient::new(self.base_url.clone(), self.token.clone()).expect("router client")
    }

    fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn start_http(service: Arc<RouterService>, token: &str) -> TestRouter {
    let (addr_tx, addr_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("server runtime");
        runtime.block_on(async move {
            service.resume();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind ephemeral port");
            let addr = listener.local_addr().expect("local addr");
            let _ = addr_tx.send(addr);
            let server = wind_router::http::serve_listener(service, listener);
            tokio::select! {
                _ = server => {}
                _ = stop_rx => {}
            }
        });
    });
    let addr = addr_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("router bound an ephemeral port");
    wait_until_listening(addr.port());
    TestRouter {
        base_url: format!("http://{addr}"),
        token: Some(token.to_string()),
        stop: Some(stop_tx),
    }
}

fn wait_until_listening(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "router did not start listening");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// A release gate shared by the crash/cancel fixtures
// ---------------------------------------------------------------------------

struct Gate {
    rx: Mutex<mpsc::Receiver<()>>,
}

impl Gate {
    fn wait(&self) {
        let _ = self
            .rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .recv();
    }
}

fn gate() -> (Arc<Gate>, mpsc::Sender<()>) {
    let (tx, rx) = mpsc::channel();
    (Arc::new(Gate { rx: Mutex::new(rx) }), tx)
}
