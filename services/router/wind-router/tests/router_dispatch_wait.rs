//! Phase 4 — wait-based dispatch loop (ADR-017 §3.4/§6, `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md`).
//!
//! The eight mandatory scenarios:
//!
//! 1. `429` key A -> switch to key B -> `429` key B -> wait out the cooldown ->
//!    succeed (waiting consumes no attempt budget)
//! 2. transient `5xx` retries with exponential backoff + jitter and completes
//!    inside the attempt/time budget
//! 3. a bad payload (`400`) fails immediately and never cycles other keys
//! 4. a context overflow fails immediately so Wind can compact the context
//! 5. a request waiting for a cooldown expires when the total deadline passes,
//!    without opening an attempt past the deadline
//! 6. cancel interrupts a 30s cooldown wait at once -> `Cancelled`
//! 7. session fairness: a burst from session 1 does not starve session 2
//! 8. a transport slot is released only after the blocking worker has cleaned up
//!
//! Plus the bounded-queue overload path and the per-key attempt budget.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::application::{
    AttemptRecord, FailurePhase, GatewayConsumer, GatewayError, GatewayOutcome,
};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, GenerationOptions, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderMetadata, RequestTimeouts, Timestamp, Usage,
};
use wind_router::{
    CreateRequest, CredentialConfig, CredentialPool, DispatchPolicy, RequestBudget, RequestState,
    RequestStatusResponse, RouterBackend, RouterService, SubmitOutcome,
};

const KEY: &str = "cred_scripted";

fn cred(id: &str, group: &str) -> CredentialConfig {
    CredentialConfig::new(id, format!("env://{id}_KEY"), "scripted", group)
}

fn single_key_pool() -> CredentialPool {
    CredentialPool::new(vec![cred(KEY, "scripted:key").with_concurrency_limit(1)])
}

