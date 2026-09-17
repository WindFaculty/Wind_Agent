//! Retention/prune tests (ADR-017 Phase 2 §4, Phase 7 hardening).
//!
//! Retention only ever deletes **terminal** requests, together with their
//! attempt and event rows. Active requests survive every prune.

#![allow(clippy::result_large_err)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_adapters::providers::ScriptedAdapter;
use wind_kernel::{IdSource, SessionId, TurnId};
use wind_model::application::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial, CredentialReference,
    GenerationOptions, ProviderInstanceId, RequestTimeouts,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{ModelAccessPolicy, ReliabilityPolicy};
use wind_router::{
    CreateRequest, RequestBudget, RequestState, RetentionPolicy, RouterIdSource, RouterService,
};

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

fn gateway() -> Arc<ModelGatewayService> {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let instance = ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new("scripted-main"),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: "scripted/main".to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    };
    Arc::new(ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![instance],
            default_instance_id: Some("scripted-main".to_string()),
            limits: GatewayLimits::default(),
            retry: RetryPolicy::default(),
            fallback_enabled: false,
            buffer_events: 64,
            reliability: ReliabilityPolicy::default(),
            access: ModelAccessPolicy::default(),
        },
        vec![adapter],
        Arc::new(NoCredentials),
        Arc::new(RouterIdSource::new()) as Arc<dyn IdSource>,
    ))
}

fn create_request(request_id: &str, key: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_retention").unwrap(),
        turn_id: TurnId::new("trn_retention").unwrap(),
        idempotency_key: key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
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
        correlation_id: "corr_retention".to_string(),
    }
    .with_computed_hash()
}

async fn wait_for_terminal(service: &RouterService, request_id: &str) -> RequestState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if status.state.is_terminal() {
            return status.state;
        }
        assert!(Instant::now() < deadline, "request never terminalized");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn age_policy_prunes_terminal_requests_and_keeps_active_ones() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let first = Arc::new(
        RouterService::open(gateway(), None, &db)
            .unwrap()
            .with_retention(RetentionPolicy::default()),
    );
    first.resume();
    first
        .submit(&create_request("mreq_done", "idem-done"))
        .unwrap();
    assert_eq!(
        wait_for_terminal(&first, "mreq_done").await,
        RequestState::Succeeded
    );
    drop(first);

    // Reopen without resuming: the second request stays `Queued` (active).
    let second = Arc::new(
        RouterService::open(gateway(), None, &db)
            .unwrap()
            .with_retention(RetentionPolicy {
                terminal_retention_ms: Some(0),
                max_terminal_requests: None,
                prune_interval_ms: 3_600_000,
            }),
    );
    second
        .submit(&create_request("mreq_active", "idem-active"))
        .unwrap();

    let deleted = second.prune().expect("prune");
    assert_eq!(deleted, 1, "only the terminal request is pruned");
    assert!(second.status("mreq_done").unwrap().is_none());
    assert!(second.status("mreq_active").unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn count_policy_keeps_only_the_newest_terminal_requests() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let service = Arc::new(
        RouterService::open(gateway(), None, &db)
            .unwrap()
            .with_retention(RetentionPolicy {
                terminal_retention_ms: None,
                max_terminal_requests: Some(1),
                prune_interval_ms: 3_600_000,
            }),
    );
    service.resume();
    for index in 0..3 {
        let request_id = format!("mreq_keep_{index}");
        let key = format!("idem-keep-{index}");
        service.submit(&create_request(&request_id, &key)).unwrap();
        assert_eq!(
            wait_for_terminal(&service, &request_id).await,
            RequestState::Succeeded
        );
        // Keep creation order strict so "newest" is unambiguous.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let deleted = service.prune().expect("prune");
    assert_eq!(deleted, 2, "two oldest terminal requests are pruned");
    assert!(service.status("mreq_keep_0").unwrap().is_none());
    assert!(service.status("mreq_keep_1").unwrap().is_none());
    assert!(service.status("mreq_keep_2").unwrap().is_some());
}

#[test]
fn a_service_without_a_policy_prunes_nothing() {
    let service = RouterService::with_gateway(gateway(), None);
    assert_eq!(service.prune().expect("prune no-op"), 0);
    assert!(service.retention().is_none());
}
