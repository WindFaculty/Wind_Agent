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

#[tokio::test]
async fn diagnostics_includes_uptime_event_ids_and_structured_event_sink() {
    use std::sync::Mutex;
    use windagent_gateway::{DiagnosticEvent, DiagnosticEventSink};

    struct RecordingEventSink(Mutex<Vec<DiagnosticEvent>>);
    impl DiagnosticEventSink for RecordingEventSink {
        fn on_event(&self, event: &DiagnosticEvent) {
            self.0.lock().unwrap().push(event.clone());
        }
    }

    let sink = Arc::new(RecordingEventSink(Mutex::new(Vec::new())));
    let a = start_mock().await;
    let b = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat",
              "base_url": format!("{}/chat/401", a.base_url), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat",
              "base_url": format!("{}/chat/text", b.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
              "context_window": 100000, "supports_tools": true },
            { "provider_id": "backup", "model_id": "backup-model", "display_name": "Backup",
              "context_window": 100000, "supports_tools": true }
        ]
    });
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), TEST_KEY);
    keys.insert(&ProviderId::from("backup"), TEST_KEY);
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_routing(Some(routing(vec![
                model_ref("paid", "paid-model"),
                model_ref("backup", "backup-model"),
            ])))
            .with_event_sink(Arc::clone(&sink) as Arc<dyn DiagnosticEventSink>),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    let (_, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    gateway.clear_provider_quarantine(&ProviderId::from("paid"));

    let diag = gateway.diagnostics();
    assert!(diag.uptime_ms <= 60_000);
    let recorded = sink.0.lock().unwrap();
    let ids: Vec<&str> = recorded.iter().map(|e| e.event_id.as_str()).collect();
    assert!(ids.contains(&"gw.quarantine_open"), "{ids:?}");
    assert!(ids.contains(&"gw.reroute"), "{ids:?}");
    assert!(ids.contains(&"gw.quarantine_clear"), "{ids:?}");
    for event in recorded.iter() {
        assert_eq!(event.event_id, format!("gw.{}", event.kind));
        assert!(!event.detail.contains(TEST_KEY));
    }
}

#[tokio::test]
async fn diagnostic_event_ring_caps_at_200_and_recent_at_50() {
    let a = start_mock().await;
    let b = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "bad", "name": "Bad", "protocol": "openai_chat",
              "base_url": format!("{}/chat/503", a.base_url), "auth": "bearer" },
            { "id": "good", "name": "Good", "protocol": "openai_chat",
              "base_url": format!("{}/chat/text-fast", b.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "bad", "model_id": "bad-model", "display_name": "Bad",
              "context_window": 100000, "supports_tools": true },
            { "provider_id": "good", "model_id": "good-model", "display_name": "Good",
              "context_window": 100000, "supports_tools": true }
        ]
    });
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("bad"), TEST_KEY);
    keys.insert(&ProviderId::from("good"), TEST_KEY);
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_routing(Some(RoutingSettings {
                free_first: true,
                fallback_chain: vec![
                    model_ref("bad", "bad-model"),
                    model_ref("good", "good-model"),
                ],
                breaker: BreakerSettings {
                    failures: SafeU64::new(1000),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(60),
                },
                policy: None,
            }))
            .with_policy(GatewayPolicy {
                adaptive_pacing: false,
                ..GatewayPolicy::default()
            }),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    for _ in 0..230 {
        let (_, error) = collect(gateway.stream(
            request(model_ref("bad", "bad-model")),
            CancellationToken::new(),
        ))
        .await;
        assert!(error.is_none(), "{error:?}");
    }
    let diag = gateway.diagnostics();
    assert_eq!(diag.counters.reroutes_failover, 230);
    assert_eq!(diag.recent_events.len(), 50);
    assert_eq!(gateway.diagnostic_events().len(), 200);
}

