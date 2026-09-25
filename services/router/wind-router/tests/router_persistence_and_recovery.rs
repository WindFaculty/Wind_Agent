//! Phase 2 — SQLite persistence and restart recovery (ADR-017 §4).
//!
//! The mandatory recovery contracts are exercised against a real file-backed
//! store, with deterministic in-process backends:
//!
//! 1. restart while `Queued`    — the request survives and completes
//! 2. restart while `Succeeded` — the stored result is returned, no new attempt
//! 3. restart while `Running`   — post-commitment crash fails interrupted and
//!    marks the attempt `UnknownOutcome` (no replay, no stitching)
//! 4. restart while `WaitingRetry` — cooldown preserved; Expired past deadline
//! 5. cancel across restart     — `Cancelled` is durable, never `Succeeded`
//! 6. replay cursor across restart — events committed in SQLite are replayed
//! 7. security                  — the attempt log holds no secret/reasoning
//!
//! Plus generation fencing: a stale attempt can never write to a newer one.

#![allow(clippy::result_large_err)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
    CreateRequest, PersistedAttempt, RequestBudget, RequestRegistry, RequestState,
    RequestStatusResponse, RouterBackend, RouterClient, RouterService, SseControl, SubmitOutcome,
    ATTEMPT_UNKNOWN,
};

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

/// Blocks a backend worker until the test releases it (crash simulation).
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

fn success_outcome(request: &ModelRequest, text: &str, reasoning: &str) -> GatewayOutcome {
    let now = Timestamp::now_utc();
    let response = ModelResponse {
        request_id: request.request_id.clone(),
        text: text.to_string(),
        reasoning: reasoning.to_string(),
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
    };
    GatewayOutcome {
        response,
        instance_id: "scripted-main".to_string(),
        attempts: vec![attempt_record(request, true)],
        committed: true,
    }
}

/// Backend that streams text, commits, and then blocks until released.
fn blocking_backend(text: &'static str, gate: Arc<Gate>, calls: Arc<AtomicU64>) -> Arc<FnBackend> {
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
        gate.wait();
        emit(
            consumer,
            ModelStreamEvent::Completed {
                finish_reason: FinishReason::Stop,
                usage: Usage::default(),
                provider_request_id: None,
            },
        );
        Ok(success_outcome(request, text, ""))
    }))
}

fn text_backend(text: &'static str, calls: Arc<AtomicU64>) -> Arc<FnBackend> {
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
        Ok(success_outcome(request, text, ""))
    }))
}

fn create_request(
    request_id: &str,
    idempotency_key: &str,
    text: &str,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_recovery").unwrap(),
        turn_id: TurnId::new("trn_recovery").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some("scripted".to_string()),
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
        correlation_id: "corr_recovery".to_string(),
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

#[test]
fn task_deadline_is_used_by_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_task_deadline_recovery";
    {
        let registry = RequestRegistry::open(&db).unwrap();
        let mut create = create_request(request_id, "idem-task-deadline", "hello", None);
        create.budget.task_deadline_ms = Some(20);
        registry.submit(&create.with_computed_hash()).unwrap();
    }
    std::thread::sleep(Duration::from_millis(50));

    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();
    assert_eq!(
        fresh.status(request_id).unwrap().unwrap().state,
        RequestState::Expired
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_revision_persistence_error_is_returned() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let service = RouterService::open(
        text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
        None,
        &db,
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_policy_revision BEFORE INSERT ON router_request_policy \
         BEGIN SELECT RAISE(ABORT, 'policy revision unavailable'); END;",
    )
    .unwrap();

    let result = service.submit(&create_request(
        "mreq_policy_error",
        "idem-policy-error",
        "hello",
        None,
    ));
    assert!(matches!(result, Err(wind_router::StoreError::Sqlite(_))));
    assert_eq!(
        service.status("mreq_policy_error").unwrap().unwrap().state,
        RequestState::Failed
    );
}

#[test]
fn corrupted_attempt_projection_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let registry = RequestRegistry::open(&db).unwrap();
    let request_id = "mreq_corrupt_attempts";
    registry
        .submit(&create_request(request_id, "idem-corrupt", "hello", None))
        .unwrap();

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE router_requests SET attempts_json = '{' WHERE request_id = ?1",
        [&request_id],
    )
    .unwrap();

    assert!(matches!(
        registry.status(request_id),
        Err(wind_router::StoreError::Json(_))
    ));
}

