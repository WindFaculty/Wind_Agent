//! WP02 — real providers, multi-model routing and cost management.
//!
//! The five gate conditions from `docs/adr/ADR-016-model-cost-access-policy.md` §5, plus the provider
//! multi-model (FND-08) and auth taxonomy behaviours they depend on:
//!
//! 1. `test_multi_model_same_provider_allowed` — four xKiro models in one
//!    config share one provider identity, credential and quota group;
//! 2. `test_duplicate_instance_id_rejected` — a duplicate instance id (or
//!    credential id) is still refused precisely;
//! 3. `test_budget_cap_reservation_enforced` — reservations never cross the $20
//!    cap and the in-flight ceiling refuses dispatch before opening an attempt;
//! 4. `test_error_taxonomy_invalid_payload_fails_immediately` — a 400/invalid
//!    payload is terminal after exactly one physical attempt;
//! 5. `test_rate_limit_backoff_and_cooldown` — a 429 triggers the pool cooldown
//!    and the request retries on the same key once the cooldown elapses;
//! 6. `test_auth_error_does_not_loop_the_same_key` — 401/403 quarantines the
//!    key instead of cycling it.
//!
//! Everything runs offline: the multi-model config builds real adapters but
//! never dispatches, and the behavioural tests inject deterministic backends.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::application::{AttemptRecord, GatewayConsumer, GatewayError, GatewayOutcome};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog, TARGET_MODEL_IDS};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, GenerationOptions, ModelCapability, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderMetadata, RequestTimeouts,
    Timestamp, Usage,
};
use wind_router::production::{
    build_pool, build_service, summarize, validate_config, ProductionError, RouterConfig,
};
use wind_router::{
    classify_failure, AcquireOutcome, BudgetError, BudgetLedger, BudgetPolicy,
    CatalogCostEstimator, CreateRequest, CredentialConfig, CredentialPool, DispatchPolicy,
    FailureClass, QuotaPolicy, RequestBudget, RequestState, RouterBackend, RouterService,
};

/// Four xKiro model instances sharing one provider identity, one credential and
/// one quota group (FND-08).
const XKIRO_MULTI_MODEL_CONFIG: &str = r#"
{
  "providers": [
    { "id": "xkiro-deepseek",   "provider": "xkiro", "protocol": "openrouter",
      "model": "xkiro/deepseek-v4.1-flash",        "credential_ref": "env://XKIRO_KEY" },
    { "id": "xkiro-glm",        "provider": "xkiro", "protocol": "openrouter",
      "model": "xkiro/glm-5.3-flash",              "credential_ref": "env://XKIRO_KEY" },
    { "id": "xkiro-qwen-omni",  "provider": "xkiro", "protocol": "openrouter",
      "model": "xkiro/qwen3.8-omni-flash:free",    "credential_ref": "env://XKIRO_KEY" },
    { "id": "xkiro-qwen-max",   "provider": "xkiro", "protocol": "openrouter",
      "model": "xkiro/qwen3.8-max:free",           "credential_ref": "env://XKIRO_KEY" }
  ],
  "credentials": [
    { "credential_id": "cred_xkiro_shared", "secret_ref": "env://XKIRO_KEY",
      "provider_id": "xkiro", "quota_group": "xkiro:shared", "concurrency_limit": 4 }
  ],
  "quota": { "default_rate_limit_cooldown_ms": 40 },
  "access": { "mode": "free_only", "unknown_model_policy": "deny" }
}
"#;

fn xkiro_config() -> RouterConfig {
    serde_json::from_str(XKIRO_MULTI_MODEL_CONFIG).expect("xKiro config parses")
}

fn env() -> BTreeMap<String, String> {
    BTreeMap::from([("XKIRO_KEY".to_string(), "test-key".to_string())])
}

// ---------------------------------------------------------------------------
// 1. Many models on one provider are allowed (FND-08)
// ---------------------------------------------------------------------------

