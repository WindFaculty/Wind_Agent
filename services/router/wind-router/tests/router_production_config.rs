//! Production configuration tests (ADR-017 Phase 7).
//!
//! The declarative `WIND_ROUTER_CONFIG` path builds a real service over the
//! `wind-model` gateway: provider instances, credential pool and access policy
//! come from the file, secrets stay `env://` references. These tests stay
//! offline by using the scripted protocol.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use wind_adapters::providers::SqliteProviderHealthStore;
use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, RequestTimeouts, Timestamp,
};
use wind_model::routing::ProviderHealthStore;
use wind_router::production::{
    build_pool, build_service, summarize, validate_config, ProductionError, RouterConfig,
};
use wind_router::{
    CreateRequest, RequestBudget, RequestState, RequestStatusResponse, RouterService,
};

const CONFIG_JSON: &str = r#"
{
  "service": {
    "retention": { "terminal_retention_ms": 60000, "max_terminal_requests": 100 },
    "timeouts": { "attempt_timeout_ms": 5000 },
    "dispatch": { "max_transport_slots": 2 }
  },
  "providers": [
    {
      "id": "scripted-main",
      "provider": "scripted",
      "protocol": "scripted",
      "scenario": "text-basic",
      "credential_ref": "env://SCRIPTED_KEY",
      "model": "scripted/main"
    }
  ],
  "credentials": [
    {
      "credential_id": "cred_scripted_primary",
      "secret_ref": "env://SCRIPTED_KEY",
      "provider_id": "scripted",
      "quota_group": "scripted:one",
      "concurrency_limit": 1
    },
    {
      "credential_id": "cred_scripted_secondary",
      "secret_ref": "env://SCRIPTED_KEY",
      "provider_id": "scripted",
      "quota_group": "scripted:two",
      "priority": 1,
      "concurrency_limit": 1
    }
  ],
  "quota": { "default_rate_limit_cooldown_ms": 1000 },
  "access": { "mode": "free_only", "unknown_model_policy": "deny" }
}
"#;

fn config() -> RouterConfig {
    serde_json::from_str(CONFIG_JSON).expect("config parses")
}

fn env() -> BTreeMap<String, String> {
    BTreeMap::from([("SCRIPTED_KEY".to_string(), "test-key".to_string())])
}

fn create_request(request_id: &str, key: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_production").unwrap(),
        turn_id: TurnId::new("trn_production").unwrap(),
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
        correlation_id: "corr_production".to_string(),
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
async fn a_config_file_builds_a_working_production_service() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, CONFIG_JSON).unwrap();

    let loaded = RouterConfig::load(&config_path).expect("load config");
    validate_config(&loaded).expect("valid config");
    let summary = summarize(&loaded);
    assert_eq!(summary.providers, 1);
    assert_eq!(summary.credentials, 2);
    assert_eq!(summary.quota_groups, 2);
    assert_eq!(summary.access_mode, "free_only");
    assert!(summary.retention_enabled);

    let service = build_service(
        &loaded,
        &env(),
        &dir.path().join("router.db"),
        Some("local-token".to_string()),
    )
    .expect("build production service");
    service.resume();

    service
        .submit(&create_request("mreq_prod", "idem-prod"))
        .unwrap();
    assert_eq!(
        wait_for_terminal(&service, "mreq_prod").await,
        RequestState::Succeeded
    );

    // The production service carries the configured retention + timeout knobs.
    assert!(service.retention().is_some());
    assert_eq!(service.timeout_profile().attempt_timeout_ms, 5_000);
    assert_eq!(service.dispatch_policy().max_transport_slots, 2);
}

#[test]
fn the_pool_selects_the_declared_credentials_in_priority_order() {
    let pool = build_pool(&config()).expect("pool builds");
    let now = Timestamp::now_utc();
    let first = pool.acquire("scripted/main", Some("scripted"), now);
    let wind_router::AcquireOutcome::Acquired(lease) = first else {
        panic!("expected a credential, got {first:?}");
    };
    assert_eq!(lease.credential_id(), "cred_scripted_primary");

    // Primary is busy; the secondary (lower priority) is selected next.
    let second = pool.acquire("scripted/main", Some("scripted"), now);
    let wind_router::AcquireOutcome::Acquired(lease) = second else {
        panic!("expected the secondary credential, got {second:?}");
    };
    assert_eq!(lease.credential_id(), "cred_scripted_secondary");
}

#[test]
fn validation_rejects_credentials_for_unknown_providers() {
    let mut config = config();
    config.credentials[0].provider_id = "ghost".to_string();
    let error = validate_config(&config).expect_err("unknown provider must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("ghost")),
        "{error}"
    );
}

#[test]
fn validation_rejects_unknown_access_modes() {
    let mut config = config();
    config.access.mode = Some("yolo_paid".to_string());
    let error = validate_config(&config).expect_err("unknown mode must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("yolo_paid")),
        "{error}"
    );
}

#[test]
fn validation_rejects_duplicate_credential_ids() {
    let mut config = config();
    let duplicate = config.credentials[0].clone();
    config.credentials.push(duplicate);
    let error = validate_config(&config).expect_err("duplicate credential must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("duplicate")),
        "{error}"
    );
}