#[test]
fn router_service_allows_only_one_writer_for_a_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let first = RouterService::open(
        text_backend("first", Arc::new(AtomicU64::new(0))),
        None,
        &db,
    )
    .unwrap();

    assert!(RouterService::open(
        text_backend("second", Arc::new(AtomicU64::new(0))),
        None,
        &db,
    )
    .is_err());

    drop(first);
    assert!(RouterService::open(
        text_backend("third", Arc::new(AtomicU64::new(0))),
        None,
        &db,
    )
    .is_ok());
}

// ---------------------------------------------------------------------------
// 1. Restart while Queued
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_while_queued_survives_and_completes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_queued";

    // Seed a Queued request and "lose" the process before any runner starts.
    {
        let registry = RequestRegistry::open(&db).unwrap();
        let outcome = registry
            .submit(&create_request(request_id, "idem-queued", "hello", None))
            .unwrap();
        assert!(matches!(outcome, SubmitOutcome::Created(_)));
        assert_eq!(
            registry.status(request_id).unwrap().unwrap().state,
            RequestState::Queued
        );
    }

    let calls = Arc::new(AtomicU64::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("recovered", Arc::clone(&calls)), None, &db).unwrap(),
    );
    service.resume();

    let status = wait_for(&service, request_id, |s| s.state.is_terminal()).await;
    assert_eq!(status.state, RequestState::Succeeded);
    assert_eq!(status.final_response.unwrap().text, "recovered");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 2. Restart while Succeeded
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_while_succeeded_returns_stored_result_without_new_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_succeeded";

    let first_calls = Arc::new(AtomicU64::new(0));
    {
        let service = Arc::new(
            RouterService::open(
                text_backend("done-once", Arc::clone(&first_calls)),
                None,
                &db,
            )
            .unwrap(),
        );
        service.resume();
        service
            .submit(&create_request(request_id, "idem-succeeded", "hello", None))
            .unwrap();
        let status = wait_for(&service, request_id, |s| s.state.is_terminal()).await;
        assert_eq!(status.state, RequestState::Succeeded);
        assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    }

    // Restart: the outcome is read from disk, never recomputed.
    let second_calls = Arc::new(AtomicU64::new(0));
    let service = Arc::new(
        RouterService::open(
            text_backend("must-not-run", Arc::clone(&second_calls)),
            None,
            &db,
        )
        .unwrap(),
    );
    service.resume();
    let status = service.status(request_id).unwrap().unwrap();
    assert_eq!(status.state, RequestState::Succeeded);
    assert_eq!(status.final_response.unwrap().text, "done-once");
    assert!(status.error.is_none());

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        0,
        "a succeeded request must never be re-run"
    );
}

// ---------------------------------------------------------------------------
// 3. Restart while Running (after commitment)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_after_commit_fails_interrupted_and_marks_attempt_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_running";

    let calls = Arc::new(AtomicU64::new(0));
    let (gate, release) = gate();
    let service_a = Arc::new(
        RouterService::open(
            blocking_backend("partial", Arc::clone(&gate), Arc::clone(&calls)),
            None,
            &db,
        )
        .unwrap(),
    );
    service_a.resume();
    service_a
        .submit(&create_request(request_id, "idem-running", "hello", None))
        .unwrap();

    // Wait until the commitment barrier is durably crossed, then "crash".
    let committed = wait_for(&service_a, request_id, |s| s.committed).await;
    assert_eq!(committed.state, RequestState::Running);
    assert!(committed.final_response.is_none());
    drop(service_a);

    let service_b = Arc::new(
        RouterService::open(
            text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
            None,
            &db,
        )
        .unwrap(),
    );
    service_b.resume();

    let recovered = service_b.status(request_id).unwrap().unwrap();
    assert_eq!(recovered.state, RequestState::Failed);
    assert!(
        recovered.final_response.is_none(),
        "an interrupted committed stream is never stitched into a response"
    );
    assert_eq!(
        recovered.error.as_ref().map(|e| e.kind),
        Some(ProviderErrorKind::StreamInterrupted)
    );

    let attempts: Vec<PersistedAttempt> = service_b
        .registry()
        .store()
        .attempts_for(request_id)
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].outcome, ATTEMPT_UNKNOWN);

    // Release the stale worker: its generation is fenced, so it cannot commit.
    release.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = service_b.status(request_id).unwrap().unwrap();
    assert_eq!(after.state, RequestState::Failed);
    assert!(after.final_response.is_none());
}