#[test]
fn test_multi_model_same_provider_allowed() {
    let config = xkiro_config();
    validate_config(&config).expect("multiple models on one provider is valid");

    let summary = summarize(&config);
    assert_eq!(summary.providers, 4, "four provider instances");
    assert_eq!(
        summary.provider_identities, 1,
        "the four instances share the xKiro provider identity"
    );
    assert_eq!(summary.budget_cap_usd, 20.0);
    assert_eq!(summary.budget_max_inflight, 2);

    // The whole production service builds offline: real adapters, no dispatch.
    let dir = tempfile::tempdir().unwrap();
    let service = build_service(&config, &env(), &dir.path().join("router.db"), None)
        .expect("the multi-model xKiro service builds offline");
    assert!(service.budget().is_some(), "production attaches the ledger");

    // One shared credential serves every xKiro model.
    let pool = build_pool(&config).expect("pool builds");
    let now = Timestamp::now_utc();
    for model in [
        "xkiro/deepseek-v4.1-flash",
        "xkiro/glm-5.3-flash",
        "xkiro/qwen3.8-omni-flash:free",
        "xkiro/qwen3.8-max:free",
    ] {
        match pool.acquire(model, Some("xkiro"), now) {
            AcquireOutcome::Acquired(lease) => {
                assert_eq!(lease.credential_id(), "cred_xkiro_shared", "{model}");
                assert_eq!(lease.quota_group(), "xkiro:shared", "{model}");
                lease.release();
            }
            other => panic!("expected the shared credential for {model}, got {other:?}"),
        }
    }

    // The catalog carries every target model, all with fail-closed capabilities.
    let catalog = StaticModelCatalog::builtin();
    let checklist = catalog.target_model_checklist();
    assert_eq!(checklist.len(), TARGET_MODEL_IDS.len());
    for (model_id, present, capabilities) in checklist {
        assert!(present, "target model {model_id} is missing");
        let capabilities = capabilities.unwrap();
        assert_eq!(
            capabilities.support(ModelCapability::Text),
            wind_model::domain::CapabilitySupport::Supported
        );
        for capability in [
            ModelCapability::Tools,
            ModelCapability::Vision,
            ModelCapability::Streaming,
        ] {
            assert_eq!(
                capabilities.support(capability),
                wind_model::domain::CapabilitySupport::Unknown,
                "{model_id}: {capability} must stay UNKNOWN until probed"
            );
        }
    }
    assert_eq!(
        catalog.provider("google").unwrap().protocol,
        ProviderProtocol::Google,
        "the Google profile is not silently OpenRouter"
    );
}

// ---------------------------------------------------------------------------
// 2. Duplicate instance id is still rejected
// ---------------------------------------------------------------------------

#[test]
fn test_duplicate_instance_id_rejected() {
    let mut config = xkiro_config();
    config.providers[1].id = config.providers[0].id.clone();
    let error = validate_config(&config).expect_err("duplicate instance id must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message)
            if message.contains("duplicate provider instance id")),
        "{error}"
    );

    // A duplicated credential id is refused independently.
    let mut config = xkiro_config();
    let duplicate = config.credentials[0].clone();
    config.credentials.push(duplicate);
    let error = validate_config(&config).expect_err("duplicate credential id must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("duplicate credential_id")),
        "{error}"
    );

    // Same provider identity with distinct instance ids is NOT an error.
    let mut config = xkiro_config();
    config.providers[1].id = "xkiro-glm-second".to_string();
    validate_config(&config).expect("distinct instance ids are valid");
}

