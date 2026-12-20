mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TempDir, collect, start_mock};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    Gateway, GatewayConfig, GatewayError, GatewayPolicy, MemoryCredentials, Message, ModelEvent,
    ModelRequest, NoopUsageSink, Part, RerouteCause, Role, ToolChoice,
};
use windagent_protocol::v3::{
    BreakerSettings, CallId, ModelId, ModelRef, ProviderId, RoutingSettings, SafeU64,
};

const TEST_KEY: &str = "super-secret-test-key";

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn request(model: ModelRef) -> ModelRequest {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    ModelRequest {
        call_id: CallId::new(format!(
            "diag-call-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        )),
        model,
        system: "You are terse.".to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hello".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(32),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

fn routing(chain: Vec<ModelRef>) -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: chain,
        breaker: BreakerSettings {
            failures: SafeU64::new(5),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(60),
        },
        policy: None,
    }
}

struct Fixture {
    gateway: Gateway,
    _temp: TempDir,
}

fn build(catalog: Value, routing: Option<RoutingSettings>) -> Fixture {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["paid", "backup", "free", "f1", "f2"] {
        keys.insert(&ProviderId::from(provider), TEST_KEY);
    }
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(1))
            .with_routing(routing)
            .with_policy(GatewayPolicy::default()),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    Fixture {
        gateway,
        _temp: temp,
    }
}

fn single_catalog(base_url: &str, scenario: &str) -> Value {
    json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat",
              "base_url": format!("{base_url}/chat/{scenario}"), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
              "context_window": 100000, "supports_tools": true,
              "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    })
}

#[tokio::test]
async fn healthy_call_counters() {
    let a = start_mock().await;
    let fixture = build(single_catalog(&a.base_url, "text"), None);
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");

    let diagnostics = fixture.gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 1);
    assert_eq!(diagnostics.counters.calls_ok, 1);
    assert_eq!(diagnostics.counters.calls_error, 0);
    assert!(diagnostics.counters.attempts_total >= 1);
    assert_eq!(
        diagnostics.policy.max_derived_candidates,
        GatewayPolicy::default().max_derived_candidates
    );
    assert_eq!(
        fixture.gateway.diagnostic_events(),
        diagnostics.recent_events
    );
    let value = serde_json::to_value(&diagnostics).expect("serialize diagnostics");
    assert_eq!(value["counters"]["calls_ok"], 1);
}

#[tokio::test(start_paused = true)]
async fn breaker_open_visible_in_diagnostics() {
    let a = start_mock().await;
    let fixture = build(single_catalog(&a.base_url, "503"), None);
    for _ in 0..2 {
        let (_, _error) = collect(fixture.gateway.stream(
            request(model_ref("paid", "paid-model")),
            CancellationToken::new(),
        ))
        .await;
    }

    let diagnostics = fixture.gateway.diagnostics();
    let breaker = diagnostics
        .models
        .iter()
        .find(|model| model.provider_id == "paid" && model.model_id == "paid-model")
        .expect("breaker snapshot");
    assert_eq!(breaker.state, "open");
    assert!(breaker.failures >= 5, "{breaker:?}");
    assert!(
        breaker
            .retry_after_ms
            .is_some_and(|remaining| remaining > 0),
        "{breaker:?}"
    );
    assert!(diagnostics.counters.breaker_opens_total >= 1);
    assert!(
        diagnostics
            .recent_events
            .iter()
            .any(|event| event.kind == "breaker_open"),
        "{diagnostics:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn provider_quarantine_visible_and_clearable() {
    let a = start_mock().await;
    let fixture = build(single_catalog(&a.base_url, "401-then-text"), None);
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));

    let diagnostics = fixture.gateway.diagnostics();
    let entry = diagnostics
        .providers
        .iter()
        .find(|provider| provider.provider_id == "paid")
        .expect("provider quarantine");
    assert!(entry.quarantined);
    assert_eq!(entry.error_class.as_deref(), Some("auth"));
    assert!(
        entry.retry_after_ms.is_some_and(|remaining| remaining > 0),
        "{entry:?}"
    );
    assert!(diagnostics.counters.provider_quarantines_total >= 1);
    assert!(
        diagnostics
            .recent_events
            .iter()
            .any(|event| event.kind == "quarantine_open"),
        "{diagnostics:?}"
    );

    fixture
        .gateway
        .clear_provider_quarantine(&ProviderId::from("paid"));
    let cleared = fixture.gateway.diagnostics();
    assert!(
        cleared
            .providers
            .iter()
            .all(|provider| provider.provider_id != "paid" || !provider.quarantined),
        "{cleared:?}"
    );
    assert!(cleared.counters.provider_quarantine_clears_total >= 1);
    assert!(
        cleared
            .recent_events
            .iter()
            .any(|event| event.kind == "quarantine_clear"),
        "{cleared:?}"
    );
    assert_eq!(a.mock.request_count(), 1);

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(a.mock.request_count(), 2);

    let b = start_mock().await;
    let quota_fixture = build(single_catalog(&b.base_url, "403-quota"), None);
    let (_, error) = collect(quota_fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::AccountQuota { .. })),
        "{error:?}"
    );
    let quota_diagnostics = quota_fixture.gateway.diagnostics();
    let quota_entry = quota_diagnostics
        .providers
        .iter()
        .find(|provider| provider.provider_id == "paid")
        .expect("quota quarantine");
    assert!(quota_entry.quarantined);
    assert_eq!(quota_entry.error_class.as_deref(), Some("account_quota"));
}

#[tokio::test(start_paused = true)]
async fn reroute_counters_and_events() {
    let a = start_mock().await;
    let b = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat",
              "base_url": format!("{}/chat/503", a.base_url), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat",
              "base_url": format!("{}/chat/text", b.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
              "context_window": 100000, "supports_tools": true,
              "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "backup-model", "display_name": "Backup",
              "context_window": 100000, "supports_tools": true,
              "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build(
        catalog,
        Some(routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ])),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted { cause, .. } if *cause == RerouteCause::Failover
        )),
        "{events:?}"
    );

    let diagnostics = fixture.gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_ok, 1);
    assert_eq!(diagnostics.counters.calls_error, 0);
    assert!(diagnostics.counters.reroutes_failover >= 1);
    assert!(
        diagnostics
            .recent_events
            .iter()
            .any(|event| event.kind == "reroute"),
        "{diagnostics:?}"
    );
    let encoded = serde_json::to_string(&diagnostics).expect("serialize diagnostics");
    assert!(
        !encoded.contains(TEST_KEY),
        "diagnostics must not leak keys: {encoded}"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_diagnostics_after_429() {
    let a = start_mock().await;
    let fixture = build(single_catalog(&a.base_url, "429"), None);
    assert!(
        fixture.gateway.diagnostics().rate_limits.is_empty(),
        "empty tracker must not panic or create entries"
    );

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::RateLimited { .. })),
        "{error:?}"
    );
    let diagnostics = fixture.gateway.diagnostics();
    let entry = diagnostics
        .rate_limits
        .iter()
        .find(|limit| limit.provider_id == "paid" && limit.model_id == "paid-model")
        .expect("rate limit snapshot");
    assert!(
        entry
            .cooldown_remaining_ms
            .is_some_and(|remaining| remaining > 0)
            || entry.daily_exhausted,
        "{entry:?}"
    );
}
