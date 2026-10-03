//! Phase 5 — deadline separation and stream-progress detection
//! (ADR-017 §5, `docs/adr/ADR-016-model-cost-access-policy.md` §7).
//!
//! The six mandatory scenarios:
//!
//! 1. a continuous reasoning stream longer than the legacy 120s cap completes
//!    when the budget allows it (reasoning deltas keep the idle bound
//!    satisfied, and the first-token bound is sized above the reasoning phase)
//! 2. a provider that only sends internal/heartbeat events never produces a
//!    visible chunk -> `FirstVisibleOutputTimeout`
//! 3. a stream that emits a few tokens then stalls -> `StreamIdleTimeout`
//! 4. a quota wait that leaves less than the minimum viable budget does not
//!    open a physical attempt -> immediate `Expired`
//! 5. a local timeout never degrades provider/credential health
//! 6. every timeout explains itself with a kind, elapsed time and telemetry
//!
//! Plus the queue-timeout bound and the six-kind taxonomy.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::application::{AttemptRecord, GatewayConsumer, GatewayError, GatewayOutcome};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, GenerationOptions, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderMetadata, RequestTimeouts, Timestamp, Usage,
};
use wind_router::{
    CreateRequest, CredentialConfig, CredentialPool, DispatchPolicy, RequestBudget, RequestState,
    RequestStatusResponse, RouterBackend, RouterClock, RouterService, TimeoutDiagnostics,
    TimeoutKind, TimeoutProfile,
};

const KEY: &str = "cred_stream";

fn cred(id: &str, group: &str) -> CredentialConfig {
    CredentialConfig::new(id, format!("env://{id}_KEY"), "scripted", group)
}

fn single_key_pool() -> CredentialPool {
    CredentialPool::new(vec![cred(KEY, "scripted:key").with_concurrency_limit(4)])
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

fn cancelled() -> GatewayError {
    GatewayError {
        error: ProviderError::cancelled(),
        committed: false,
        commitment_reason: None,
        attempts: Vec::new(),
        exhausted: false,
    }
}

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

fn create_request(
    request_id: &str,
    idempotency_key: &str,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_stream_timeouts").unwrap(),
        turn_id: TurnId::new("trn_stream_timeouts").unwrap(),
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
        correlation_id: "corr_stream_timeouts".to_string(),
    }
    .with_computed_hash()
}