// ---------------------------------------------------------------------------
// 3. Budget cap + in-flight reservation enforcement
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_budget_cap_reservation_enforced() {
    // Default policy is the WP02 ceiling.
    assert_eq!(BudgetPolicy::default().cap_usd, 20.0);
    assert_eq!(BudgetPolicy::default().max_inflight, 2);

    let ledger = BudgetLedger::new(BudgetPolicy {
        cap_usd: 20.0,
        max_inflight: 8,
    });
    let first = ledger.reserve("req-1", 8.0, 0.0).expect("8/20 fits");
    let second = ledger.reserve("req-2", 8.0, 0.0).expect("16/20 fits");
    let error = ledger
        .reserve("req-3", 5.0, 0.0)
        .expect_err("21/20 must be refused");
    assert!(
        matches!(error, BudgetError::CapExceeded { cap_usd: 20.0, .. }),
        "{error}"
    );
    let snapshot = ledger.snapshot();
    assert!(snapshot.within_cap());
    assert!(snapshot.committed_upper_bound_usd() <= 20.0);
    assert_eq!(snapshot.inflight, 2);

    first.settle(1.5);
    second.settle(8.0);
    assert!(ledger.available_usd() >= 10.5);

    // ---- service level: the in-flight ceiling refuses dispatch ----
    let cap_ledger = Arc::new(BudgetLedger::new(BudgetPolicy {
        cap_usd: 20.0,
        max_inflight: 2,
    }));
    let estimator = Arc::new(CatalogCostEstimator::new(Arc::new(
        StaticModelCatalog::builtin(),
    )));
    let calls = Arc::new(AtomicU32::new(0));
    let service = Arc::new(
        RouterService::open_in_memory(text_backend("ok", Arc::clone(&calls)), None)
            .unwrap()
            .with_budget(Arc::clone(&cap_ledger), estimator),
    );

    // Two logical requests already hold the whole in-flight budget.
    let _hold_a = cap_ledger.reserve("held-a", 0.0, 0.0).unwrap();
    let _hold_b = cap_ledger.reserve("held-b", 0.0, 0.0).unwrap();
    service
        .submit(&create_request(
            "mreq_budget_blocked",
            "idem-budget-blocked",
            "hi",
        ))
        .unwrap();
    let blocked = wait_terminal(&service, "mreq_budget_blocked").await;
    assert_eq!(blocked.state, RequestState::Failed);
    let error = blocked.error.expect("failure recorded");
    assert_eq!(error.kind, ProviderErrorKind::RateLimit);
    assert!(
        error.message_safe.contains("budget ledger"),
        "the refusal must be explicit: {}",
        error.message_safe
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no physical attempt is opened while the ledger refuses the dispatch"
    );

    // Freeing the in-flight budget lets the next request dispatch.
    drop(_hold_a);
    drop(_hold_b);
    service
        .submit(&create_request("mreq_budget_ok", "idem-budget-ok", "hi"))
        .unwrap();
    let allowed = wait_terminal(&service, "mreq_budget_ok").await;
    assert_eq!(allowed.state, RequestState::Succeeded);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 4. Invalid payload fails immediately (no retry loop)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_error_taxonomy_invalid_payload_fails_immediately() {
    let invalid = ProviderError::new(ProviderErrorKind::InvalidRequest, "malformed payload");
    assert_eq!(
        classify_failure(&invalid, false),
        FailureClass::InvalidRequest
    );
    assert!(
        !classify_failure(&invalid, false).retryable(),
        "a 400 payload is never retried"
    );

    let calls = Arc::new(AtomicU32::new(0));
    let backend = Arc::new(FnBackend::new({
        let calls = Arc::clone(&calls);
        move |_request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(GatewayError::new(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                "malformed payload",
            )))
        }
    }));
    let service = Arc::new(RouterService::open_in_memory(backend, None).unwrap());
    service
        .submit(&create_request("mreq_invalid", "idem-invalid", "bad"))
        .unwrap();
    let status = wait_terminal(&service, "mreq_invalid").await;
    assert_eq!(status.state, RequestState::Failed);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "an invalid payload is terminal after exactly one attempt"
    );
    assert_eq!(
        status.error.map(|error| error.kind),
        Some(ProviderErrorKind::InvalidRequest)
    );
}