// ---------------------------------------------------------------------------
// 4. Restart while WaitingRetry
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_while_waiting_retry_resumes_after_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_waiting";

    {
        let registry = RequestRegistry::open(&db).unwrap();
        registry
            .submit(&create_request(request_id, "idem-waiting", "hello", None))
            .unwrap();
        let input = registry.begin_run(request_id).unwrap().unwrap();
        let eligible = Timestamp::now_utc().plus_seconds(1).unwrap();
        let error = ProviderError::new(ProviderErrorKind::RateLimit, "cooldown");
        assert!(registry
            .schedule_retry(request_id, input.generation, eligible, &error)
            .unwrap());
        assert_eq!(
            registry.status(request_id).unwrap().unwrap().state,
            RequestState::WaitingRetry
        );
    }

    let calls = Arc::new(AtomicU64::new(0));
    let service = Arc::new(
        RouterService::open(
            text_backend("after-cooldown", Arc::clone(&calls)),
            None,
            &db,
        )
        .unwrap(),
    );
    service.resume();

    let status = wait_for(&service, request_id, |s| s.state.is_terminal()).await;
    assert_eq!(status.state, RequestState::Succeeded);
    assert_eq!(status.final_response.unwrap().text, "after-cooldown");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_retry_past_deadline_expires_on_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_waiting_expired";

    {
        let registry = RequestRegistry::open(&db).unwrap();
        registry
            .submit(&create_request(
                request_id,
                "idem-waiting-expired",
                "hello",
                Some(1),
            ))
            .unwrap();
        let input = registry.begin_run(request_id).unwrap().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let eligible = Timestamp::now_utc().plus_seconds(60).unwrap();
        let error = ProviderError::new(ProviderErrorKind::RateLimit, "cooldown");
        registry
            .schedule_retry(request_id, input.generation, eligible, &error)
            .unwrap();
    }

    let service = Arc::new(
        RouterService::open(
            text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
            None,
            &db,
        )
        .unwrap(),
    );
    service.resume();
    let status = service.status(request_id).unwrap().unwrap();
    assert_eq!(status.state, RequestState::Expired);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        service.status(request_id).unwrap().unwrap().state,
        RequestState::Expired
    );
}

// ---------------------------------------------------------------------------
// 5. Cancel across restart
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_while_running_is_durable_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_cancel_running";

    let (gate, release) = gate();
    let service_a = Arc::new(
        RouterService::open(
            blocking_backend("partial", Arc::clone(&gate), Arc::new(AtomicU64::new(0))),
            None,
            &db,
        )
        .unwrap(),
    );
    service_a.resume();
    service_a
        .submit(&create_request(
            request_id,
            "idem-cancel-running",
            "hello",
            None,
        ))
        .unwrap();
    wait_for(&service_a, request_id, |s| s.state == RequestState::Running).await;

    let cancelled = service_a.cancel(request_id).unwrap().unwrap();
    assert_eq!(cancelled.state, RequestState::Cancelled);
    drop(service_a);

    let service_b = Arc::new(
        RouterService::open(
            text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
            None,
            &db,
        )
        .unwrap(),
    );
    service_b.resume();
    assert_eq!(
        service_b.status(request_id).unwrap().unwrap().state,
        RequestState::Cancelled
    );

    release.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        service_b.status(request_id).unwrap().unwrap().state,
        RequestState::Cancelled,
        "a cancelled request must never become Succeeded"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_while_queued_survives_restart_without_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_cancel_queued";

    {
        let registry = RequestRegistry::open(&db).unwrap();
        registry
            .submit(&create_request(
                request_id,
                "idem-cancel-queued",
                "hello",
                None,
            ))
            .unwrap();
        let cancelled = registry.request_cancel(request_id).unwrap().unwrap();
        assert_eq!(cancelled.state, RequestState::Cancelled);
    }

    let calls = Arc::new(AtomicU64::new(0));
    let service = Arc::new(
        RouterService::open(text_backend("must-not-run", Arc::clone(&calls)), None, &db).unwrap(),
    );
    service.resume();
    let status = service.status(request_id).unwrap().unwrap();
    assert_eq!(status.state, RequestState::Cancelled);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        service.status(request_id).unwrap().unwrap().state,
        RequestState::Cancelled
    );
}