/// WA01 B04: the router service owns retry; gateway-level retry would create a
/// second layer, so the config is rejected instead of silently ignored.
#[test]
fn validation_rejects_gateway_retry_knobs() {
    for json in [
        r#"{ "gateway": { "retry_max_attempts": 5 } }"#,
        r#"{ "gateway": { "retry_base_backoff_ms": 200 } }"#,
        r#"{ "gateway": { "retry_max_backoff_ms": 5000 } }"#,
    ] {
        let layer: serde_json::Value = serde_json::from_str(json).unwrap();
        let mut config = config();
        config.gateway = serde_json::from_value(layer["gateway"].clone()).unwrap();
        let error = validate_config(&config).expect_err("gateway retry must fail");
        assert!(
            matches!(&error, ProductionError::Validation(message) if message.contains("router owns retry")),
            "{error}"
        );
    }
    // Explicitly single-attempt is the enforced behavior, not a conflict.
    let mut config = config();
    config.gateway.retry_max_attempts = Some(1);
    validate_config(&config).expect("single gateway attempt is the enforced value");
}

/// WA01 B04: provider/model fallback under the router belongs to the router's
/// selection policy, not to the embedded gateway.
#[test]
fn validation_rejects_gateway_fallback() {
    let mut config = config();
    config.gateway.fallback_enabled = Some(true);
    let error = validate_config(&config).expect_err("gateway fallback must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("router owns provider/model selection")),
        "{error}"
    );
}

/// The same-route physical attempts of a router-backed gateway must stay
/// inside the router's own attempt budget: one `Started` event per attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_backed_gateway_opens_exactly_the_router_attempt_budget() {
    const RETRY_CONFIG_JSON: &str = r#"
    {
      "service": {
        "timeouts": { "attempt_timeout_ms": 5000 },
        "dispatch": {
          "max_total_attempts": 2,
          "max_attempts_per_key": 4,
          "retry_max_attempts": 2,
          "retry_base_backoff_ms": 1,
          "retry_max_backoff_ms": 2
        }
      },
      "providers": [
        {
          "id": "scripted-main",
          "provider": "scripted",
          "protocol": "scripted",
          "scenario": "fail-before-token",
          "credential_ref": "env://SCRIPTED_KEY",
          "model": "scripted/main"
        }
      ],
      "credentials": [
        {
          "credential_id": "cred_scripted_primary",
          "secret_ref": "env://SCRIPTED_KEY",
          "provider_id": "scripted",
          "quota_group": "scripted:one",
          "concurrency_limit": 2
        }
      ],
      "access": { "mode": "free_only", "unknown_model_policy": "deny" }
    }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let config: RouterConfig = serde_json::from_str(RETRY_CONFIG_JSON).expect("config parses");
    validate_config(&config).expect("valid config");
    let service = build_service(&config, &env(), &dir.path().join("router.db"), None)
        .expect("build production service");
    service.resume();

    service
        .submit(&create_request("mreq_retry_budget", "idem-retry-budget"))
        .unwrap();
    let status = wait_for_status(&service, "mreq_retry_budget").await;
    assert_eq!(status.state, RequestState::Failed);
    assert_eq!(
        status.attempts_count, 2,
        "the router must stop at its total attempt budget"
    );
    assert_eq!(
        status.attempts.len(),
        status.attempts_count as usize,
        "a router-backed gateway must open exactly one physical attempt per router attempt; \
         record={:?}",
        status.attempts
    );
}

/// WA01 B05: provider health for routed requests is persisted by the service
/// in its own store (next to the request store), so cooldown/health state is
/// observable and survives a service restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_health_is_durable_in_the_service_store() {
    const FAILING_CONFIG_JSON: &str = r#"
    {
      "service": {
        "timeouts": { "attempt_timeout_ms": 5000 },
        "dispatch": { "max_total_attempts": 1, "max_attempts_per_key": 1 }
      },
      "providers": [
        {
          "id": "scripted-main",
          "provider": "scripted",
          "protocol": "scripted",
          "scenario": "rate-limit-immediate",
          "credential_ref": "env://SCRIPTED_KEY",
          "model": "scripted/main"
        }
      ],
      "credentials": [
        {
          "credential_id": "cred_scripted_primary",
          "secret_ref": "env://SCRIPTED_KEY",
          "provider_id": "scripted",
          "quota_group": "scripted:one",
          "concurrency_limit": 1
        }
      ],
      "access": { "mode": "free_only", "unknown_model_policy": "deny" }
    }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let config: RouterConfig = serde_json::from_str(FAILING_CONFIG_JSON).expect("config parses");
    validate_config(&config).expect("valid config");
    let db_path = dir.path().join("router.db");
    let service = build_service(&config, &env(), &db_path, None).expect("build production service");
    service.resume();
    service
        .submit(&create_request("mreq_health", "idem-health"))
        .unwrap();
    let status = wait_for_status(&service, "mreq_health").await;
    assert_eq!(status.state, RequestState::Failed);

    let store = SqliteProviderHealthStore::open(&dir.path().join("provider_health.db"))
        .expect("service health store opens");
    let keys = store.keys();
    assert!(
        !keys.is_empty(),
        "a provider failure must be durable in the service-owned health store"
    );
    let record = store.load(&keys[0]).expect("health record");
    assert_eq!(
        record.state,
        wind_model::routing::HealthState::RateLimited,
        "the rate limit must be visible through the single health authority: {record:?}"
    );
    assert!(
        record.cooldown_until_ms.is_some(),
        "a rate limit must publish a cooldown through the service store: {record:?}"
    );
}

async fn wait_for_status(service: &RouterService, request_id: &str) -> RequestStatusResponse {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if status.state.is_terminal() {
            return status;
        }
        assert!(Instant::now() < deadline, "request never terminalized");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