fn emit(consumer: &mut dyn GatewayConsumer, event: ModelStreamEvent) {
    let _ = consumer.on_event(&event);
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

fn attempt_record(request: &ModelRequest) -> AttemptRecord {
    AttemptRecord {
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
        attempts: vec![attempt_record(request)],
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

type CredRunner = dyn Fn(
        Option<&str>,
        &ModelRequest,
        &mut dyn GatewayConsumer,
        &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError>
    + Send
    + Sync;

/// Backend whose behaviour depends on the pool's selected `credential_id`, so
/// the tests can observe key switching.
struct CredBackend {
    runner: Box<CredRunner>,
}

impl CredBackend {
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

impl RouterBackend for CredBackend {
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

fn create_request(
    request_id: &str,
    idempotency_key: &str,
    session_id: &str,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new(session_id).unwrap(),
        turn_id: TurnId::new("trn_dispatch").unwrap(),
        idempotency_key: idempotency_key.to_string(),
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
        budget: RequestBudget {
            time_budget_ms,
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: "corr_dispatch".to_string(),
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
    let deadline = Instant::now() + Duration::from_secs(15);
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

async fn wait_for_scheduler<F>(service: &RouterService, predicate: F)
where
    F: Fn(&wind_router::DispatchScheduler) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if predicate(service.scheduler()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "scheduler condition never satisfied (in_flight={}, waiting={})",
            service.scheduler().in_flight(),
            service.scheduler().waiting()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

// ---------------------------------------------------------------------------
// 1. 429 -> switch key -> 429 -> wait cooldown -> success
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rate_limit_switches_key_waits_and_then_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred("key_a", "scripted:a").with_priority(0),
        cred("key_b", "scripted:b").with_priority(1),
    ]);
    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        let seen = Arc::clone(&seen);
        move |credential, request, consumer, _cancel| {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            if let Some(id) = credential {
                seen.lock().unwrap().push(id.to_string());
            }
            if attempt < 2 {
                Err(failed(ProviderErrorKind::RateLimit, "429", Some(250)))
            } else {
                emit(
                    consumer,
                    ModelStreamEvent::TextDelta {
                        text: "recovered".to_string(),
                    },
                );
                emit_commit(consumer);
                Ok(success_outcome(request, "recovered"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 6,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_429",
            "idem-429",
            "ses_429",
            Some(8_000),
        ))
        .unwrap();

    let waiting = wait_for(&service, "mreq_429", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;
    assert!(
        waiting.next_eligible_at_utc.is_some(),
        "the cooldown deadline is recorded"
    );

    let terminal = wait_for(&service, "mreq_429", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 3, "A, B, then the probe");
    assert_eq!(terminal.attempts_count, 3, "each dispatch is one attempt");

    let seen = seen.lock().unwrap().clone();
    assert!(seen.contains(&"key_a".to_string()), "key A was tried");
    assert!(seen.contains(&"key_b".to_string()), "key B was tried");

    let audit = pool.audit_events();
    for key in ["key_a", "key_b"] {
        assert!(
            audit.iter().any(|event| {
                event.credential_id == key && event.action.as_str() == "rate_limited"
            }),
            "{key} received a cooldown"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Transient 5xx retries with backoff and completes in budget
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_failures_retry_with_backoff_and_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = single_key_pool();
    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, request, consumer, _cancel| {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                Err(failed(
                    ProviderErrorKind::ProviderInternal,
                    "HTTP 500",
                    None,
                ))
            } else {
                emit(
                    consumer,
                    ModelStreamEvent::TextDelta {
                        text: "ok".to_string(),
                    },
                );
                emit_commit(consumer);
                Ok(success_outcome(request, "ok"))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool)
            .with_dispatch_policy(DispatchPolicy {
                retry: wind_model::application::RetryPolicy {
                    max_attempts: 3,
                    base_backoff_ms: 20,
                    max_backoff_ms: 100,
                },
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_5xx",
            "idem-5xx",
            "ses_5xx",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_5xx", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(terminal.attempts_count, 3);
}

// ---------------------------------------------------------------------------
// 3. Invalid payload fails immediately without cycling keys
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_provider_failure_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            let error = ProviderError::new(ProviderErrorKind::Connection, "connection lost");
            let mut attempt = attempt_record(request);
            attempt.provider_id = "external".to_string();
            attempt.committed = false;
            attempt.error = Some(error.clone());
            attempt.phase = Some(FailurePhase::RequestSent);
            Err(GatewayError {
                error,
                committed: false,
                commitment_reason: None,
                attempts: vec![attempt],
                exhausted: true,
            })
        }
    });
    let service = Arc::new(RouterService::open(Arc::new(backend), None, &db).unwrap());

    service
        .submit(&create_request(
            "mreq_ambiguous",
            "idem-ambiguous",
            "ses_ambiguous",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_ambiguous", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert!(!terminal.error.expect("typed failure").retryable);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(terminal.attempts_count, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_attempt_phase_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            let error = ProviderError::new(ProviderErrorKind::StreamInterrupted, "tool call cut");
            let mut attempt = attempt_record(request);
            attempt.provider_id = "external".to_string();
            attempt.committed = false;
            attempt.error = Some(error.clone());
            attempt.phase = Some(FailurePhase::ToolCallEmitted);
            Err(GatewayError {
                error,
                committed: false,
                commitment_reason: None,
                attempts: vec![attempt],
                exhausted: false,
            })
        }
    });
    let service = Arc::new(RouterService::open(Arc::new(backend), None, &db).unwrap());

    service
        .submit(&create_request(
            "mreq_terminal_phase",
            "idem-terminal-phase",
            "ses_terminal_phase",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_terminal_phase", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_payload_fails_without_switching_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![
        cred("key_a", "scripted:a").with_priority(0),
        cred("key_b", "scripted:b").with_priority(1),
    ]);
    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, _request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(failed(
                ProviderErrorKind::InvalidRequest,
                "400 bad payload",
                None,
            ))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone()),
    );

    service
        .submit(&create_request(
            "mreq_400",
            "idem-400",
            "ses_400",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_400", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        terminal.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::InvalidRequest)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no key cycling");
    assert_eq!(terminal.attempts_count, 1);

    let audit = pool.audit_events();
    assert!(
        !audit.iter().any(|event| event.credential_id == "key_b"),
        "the second key must never be selected"
    );
}

// ---------------------------------------------------------------------------
// 4. Context overflow fails immediately
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_overflow_fails_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, _request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(failed(
                ProviderErrorKind::ContextOverflow,
                "context length exceeded",
                None,
            ))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool()),
    );

    service
        .submit(&create_request(
            "mreq_ctx",
            "idem-ctx",
            "ses_ctx",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_ctx", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        terminal.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::ContextOverflow)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 5. Deadline expires while waiting for a cooldown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deadline_expires_while_waiting_for_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, _request, _consumer, _cancel| {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                Err(failed(ProviderErrorKind::RateLimit, "429", Some(150)))
            } else {
                // The next cooldown outlives the total request deadline.
                Err(failed(ProviderErrorKind::RateLimit, "429", Some(60_000)))
            }
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool()),
    );

    service
        .submit(&create_request(
            "mreq_expire",
            "idem-expire",
            "ses_expire",
            Some(1_200),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_expire", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Expired);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "no attempt is opened after the deadline"
    );
    assert_eq!(terminal.attempts_count, 2);
}

// ---------------------------------------------------------------------------
// 6. Cancel interrupts a long cooldown wait immediately
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_interrupts_a_cooldown_wait_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, _request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(failed(ProviderErrorKind::RateLimit, "429", Some(30_000)))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool()),
    );

    service
        .submit(&create_request(
            "mreq_cancel_wait",
            "idem-cancel-wait",
            "ses_cancel_wait",
            Some(60_000),
        ))
        .unwrap();
    wait_for(&service, "mreq_cancel_wait", |status| {
        status.state == RequestState::WaitingRetry
    })
    .await;

    let started = Instant::now();
    service.cancel("mreq_cancel_wait").unwrap();
    let terminal = wait_for(&service, "mreq_cancel_wait", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "cancel must interrupt the 30s wait at once (took {:?})",
        started.elapsed()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 7. Session fairness
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_fairness_serves_a_late_session() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let backend = CredBackend::new({
        let order = Arc::clone(&order);
        move |_credential, request, consumer, _cancel| {
            order.lock().unwrap().push(request.request_id.clone());
            std::thread::sleep(Duration::from_millis(250));
            emit_commit(consumer);
            Ok(success_outcome(request, "ok"))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_dispatch_policy(DispatchPolicy {
                max_transport_slots: 1,
                ..DispatchPolicy::default()
            }),
    );

    // Session 1 opens with a burst of five requests.
    for index in 0..5 {
        let request = create_request(
            &format!("mreq_s1_{index}"),
            &format!("idem-s1-{index}"),
            "ses_burst_one",
            Some(10_000),
        );
        service.submit(&request).unwrap();
    }
    // The first request holds the only transport slot; the rest are queued.
    wait_for_scheduler(&service, |scheduler| {
        scheduler.in_flight() == 1 && scheduler.waiting() >= 4
    })
    .await;

    // A different session arrives late.
    service
        .submit(&create_request(
            "mreq_s2",
            "idem-s2",
            "ses_burst_two",
            Some(10_000),
        ))
        .unwrap();
    wait_for_scheduler(&service, |scheduler| scheduler.waiting() >= 5).await;

    for index in 0..5 {
        wait_for(&service, &format!("mreq_s1_{index}"), |status| {
            status.state.is_terminal()
        })
        .await;
    }
    wait_for(&service, "mreq_s2", |status| status.state.is_terminal()).await;

    let order = order.lock().unwrap().clone();
    assert_eq!(order.len(), 6, "every request was dispatched");
    assert_eq!(order[0], "mreq_s1_0", "the burst runs first");
    assert_eq!(
        order[1], "mreq_s2",
        "the late session is served before session 1's backlog"
    );
}

// ---------------------------------------------------------------------------
// 8. Transport slot lifecycle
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transport_slot_is_held_until_the_worker_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = single_key_pool();
    let (gate, release) = gate();
    let dispatched = Arc::new(AtomicBool::new(false));
    let backend = CredBackend::new({
        let gate = Arc::clone(&gate);
        let dispatched = Arc::clone(&dispatched);
        move |_credential, request, consumer, _cancel| {
            dispatched.store(true, Ordering::SeqCst);
            emit_commit(consumer);
            // The worker is still "live" (socket/channel not yet cleaned up).
            gate.wait();
            Ok(success_outcome(request, "cleaned-up"))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_transport_slots: 1,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_slot",
            "idem-slot",
            "ses_slot",
            Some(8_000),
        ))
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !dispatched.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "backend never dispatched");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // While the blocking worker is still running, both the transport slot and
    // the credential concurrency slot are held.
    assert_eq!(service.scheduler().in_flight(), 1);
    assert_eq!(pool.snapshot(KEY).unwrap().active_in_flight, 1);

    release.send(()).unwrap();
    let terminal = wait_for(&service, "mreq_slot", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Succeeded);

    wait_for_scheduler(&service, |scheduler| scheduler.in_flight() == 0).await;
    assert_eq!(pool.snapshot(KEY).unwrap().active_in_flight, 0);
}

// ---------------------------------------------------------------------------
// Bounded queue + per-key attempt budget
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bounded_queue_rejects_when_saturated() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let (gate, release) = gate();
    let backend = CredBackend::new({
        let gate = Arc::clone(&gate);
        move |_credential, request, consumer, _cancel| {
            emit_commit(consumer);
            gate.wait();
            Ok(success_outcome(request, "ok"))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_dispatch_policy(DispatchPolicy {
                max_pending_requests: 2,
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request("mreq_q1", "idem-q1", "ses_q", Some(10_000)))
        .unwrap();
    service
        .submit(&create_request("mreq_q2", "idem-q2", "ses_q", Some(10_000)))
        .unwrap();

    // The two admitted requests are still non-terminal, so a third is shed.
    let outcome = service
        .submit(&create_request("mreq_q3", "idem-q3", "ses_q", Some(10_000)))
        .unwrap();
    match outcome {
        SubmitOutcome::Rejected { reason } => assert!(reason.contains("queue is full")),
        other => panic!("expected a bounded-queue rejection, got {other:?}"),
    }

    release.send(()).unwrap();
    release.send(()).unwrap();
    for id in ["mreq_q1", "mreq_q2"] {
        wait_for(&service, id, |status| status.state.is_terminal()).await;
    }
    assert!(service.status("mreq_q3").unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_key_attempt_budget_stops_an_unstable_provider() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = CredBackend::new({
        let calls = Arc::clone(&calls);
        move |_credential, _request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(failed(
                ProviderErrorKind::ServiceUnavailable,
                "HTTP 503",
                None,
            ))
        }
    });
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 10,
                max_attempts_per_key: 2,
                retry: wind_model::application::RetryPolicy {
                    max_attempts: 2,
                    base_backoff_ms: 10,
                    max_backoff_ms: 20,
                },
                ..DispatchPolicy::default()
            }),
    );

    service
        .submit(&create_request(
            "mreq_budget",
            "idem-budget",
            "ses_budget",
            Some(8_000),
        ))
        .unwrap();
    let terminal = wait_for(&service, "mreq_budget", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "a single key is never dispatched past its per-key budget"
    );
    assert_eq!(terminal.attempts_count, 2);
}