// ---------------------------------------------------------------------------
// 6. Replay event cursor across restart
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_cursor_replays_committed_history_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_events";

    let history = {
        let service = Arc::new(
            RouterService::open(
                text_backend("replayable", Arc::new(AtomicU64::new(0))),
                None,
                &db,
            )
            .unwrap(),
        );
        service.resume();
        service
            .submit(&create_request(request_id, "idem-events", "hello", None))
            .unwrap();
        wait_for(&service, request_id, |s| s.state.is_terminal()).await;
        let (events, terminal) = service
            .registry()
            .events_after(request_id, 0)
            .unwrap()
            .unwrap();
        assert!(terminal);
        assert!(events.len() >= 4, "started/text/committed/completed");
        events
    };

    let service = Arc::new(
        RouterService::open(
            text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
            None,
            &db,
        )
        .unwrap(),
    );
    service.resume();

    let (replayed, terminal) = service
        .registry()
        .events_after(request_id, 0)
        .unwrap()
        .unwrap();
    assert!(terminal);
    assert_eq!(
        replayed, history,
        "the committed log is byte-for-byte stable"
    );

    // A reconnect from the last-seen sequence reads only the tail.
    let (tail, _) = service
        .registry()
        .events_after(request_id, 2)
        .unwrap()
        .unwrap();
    assert_eq!(tail.len(), history.len() - 2);
    assert_eq!(tail[0].0, 3);
}

// ---------------------------------------------------------------------------
// 7. Security — no secret / reasoning in the attempt log
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attempt_log_stores_no_secret_or_reasoning() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_security";

    let backend = Arc::new(FnBackend::new(|request, consumer, _cancel| {
        emit_started(consumer, request);
        emit(
            consumer,
            ModelStreamEvent::ReasoningDelta {
                text: "SECRET_REASONING_MARKER".to_string(),
            },
        );
        emit(
            consumer,
            ModelStreamEvent::TextDelta {
                text: "ok".to_string(),
            },
        );
        emit_commit(consumer);
        Ok(success_outcome(request, "ok", "SECRET_REASONING_MARKER"))
    }));

    let service = Arc::new(RouterService::open(backend, None, &db).unwrap());
    service.resume();
    service
        .submit(&create_request(request_id, "idem-security", "hello", None))
        .unwrap();
    wait_for(&service, request_id, |s| s.state.is_terminal()).await;

    let conn = rusqlite::Connection::open(&db).unwrap();
    let attempt_text: String = conn
        .query_row(
            "SELECT COALESCE(credential_ref,'') || '|' || COALESCE(error_kind,'') || '|' || \
             COALESCE(usage_json,'') || '|' || provider_id || '|' || model_id \
             FROM router_attempts WHERE request_id = ?1",
            [request_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT credential_ref FROM router_attempts WHERE request_id = ?1",
            [request_id],
            |row| row.get::<_, String>(0),
        )
        .unwrap(),
        "router-managed",
        "only a credential reference is stored, never a secret"
    );
    for needle in [
        "SECRET_REASONING_MARKER",
        "Bearer",
        "Authorization",
        "api_key",
        "sk-",
    ] {
        assert!(
            !attempt_text.contains(needle),
            "attempt log leaked {needle:?}: {attempt_text}"
        );
    }
}