#[tokio::test]
async fn configure_policy_hot_reloads_snapshot_without_recreating_gateway() {
    let a = start_mock().await;
    let fixture = build(single_catalog(&a.base_url, "text"), None);
    let initial = fixture.gateway.diagnostics().policy;
    assert_eq!(initial.max_derived_candidates, 12);
    assert_eq!(initial.max_inflight_per_provider, 4);

    fixture.gateway.configure_policy(GatewayPolicy {
        auth_quarantine_cooldown: Duration::from_secs(45),
        quota_quarantine_cooldown: Duration::from_secs(15),
        max_derived_candidates: 6,
        all_blocked_wait: Duration::from_millis(500),
        adaptive_pacing: false,
        pacing_interval: Duration::from_millis(10),
        max_inflight_per_provider: 2,
        quality_guard: false,
    });
    let updated = fixture.gateway.diagnostics().policy;
    assert_eq!(updated.auth_quarantine_cooldown_ms, 45_000);
    assert_eq!(updated.quota_quarantine_cooldown_ms, 15_000);
    assert_eq!(updated.max_derived_candidates, 6);
    assert_eq!(updated.all_blocked_wait_ms, 500);
    assert!(!updated.adaptive_pacing);
    assert_eq!(updated.pacing_interval_ms, 10);
    assert_eq!(updated.max_inflight_per_provider, 2);
    assert!(!updated.quality_guard);
}

#[tokio::test(start_paused = true)]
async fn paused_time_provider_quarantine_recovers_after_policy_cooldown() {
    let a = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, single_catalog(&a.base_url, "401").to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), TEST_KEY);
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_routing(Some(RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(5),
                },
                policy: None,
            }))
            .with_policy(GatewayPolicy {
                auth_quarantine_cooldown: Duration::from_secs(10),
                all_blocked_wait: Duration::ZERO,
                ..GatewayPolicy::default()
            }),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    let (_, err1) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(matches!(err1, Some(GatewayError::Auth)));
    assert_eq!(a.mock.request_count(), 1);

    // Still quarantined before 10s elapses: zero upstream hit.
    let (_, err2) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(matches!(err2, Some(GatewayError::Auth)));
    assert_eq!(a.mock.request_count(), 1);

    // Advance paused clock past 10s cooldown: half-open probe hits upstream.
    tokio::time::advance(Duration::from_secs(11)).await;
    let _ = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(a.mock.request_count(), 2);
}

#[tokio::test]
async fn auto_reroute_outside_same_tier_emits_quality_downgrade_cause() {
    use windagent_protocol::v3::{AutoModelSettings, ModelTiers};

    let bad = start_mock().await;
    let backup = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "strong-prov", "name": "Strong", "protocol": "openai_chat",
              "base_url": format!("{}/chat/503", bad.base_url), "auth": "bearer" },
            { "id": "free-prov", "name": "Free", "protocol": "openai_chat",
              "base_url": format!("{}/chat/text", backup.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "strong-prov", "model_id": "strong-model:free", "display_name": "Strong",
              "context_window": 100000, "supports_tools": true },
            { "provider_id": "free-prov", "model_id": "fallback-free:free", "display_name": "Fallback",
              "context_window": 100000, "supports_tools": true }
        ]
    });
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("strong-prov"), TEST_KEY);
    keys.insert(&ProviderId::from("free-prov"), TEST_KEY);
    let auto_model = AutoModelSettings {
        classifier: None,
        deadline_ms: SafeU64::new(400),
        tiers: ModelTiers {
            light: vec![model_ref("strong-prov", "strong-model:free")],
            standard: vec![model_ref("strong-prov", "strong-model:free")],
            strong: vec![model_ref("strong-prov", "strong-model:free")],
        },
    };
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_auto_model(Some(auto_model)),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    let (events, error) =
        collect(gateway.stream(request(ModelRef::auto()), CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted {
                to,
                cause: RerouteCause::QualityDowngrade,
                ..
            } if to.provider_id.as_str() == "free-prov"
        )),
        "expected QualityDowngrade reroute when auto falls out of tier pool: {events:?}"
    );
}
