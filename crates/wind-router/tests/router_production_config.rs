//! Production configuration tests (ADR-017 Phase 7).
//!
//! The declarative `WIND_ROUTER_CONFIG` path builds a real service over the
//! `wind-model` gateway: provider instances, credential pool and access policy
//! come from the file, secrets stay `env://` references. These tests stay
//! offline by using the scripted protocol.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, RequestTimeouts, Timestamp,
};
use wind_router::production::{
    build_pool, build_service, summarize, validate_config, ProductionError, RouterConfig,
};
use wind_router::{CreateRequest, RequestBudget, RequestState, RouterService};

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