fn create_request_with_task_deadline(
    request_id: &str,
    idempotency_key: &str,
    time_budget_ms: Option<u64>,
    task_deadline_ms: Option<u64>,
) -> CreateRequest {
    let mut create = create_request(request_id, idempotency_key, time_budget_ms);
    create.budget.task_deadline_ms = task_deadline_ms;
    create.with_computed_hash()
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

/// A time-accelerated monotonic clock. `now_utc` stays real (so deadlines and
/// persisted timestamps are meaningful); only durations are compressed. The
/// backend advances it once per simulated second of model output.
#[derive(Debug, Default)]
struct AcceleratedClock {
    monotonic_ms: AtomicU64,
}

impl AcceleratedClock {
    fn advance(&self, ms: u64) {
        self.monotonic_ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl RouterClock for AcceleratedClock {
    fn monotonic_ms(&self) -> u64 {
        self.monotonic_ms.load(Ordering::SeqCst)
    }

    fn now_utc(&self) -> Timestamp {
        Timestamp::now_utc()
    }
}

// ---------------------------------------------------------------------------
// 1. Reasoning > legacy 120s cap completes when the budget allows it
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continuous_reasoning_past_the_legacy_120s_cap_completes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let clock = Arc::new(AcceleratedClock::default());
    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let clock = Arc::clone(&clock);
        let calls = Arc::clone(&calls);
        move |request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit_started(consumer, request);
            // 130 reasoning deltas, one simulated second apart: 130s of thinking
            // with no visible text, comfortably past the legacy 120s ceiling.
            for index in 0..130 {
                clock.advance(1_000);
                emit(
                    consumer,
                    ModelStreamEvent::ReasoningDelta {
                        text: format!("think {index}"),
                    },
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "answer".to_string(),
                },
            );
            emit_commit(consumer);
            Ok(success_outcome(request, "answer"))
        }
    });

    // The legacy cap was 120s; the reasoning attempt ceiling is 360s, and
    // reasoning deltas keep the idle bound satisfied. The first-token bound is
    // a different question — "has the user seen a token yet" — so it is sized
    // above the 130s reasoning phase instead of being satisfied by it.
    let profile = TimeoutProfile {
        attempt_timeout_ms: 360_000,
        first_visible_output_timeout_ms: 300_000,
        stream_idle_timeout_ms: 5_000,
        ..TimeoutProfile::default()
    };
    let injected: Arc<dyn RouterClock> = clock.clone();
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_clock(injected)
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request(
            "mreq_reasoning",
            "idem-reasoning",
            Some(600_000),
        ))
        .unwrap();

    let terminal = wait_for(&service, "mreq_reasoning", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(
        terminal.state,
        RequestState::Succeeded,
        "130s of reasoning must not be cut at the legacy 120s cap"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(terminal.timeout_diagnostics().is_none(), "no timeout fired");
    assert_eq!(terminal.final_response.unwrap().text, "answer");
}

// ---------------------------------------------------------------------------
// 2. Heartbeats alone never satisfy the first visible output bound
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heartbeat_without_progress_triggers_first_visible_output_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let calls = Arc::clone(&calls);
        move |request, consumer, cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            // Internal lifecycle events only: a transport "heartbeat" with no
            // model token is not progress.
            emit_started(consumer, request);
            let give_up = Instant::now() + Duration::from_secs(5);
            while !cancel.is_cancelled() && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(cancelled())
        }
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 5_000,
        first_visible_output_timeout_ms: 150,
        stream_idle_timeout_ms: 400,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request(
            "mreq_heartbeat",
            "idem-heartbeat",
            Some(8_000),
        ))
        .unwrap();

    let terminal = wait_for(&service, "mreq_heartbeat", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    let diagnostics = terminal
        .timeout_diagnostics()
        .expect("a typed timeout is recorded");
    assert_eq!(diagnostics.kind, TimeoutKind::FirstVisibleOutputTimeout);
    assert_eq!(diagnostics.reasoning_chunks_count, 0);
    assert_eq!(diagnostics.content_chunks_count, 0);
    assert!(
        diagnostics.first_byte_at_utc.is_some(),
        "the internal Started event is a byte but not progress"
    );
    assert!(
        diagnostics.first_meaningful_chunk_at_utc.is_none(),
        "no useful chunk ever arrived"
    );
    assert!(
        diagnostics.first_visible_output_at_utc.is_none(),
        "no text or tool chunk ever arrived either"
    );
    assert!(diagnostics.elapsed_ms >= 150, "{}", diagnostics.elapsed_ms);
}

// ---------------------------------------------------------------------------
// 3. A stalled stream triggers the idle timeout
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_stream_triggers_stream_idle_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let calls = Arc::clone(&calls);
        move |_request, consumer, cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            for index in 0..5 {
                emit(
                    consumer,
                    ModelStreamEvent::TextDelta {
                        text: format!("token {index}"),
                    },
                );
            }
            // The stream then goes silent with no terminal event.
            let give_up = Instant::now() + Duration::from_secs(5);
            while !cancel.is_cancelled() && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(cancelled())
        }
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 10_000,
        first_visible_output_timeout_ms: 1_000,
        stream_idle_timeout_ms: 150,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_idle", "idem-idle", Some(8_000)))
        .unwrap();

    let terminal = wait_for(&service, "mreq_idle", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Failed);
    let diagnostics = terminal
        .timeout_diagnostics()
        .expect("a typed timeout is recorded");
    assert_eq!(diagnostics.kind, TimeoutKind::StreamIdleTimeout);
    assert_eq!(diagnostics.content_chunks_count, 5);
    assert!(diagnostics.first_meaningful_chunk_at_utc.is_some());
    assert!(diagnostics.last_meaningful_chunk_at_utc.is_some());
    assert!(
        diagnostics.max_idle_ms >= 150,
        "the idle gap that fired is recorded: {}",
        diagnostics.max_idle_ms
    );
}