// ---------------------------------------------------------------------------
// 5. Rate limit backoff + cooldown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rate_limit_backoff_and_cooldown() {
    let rate_limit = ProviderError::new(ProviderErrorKind::RateLimit, "429 too many requests");
    assert_eq!(
        classify_failure(&rate_limit, false),
        FailureClass::RateLimit
    );
    assert!(classify_failure(&rate_limit, false).retryable());

    let pool = CredentialPool::with_policy(
        vec![CredentialConfig::new(
            "cred_xkiro_shared",
            "env://XKIRO_KEY",
            "xkiro",
            "xkiro:shared",
        )],
        QuotaPolicy {
            default_rate_limit_cooldown_ms: 40,
            ..QuotaPolicy::default()
        },
    );

    let calls = Arc::new(AtomicU32::new(0));
    let backend = Arc::new(FnBackend::new({
        let calls = Arc::clone(&calls);
        move |request, consumer, _cancel| {
            let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 1 {
                return Err(GatewayError::new(
                    ProviderError::new(ProviderErrorKind::RateLimit, "429 too many requests")
                        .with_retry_after_ms(40),
                ));
            }
            emit_started(consumer, request);
            emit(
                consumer,
                ModelStreamEvent::TextDelta {
                    text: "recovered".to_string(),
                },
            );
            emit_commit(consumer);
            Ok(success_outcome(request, "recovered"))
        }
    }));

    let service = Arc::new(
        RouterService::open_in_memory(backend, None)
            .unwrap()
            .with_pool(pool.clone())
            .with_dispatch_policy(DispatchPolicy {
                max_total_attempts: 3,
                max_attempts_per_key: 3,
                alternate_stream_on_transient: false,
                retry: wind_model::application::RetryPolicy {
                    max_attempts: 3,
                    base_backoff_ms: 5,
                    max_backoff_ms: 20,
                },
                max_transport_slots: 2,
                max_pending_requests: 16,
            }),
    );

    service
        .submit(&create_request("mreq_rate_limit", "idem-rate-limit", "hi"))
        .unwrap();
    let status = wait_terminal(&service, "mreq_rate_limit").await;
    assert_eq!(status.state, RequestState::Succeeded);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the 429 retries once after the cooldown elapses"
    );
    assert_eq!(status.final_response.unwrap().text, "recovered");

    // The cooldown was recorded on the key and the key recovered afterwards.
    let snapshot = pool.snapshot("cred_xkiro_shared").unwrap();
    assert!(
        snapshot.cooldown_until_utc.is_none(),
        "a success clears the cooldown: {snapshot:?}"
    );
    let audit = pool.audit_events();
    assert!(audit
        .iter()
        .any(|event| event.action.as_str() == "rate_limited"));
    assert!(audit
        .iter()
        .any(|event| event.action.as_str() == "recovered"));
}

// ---------------------------------------------------------------------------
// 6. Auth error quarantines the key instead of looping it
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_auth_error_does_not_loop_the_same_key() {
    let pool = CredentialPool::new(vec![CredentialConfig::new(
        "cred_xkiro_shared",
        "env://XKIRO_KEY",
        "xkiro",
        "xkiro:shared",
    )]);
    let calls = Arc::new(AtomicU32::new(0));
    let backend = Arc::new(FnBackend::new({
        let calls = Arc::clone(&calls);
        move |_request, _consumer, _cancel| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(GatewayError::new(ProviderError::new(
                ProviderErrorKind::Authentication,
                "401 unauthorized",
            )))
        }
    }));

    let service = Arc::new(
        RouterService::open_in_memory(backend, None)
            .unwrap()
            .with_pool(pool.clone()),
    );
    service
        .submit(&create_request("mreq_auth", "idem-auth", "hi"))
        .unwrap();
    let status = wait_terminal(&service, "mreq_auth").await;
    assert_eq!(status.state, RequestState::Failed);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a quarantined key is never retried in a loop"
    );
    assert!(
        pool.snapshot("cred_xkiro_shared")
            .unwrap()
            .quarantined_auth_failure,
        "the failing key is isolated"
    );
}

// ---------------------------------------------------------------------------
// Helpers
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
            provider: "xkiro".to_string(),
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
        instance_id: "xkiro-deepseek".to_string(),
        model_id: request.model.clone(),
        provider_id: "xkiro".to_string(),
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
                provider: "xkiro".to_string(),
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
        instance_id: "xkiro-deepseek".to_string(),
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
        Ok(success_outcome(request, text))
    }))
}

fn create_request(request_id: &str, idempotency_key: &str, text: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_wp02").unwrap(),
        turn_id: TurnId::new("trn_wp02").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "xkiro/deepseek-v4.1-flash".to_string(),
        provider_id: Some("xkiro".to_string()),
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
            time_budget_ms: Some(5_000),
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: "corr_wp02".to_string(),
    }
    .with_computed_hash()
}

async fn wait_terminal(
    service: &RouterService,
    request_id: &str,
) -> wind_router::RequestStatusResponse {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if status.state.is_terminal() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "request {request_id} never terminalized (state={:?})",
            status.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