// ---------------------------------------------------------------------------
// Generation fencing
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_generation_cannot_write_events_or_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_fencing";

    let stale = RequestRegistry::open(&db).unwrap();
    stale.recover().unwrap();
    assert_eq!(stale.generation(), 1);
    stale
        .submit(&create_request(request_id, "idem-fencing", "hello", None))
        .unwrap();
    let input = stale.begin_run(request_id).unwrap().unwrap();
    assert_eq!(input.generation, 1);

    // A second owner recovers the database, bumping the generation to 2 and
    // re-queueing the request.
    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();
    assert_eq!(fresh.generation(), 2);

    let event = ModelStreamEvent::TextDelta {
        text: "stale".to_string(),
    };
    assert!(
        stale
            .push_event(request_id, 1, event.clone())
            .unwrap()
            .is_none(),
        "a stale generation must not append events"
    );
    assert!(
        stale
            .push_event(request_id, 99, event.clone())
            .unwrap()
            .is_none(),
        "an unknown generation must not append events"
    );

    let outcome = success_outcome(&model_request(request_id), "stale", "");
    stale
        .finish_success(
            request_id,
            1,
            outcome.response,
            Vec::new(),
            true,
            Some(CommitmentReason::UserVisibleContent),
            "scripted-main".to_string(),
        )
        .unwrap();

    let after = fresh.status(request_id).unwrap().unwrap();
    assert_ne!(after.state, RequestState::Succeeded);
    assert!(after.final_response.is_none());

    let (events, _) = fresh.events_after(request_id, 0).unwrap().unwrap();
    assert!(
        events.is_empty(),
        "no stale event may reach the replayed log"
    );
}

fn model_request(request_id: &str) -> ModelRequest {
    create_request(request_id, "idem-fencing", "hello", None).to_model_request()
}

/// One HTTP router bound to a file store, stoppable so a new one can "restart".
struct HttpRouter {
    base_url: String,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl HttpRouter {
    fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn start_http_router(db: PathBuf, backend: Arc<dyn RouterBackend>) -> HttpRouter {
    let token = "recovery-token".to_string();
    let service = Arc::new(RouterService::open(backend, Some(token.clone()), &db).unwrap());
    let (addr_tx, addr_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build server runtime");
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
        .expect("http router bound");
    HttpRouter {
        base_url: format!("http://{addr}"),
        token,
        stop: Some(stop_tx),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_client_replays_events_after_router_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let request_id = "mreq_http_events";

    let history = {
        let router = start_http_router(
            db.clone(),
            text_backend("http-replayable", Arc::new(AtomicU64::new(0))),
        );
        let client =
            RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();
        let admitted = client
            .submit(&create_request(
                request_id,
                "idem-http-events",
                "hello",
                None,
            ))
            .await
            .unwrap();
        assert_eq!(admitted.request_id, request_id);

        let mut collected: Vec<(u64, ModelStreamEvent)> = Vec::new();
        {
            let mut sink = |seq: u64, event: &ModelStreamEvent| {
                collected.push((seq, event.clone()));
                SseControl::Continue
            };
            client
                .stream_until_terminal(request_id, 0, &mut sink)
                .await
                .unwrap();
        }
        router.stop();
        collected
    };

    // Restart the service on the same database and reconnect with `after_seq`.
    let restarted = start_http_router(
        db.clone(),
        text_backend("must-not-run", Arc::new(AtomicU64::new(0))),
    );
    let client =
        RouterClient::new(restarted.base_url.clone(), Some(restarted.token.clone())).unwrap();

    let status = client.status(request_id).await.unwrap();
    assert_eq!(status.state, RequestState::Succeeded);

    let mut replayed: Vec<(u64, ModelStreamEvent)> = Vec::new();
    {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            replayed.push((seq, event.clone()));
            SseControl::Continue
        };
        client.stream_once(request_id, 0, &mut sink).await.unwrap();
    }
    assert_eq!(
        replayed, history,
        "the restarted router replays the stored log"
    );

    let mut tail: Vec<(u64, ModelStreamEvent)> = Vec::new();
    {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            tail.push((seq, event.clone()));
            SseControl::Continue
        };
        client.stream_once(request_id, 2, &mut sink).await.unwrap();
    }
    assert_eq!(
        tail,
        history[2..],
        "after_seq resumes exactly from the cursor"
    );
    restarted.stop();
}