// ---------------------------------------------------------------------------
// 4. No attempt is opened when the quota wait leaves no viable budget
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quota_wait_without_viable_budget_expires_without_an_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = single_key_pool();
    // The only key is cooling for 800ms before the request arrives.
    pool.record_rate_limit(KEY, Some(800), Timestamp::now_utc());

    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let calls = Arc::clone(&calls);
        move |request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit_commit(consumer);
            Ok(success_outcome(request, "must-not-run"))
        }
    });

    // 8s budget, but an attempt needs at least 7.5s left: after the 800ms
    // cooldown only ~7.2s remain, so no attempt may be opened.
    let profile = TimeoutProfile {
        min_viable_attempt_budget_ms: 7_500,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool)
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_quota", "idem-quota", Some(8_000)))
        .unwrap();

    let terminal = wait_for(&service, "mreq_quota", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Expired);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no useless provider call");
    assert_eq!(terminal.attempts_count, 0);
    let diagnostics = terminal
        .timeout_diagnostics()
        .expect("a typed timeout is recorded");
    assert_eq!(diagnostics.kind, TimeoutKind::LogicalDeadlineExceeded);
}

// ---------------------------------------------------------------------------
// 5. A local timeout never degrades provider/credential health
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_timeout_does_not_open_the_provider_circuit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = single_key_pool();
    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let calls = Arc::clone(&calls);
        move |request, consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit_commit(consumer);
            Ok(success_outcome(request, "must-not-run"))
        }
    });

    // The whole budget is below the minimum viable attempt budget, so the gate
    // refuses on the very first attempt: a purely local stop.
    let profile = TimeoutProfile {
        min_viable_attempt_budget_ms: 9_000,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(pool.clone())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_local", "idem-local", Some(2_000)))
        .unwrap();

    let terminal = wait_for(&service, "mreq_local", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Expired);
    assert_eq!(
        terminal
            .timeout_diagnostics()
            .map(|diagnostics| diagnostics.kind),
        Some(TimeoutKind::LogicalDeadlineExceeded)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Provider/credential health is untouched: the key is not cooling, not
    // quarantined, has no probe in flight and remains selectable.
    let snapshot = pool.snapshot(KEY).expect("key snapshot");
    assert!(snapshot.cooldown_until_utc.is_none());
    assert!(!snapshot.quarantined_auth_failure);
    assert!(!snapshot.probe_in_flight);
    assert_eq!(snapshot.active_in_flight, 0);
    assert!(
        matches!(
            pool.acquire("scripted/main", Some("scripted"), Timestamp::now_utc()),
            wind_router::AcquireOutcome::Acquired(_)
        ),
        "the credential must still serve the next request"
    );
    let audit = pool.audit_events();
    assert!(
        !audit
            .iter()
            .any(|event| matches!(event.action.as_str(), "rate_limited" | "auth_quarantined")),
        "a local timeout must not record a provider/credential failure"
    );
}

// ---------------------------------------------------------------------------
// 6. Every timeout explains itself with kind + timestamps + telemetry
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeouts_are_explained_by_kind_and_timestamps() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let backend = FnBackend::new(move |_request, consumer, cancel| {
        for index in 0..5 {
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: format!("token {index}"),
                },
            );
        }
        let give_up = Instant::now() + Duration::from_secs(5);
        while !cancel.is_cancelled() && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(cancelled())
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 10_000,
        first_visible_output_timeout_ms: 1_000,
        stream_idle_timeout_ms: 150,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_explain", "idem-explain", Some(8_000)))
        .unwrap();

    let terminal = wait_for(&service, "mreq_explain", |status| {
        status.state.is_terminal()
    })
    .await;
    let error = terminal.error.clone().expect("failure recorded");
    assert_eq!(error.kind, ProviderErrorKind::Timeout);
    assert!(
        !error.retryable,
        "a local timeout is never retried in place"
    );

    let diagnostics = terminal
        .timeout_diagnostics()
        .expect("diagnostics surfaced on the status response");
    assert_eq!(diagnostics.kind, TimeoutKind::StreamIdleTimeout);
    assert!(diagnostics.elapsed_ms >= 150);
    assert!(diagnostics.timed_out_at_utc >= diagnostics.attempt_started_at_utc);
    assert_eq!(diagnostics.content_chunks_count, 5);
    assert_eq!(diagnostics.reasoning_chunks_count, 0);
    assert_eq!(diagnostics.tool_chunks_count, 0);

    // The payload is self-describing on the wire and never leaks a secret.
    let raw = serde_json::to_string(&error).unwrap();
    assert!(raw.contains(TimeoutDiagnostics::DETAILS_KEY));
    assert!(raw.contains("stream_idle_timeout"));
    assert!(raw.contains("elapsed_ms"));
    assert!(raw.contains("max_idle_ms"));
    let lowered = raw.to_lowercase();
    for needle in ["bearer", "api_key", "authorization"] {
        assert!(!lowered.contains(needle), "timeout payload leaked {needle}");
    }
}

// ---------------------------------------------------------------------------
// Task deadline supplied from above bounds the logical request deadline
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_deadline_bounds_a_long_running_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    let backend = FnBackend::new({
        let calls = Arc::clone(&calls);
        move |request, consumer, cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            emit_started(consumer, request);
            let give_up = Instant::now() + Duration::from_secs(5);
            while !cancel.is_cancelled() && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(cancelled())
        }
    });

    // A generous request budget (60s) but a 250ms task deadline: the effective
    // deadline is the task deadline, and the attempt is opened then stopped.
    let profile = TimeoutProfile {
        attempt_timeout_ms: 60_000,
        first_visible_output_timeout_ms: 5_000,
        stream_idle_timeout_ms: 5_000,
        min_viable_attempt_budget_ms: 50,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request_with_task_deadline(
            "mreq_task",
            "idem-task",
            Some(60_000),
            Some(250),
        ))
        .unwrap();

    let terminal = wait_for(&service, "mreq_task", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Expired);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        terminal
            .timeout_diagnostics()
            .map(|diagnostics| diagnostics.kind),
        Some(TimeoutKind::LogicalDeadlineExceeded)
    );
}

// ---------------------------------------------------------------------------
// Attempt-duration ceiling stops an endlessly progressing attempt
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attempt_ceiling_stops_an_endlessly_progressing_stream() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let backend = FnBackend::new(move |_request, consumer, cancel| {
        // Constant progress: first-event and idle bounds never fire, but the
        // per-attempt ceiling must still stop the request.
        let give_up = Instant::now() + Duration::from_secs(5);
        while !cancel.is_cancelled() && Instant::now() < give_up {
            emit(
                consumer,
                ModelStreamEvent::ReasoningDelta {
                    text: "still thinking".to_string(),
                },
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(cancelled())
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 200,
        // Both whole-attempt bounds are deliberately above the 200ms ceiling:
        // this stream never emits a visible token, and the point of the test is
        // that the attempt ceiling — not the token bound — is what stops it.
        first_visible_output_timeout_ms: 5_000,
        stream_idle_timeout_ms: 5_000,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_attempt", "idem-attempt", Some(8_000)))
        .unwrap();

    let terminal = wait_for(&service, "mreq_attempt", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    let diagnostics = terminal.timeout_diagnostics().expect("typed timeout");
    assert_eq!(diagnostics.kind, TimeoutKind::AttemptDurationTimeout);
    assert!(diagnostics.reasoning_chunks_count > 0);
}

// ---------------------------------------------------------------------------
// A reasoning-only stream is stopped by the first-token bound, not the idle one
// ---------------------------------------------------------------------------

/// The end-to-end half of the `is_meaningful_event` / `is_visible_output_event`
/// split. Thinking keeps the idle timer satisfied forever, so before the split
/// the first-token bound could never fire and the request ran until the attempt
/// ceiling. The verdict here must name the reason the user would recognise:
/// nothing was ever shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reasoning_only_stream_dies_of_the_first_visible_output_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let clock = Arc::new(AcceleratedClock::default());
    let backend = FnBackend::new({
        let clock = Arc::clone(&clock);
        move |request, consumer, cancel| {
            emit_started(consumer, request);
            // 2s of simulated thinking, a delta every 50ms: the widest gap is
            // 50ms against a 5s idle bound, so idle is never in play.
            for index in 0..40 {
                clock.advance(50);
                emit(
                    consumer,
                    ModelStreamEvent::ReasoningDelta {
                        text: format!("think {index}"),
                    },
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            let give_up = Instant::now() + Duration::from_secs(5);
            while !cancel.is_cancelled() && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(cancelled())
        }
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 60_000,
        first_visible_output_timeout_ms: 1_000,
        stream_idle_timeout_ms: 5_000,
        ..TimeoutProfile::default()
    };
    let injected: Arc<dyn RouterClock> = clock.clone();
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_clock(injected)
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request(
            "mreq_thinking",
            "idem-thinking",
            Some(60_000),
        ))
        .unwrap();

    let terminal = wait_for(&service, "mreq_thinking", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    let diagnostics = terminal
        .timeout_diagnostics()
        .expect("a typed timeout is recorded");
    assert_eq!(
        diagnostics.kind,
        TimeoutKind::FirstVisibleOutputTimeout,
        "nothing visible ever arrived; a stall is not what happened here"
    );
    assert!(
        diagnostics.reasoning_chunks_count > 0,
        "the model was thinking"
    );
    assert!(
        diagnostics.first_meaningful_chunk_at_utc.is_some(),
        "…and thinking counts as progress"
    );
    assert!(
        diagnostics.first_visible_output_at_utc.is_none(),
        "…but never as visible output"
    );
    assert!(
        diagnostics.elapsed_ms >= 1_000,
        "{}",
        diagnostics.elapsed_ms
    );
}

// ---------------------------------------------------------------------------
// Transport cleanup grace: a worker that ignores cancellation is abandoned
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_that_ignores_cancellation_is_abandoned_after_the_grace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let backend = FnBackend::new(move |_request, consumer, _cancel| {
        // Deliberately ignore the cancellation token: the router must stop
        // waiting after the transport cleanup grace instead of hanging.
        emit(
            consumer,
            ModelStreamEvent::ReasoningDelta {
                text: "ignoring cancel".to_string(),
            },
        );
        std::thread::sleep(Duration::from_millis(600));
        Err(cancelled())
    });

    let profile = TimeoutProfile {
        attempt_timeout_ms: 5_000,
        first_visible_output_timeout_ms: 1_000,
        stream_idle_timeout_ms: 100,
        transport_cleanup_grace_ms: 100,
        ..TimeoutProfile::default()
    };
    let service = Arc::new(
        RouterService::open(Arc::new(backend), None, &db)
            .unwrap()
            .with_pool(single_key_pool())
            .with_timeout_profile(profile),
    );

    service
        .submit(&create_request("mreq_abandon", "idem-abandon", Some(8_000)))
        .unwrap();

    let started = Instant::now();
    let terminal = wait_for(&service, "mreq_abandon", |status| {
        status.state.is_terminal()
    })
    .await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(
        terminal
            .timeout_diagnostics()
            .map(|diagnostics| diagnostics.kind),
        Some(TimeoutKind::StreamIdleTimeout)
    );
    assert!(
        started.elapsed() < Duration::from_millis(550),
        "the request must not wait for the unresponsive worker: {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpinned_abandoned_worker_keeps_provider_identity_unknown() {
    let backend = FnBackend::new(|_, _, _| {
        std::thread::sleep(Duration::from_millis(600));
        Err(cancelled())
    });
    let service = RouterService::open_in_memory(Arc::new(backend), None)
        .unwrap()
        .with_timeout_profile(TimeoutProfile {
            first_visible_output_timeout_ms: 50,
            transport_cleanup_grace_ms: 20,
            ..TimeoutProfile::default()
        });
    let mut request = create_request("mreq_unknown", "idem-unknown", Some(8_000));
    request.provider_id = None;
    service.submit(&request.with_computed_hash()).unwrap();
    let terminal = wait_for(&service, "mreq_unknown", |s| s.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Failed);
    assert_eq!(terminal.attempts.len(), 1);
    assert_eq!(terminal.attempts[0].provider_id, "unknown");
    assert_eq!(terminal.attempts[0].instance_id, "unknown");
}

// ---------------------------------------------------------------------------
// Queue-timeout bound: the deadline is enforced while waiting for a turn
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
async fn queued_request_expires_with_a_queue_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let (gate, release) = gate();
    let dispatched = Arc::new(AtomicBool::new(false));
    let backend = FnBackend::new({
        let gate = Arc::clone(&gate);
        let dispatched = Arc::clone(&dispatched);
        move |request, consumer, _cancel| {
            dispatched.store(true, Ordering::SeqCst);
            emit_commit(consumer);
            gate.wait();
            Ok(success_outcome(request, "held"))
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

    // The first request takes the only transport turn and blocks.
    service
        .submit(&create_request("mreq_hold", "idem-hold", Some(15_000)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dispatched.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "first request never dispatched");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // The second request can only queue; its short deadline passes first.
    service
        .submit(&create_request("mreq_queue", "idem-queue", Some(400)))
        .unwrap();
    let terminal = wait_for(&service, "mreq_queue", |status| status.state.is_terminal()).await;
    assert_eq!(terminal.state, RequestState::Expired);
    assert_eq!(
        terminal.attempts_count, 0,
        "no attempt was opened while queued"
    );
    assert_eq!(
        terminal
            .timeout_diagnostics()
            .map(|diagnostics| diagnostics.kind),
        Some(TimeoutKind::QueueTimeout)
    );

    release.send(()).unwrap();
    let held = wait_for(&service, "mreq_hold", |status| status.state.is_terminal()).await;
    assert_eq!(held.state, RequestState::Succeeded);
}

// ---------------------------------------------------------------------------
// The six-kind taxonomy is stable
// ---------------------------------------------------------------------------

#[test]
fn the_timeout_taxonomy_has_exactly_six_kinds() {
    assert_eq!(TimeoutKind::ALL.len(), 6);
    let mut spellings: Vec<&str> = TimeoutKind::ALL.iter().map(|kind| kind.as_str()).collect();
    spellings.sort_unstable();
    spellings.dedup();
    assert_eq!(spellings.len(), 6);
    assert!(TimeoutKind::QueueTimeout.is_deadline_exhaustion());
    assert!(TimeoutKind::QuotaWaitTimeout.is_deadline_exhaustion());
    assert!(TimeoutKind::LogicalDeadlineExceeded.is_deadline_exhaustion());
    assert!(!TimeoutKind::FirstVisibleOutputTimeout.is_deadline_exhaustion());
    assert!(!TimeoutKind::StreamIdleTimeout.is_deadline_exhaustion());
    assert!(!TimeoutKind::AttemptDurationTimeout.is_deadline_exhaustion());
}
