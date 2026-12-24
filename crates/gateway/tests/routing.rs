mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use common::{TempDir, collect, start_mock, text_of};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    BudgetLedger, CatalogModel, Gateway, GatewayConfig, GatewayError, GatewayPolicy,
    MemoryBudgetLedger, MemoryCredentials, ModelEvent, ModelRequest, NoopUsageSink, Provider,
    RerouteCause, SpendScope, ToolChoice,
};
use windagent_protocol::v3::{
    AuthKind, BreakerSettings, Budget, BudgetPeriod, BudgetScope, CallId, ModelId, ModelRef,
    Protocol, ProviderId, RoutingSettings, SafeU64,
};

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn request(model: ModelRef, tools: bool) -> ModelRequest {
    ModelRequest {
        call_id: CallId::new(uuid_like()),
        model,
        system: "You are terse.".to_string(),
        messages: Vec::new(),
        tools: if tools {
            vec![windagent_gateway::ToolSpec {
                name: "read_file".to_string(),
                description: "Read".to_string(),
                parameters: json!({ "type": "object" }),
                kind: windagent_gateway::ToolKindIr::Function,
            }]
        } else {
            Vec::new()
        },
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(128),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "call-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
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

fn budget(id: &str, limit: &str) -> Budget {
    Budget {
        id: id.to_string(),
        scope: BudgetScope::Total,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: limit.to_string(),
    }
}

struct TestGateway {
    gateway: Gateway,
    ledger: Arc<dyn BudgetLedger>,
    keys: Arc<MemoryCredentials>,
    _temp: TempDir,
}

fn build(
    catalog: Value,
    routing: Option<RoutingSettings>,
    budgets: Vec<Budget>,
    idle: Duration,
) -> TestGateway {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["paid", "backup", "free", "f1", "f2", "f3", "p1", "p2", "p3"] {
        keys.insert(&ProviderId::from(provider), "key");
    }
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(idle)
            .with_routing(routing)
            .with_budgets(budgets)
            .with_ledger(ledger.clone()),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    TestGateway {
        gateway,
        ledger,
        keys,
        _temp: temp,
    }
}

fn build_with_policy(
    catalog: Value,
    routing: Option<RoutingSettings>,
    budgets: Vec<Budget>,
    idle: Duration,
    policy: GatewayPolicy,
) -> TestGateway {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["paid", "backup", "free", "f1", "f2", "f3", "p1", "p2", "p3"] {
        keys.insert(&ProviderId::from(provider), "key");
    }
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(idle)
            .with_routing(routing)
            .with_budgets(budgets)
            .with_ledger(ledger.clone())
            .with_policy(policy),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    TestGateway {
        gateway,
        ledger,
        keys,
        _temp: temp,
    }
}

fn build_with_ledger(
    catalog: Value,
    routing: Option<RoutingSettings>,
    budgets: Vec<Budget>,
    idle: Duration,
    ledger: Arc<dyn BudgetLedger>,
) -> TestGateway {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["paid", "backup", "free", "f1", "f2"] {
        keys.insert(&ProviderId::from(provider), "key");
    }
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(idle)
            .with_routing(routing)
            .with_budgets(budgets)
            .with_ledger(ledger.clone()),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    TestGateway {
        gateway,
        ledger,
        keys,
        _temp: temp,
    }
}

fn catalog(a: &str, b: &str, free: &str) -> Value {
    json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{a}/chat/503"), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat", "base_url": format!("{b}/chat/text"), "auth": "bearer" },
            { "id": "free", "name": "Free", "protocol": "openai_chat", "base_url": format!("{free}/chat/text"), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "backup-model", "display_name": "Backup", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "no-tools", "display_name": "No tools", "context_window": 100000, "supports_tools": false },
            { "provider_id": "backup", "model_id": "tiny", "display_name": "Tiny", "context_window": 10, "supports_tools": true },
            { "provider_id": "free", "model_id": "free-model:free", "display_name": "Free", "context_window": 100000, "supports_tools": true }
        ]
    })
}

fn entry<'a>(
    entries: &'a [windagent_gateway::ModelCatalogEntry],
    provider: &str,
    model: &str,
) -> &'a windagent_gateway::ModelCatalogEntry {
    entries
        .iter()
        .find(|entry| entry.provider_id.as_str() == provider && entry.model_id.as_str() == model)
        .expect("catalog entry")
}

#[tokio::test(start_paused = true)]
async fn failover_tries_the_next_chain_model_and_emits_rerouted_first() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        Some(routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ])),
        Vec::new(),
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    // With another candidate available the failing model fails fast: one
    // request, then the reroute is the first event (no retry waits).
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { from, to, cause })
                if from == &model_ref("paid", "paid-model")
                    && to == &model_ref("backup", "backup-model")
                    && *cause == RerouteCause::Failover
        ),
        "first event must be the reroute: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Retrying { .. })),
        "fail-fast must not emit retries: {events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
    assert_eq!(f.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn failoverable_error_classes_reroute_to_the_next_chain_model() {
    for scenario in [
        "403-expired",
        "403-quota",
        "402",
        "404-model",
        "400-provider-wrapped",
        "400-needs-tools",
    ] {
        let a = start_mock().await;
        let b = start_mock().await;
        let fixture = build(
            catalog_with(scenario, &a.base_url, "text", &b.base_url),
            Some(routing(vec![
                model_ref("paid", "paid-model"),
                model_ref("backup", "backup-model"),
            ])),
            Vec::new(),
            Duration::from_secs(1),
        );
        let (events, error) = collect(fixture.gateway.stream(
            request(model_ref("paid", "paid-model"), false),
            CancellationToken::new(),
        ))
        .await;
        assert!(error.is_none(), "{scenario}: {error:?}");
        assert!(
            events.iter().any(|event| matches!(
                event,
                ModelEvent::Rerouted { from, to, cause }
                    if from == &model_ref("paid", "paid-model")
                        && to == &model_ref("backup", "backup-model")
                        && *cause == RerouteCause::Failover
            )),
            "{scenario}: missing failover reroute: {events:?}"
        );
        assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ", "{scenario}");
        assert_eq!(a.mock.request_count(), 1, "{scenario}");
        assert_eq!(b.mock.request_count(), 1, "{scenario}");
    }
}

#[tokio::test(start_paused = true)]
async fn empty_or_invalid_200_responses_reroute_to_the_next_chain_model() {
    for scenario in [
        "200-empty",
        "200-finish-no-content",
        "200-html",
        "200-error-json",
    ] {
        let a = start_mock().await;
        let b = start_mock().await;
        let fixture = build(
            catalog_with(scenario, &a.base_url, "text", &b.base_url),
            Some(routing(vec![
                model_ref("paid", "paid-model"),
                model_ref("backup", "backup-model"),
            ])),
            Vec::new(),
            Duration::from_secs(1),
        );
        let (events, error) = collect(fixture.gateway.stream(
            request(model_ref("paid", "paid-model"), false),
            CancellationToken::new(),
        ))
        .await;
        assert!(error.is_none(), "{scenario}: {error:?}");
        assert!(
            events.iter().any(|event| matches!(
                event,
                ModelEvent::Rerouted { from, to, cause }
                    if from == &model_ref("paid", "paid-model")
                        && to == &model_ref("backup", "backup-model")
                        && *cause == RerouteCause::Failover
            )),
            "{scenario}: missing failover reroute: {events:?}"
        );
        assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ", "{scenario}");
        assert_eq!(a.mock.request_count(), 1, "{scenario}");
        assert_eq!(b.mock.request_count(), 1, "{scenario}");
    }
}

#[tokio::test(start_paused = true)]
async fn context_overflow_never_fails_over() {
    let a = start_mock().await;
    let b = start_mock().await;
    let fixture = build(
        catalog_with("400-context", &a.base_url, "text", &b.base_url),
        Some(routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ])),
        Vec::new(),
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Client { status: 400, .. })),
        "{error:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "{events:?}"
    );
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn capability_filter_skips_models_without_tools_or_context() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        Some(routing(vec![
            model_ref("backup", "no-tools"),
            model_ref("backup", "tiny"),
            model_ref("backup", "backup-model"),
        ])),
        Vec::new(),
        Duration::from_secs(1),
    );
    let mut req = request(model_ref("paid", "paid-model"), true);
    req.system = "x".repeat(400);
    let (events, error) = collect(fixture.gateway.stream(req, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(b.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failure_after_emitted_text_never_fails_over() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/stall", a.base_url));
    let fixture = build(
        catalog,
        Some(routing(vec![model_ref("backup", "backup-model")])),
        Vec::new(),
        Duration::from_millis(100),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Timeout));
    assert_eq!(text_of(&events), "first ");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "no reroute after emitted text: {events:?}"
    );
    assert_eq!(b.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn failure_after_only_started_and_reasoning_reroutes_and_completes() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/reasoning-stall", a.base_url));
    let fixture = build(
        catalog,
        Some(routing(vec![model_ref("backup", "backup-model")])),
        Vec::new(),
        Duration::from_millis(100),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?} events={events:?}");
    assert_eq!(common::reasoning_of(&events), "think ");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted { from, to, cause }
                if from == &model_ref("paid", "paid-model")
                    && to == &model_ref("backup", "backup-model")
                    && *cause == RerouteCause::Failover
        )),
        "mid-stream reroute after reasoning only: {events:?}"
    );
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn failure_after_a_tool_call_delta_never_fails_over() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/tools-stall", a.base_url));
    let fixture = build(
        catalog,
        Some(routing(vec![model_ref("backup", "backup-model")])),
        Vec::new(),
        Duration::from_millis(100),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), true),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Timeout));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::ToolCallStart { .. })),
        "tool call must have been forwarded: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "no reroute after a tool-call delta: {events:?}"
    );
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn breaker_opens_after_five_failures_and_list_reports_health() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    // No other eligible model: the derived chain must not add a fallback here.
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
    ]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let before = fixture.gateway.list();
    assert_eq!(entry(&before, "paid", "paid-model").health, None);

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(matches!(
        error,
        Some(GatewayError::Overloaded { .. } | GatewayError::Server { .. })
    ));
    let degraded = fixture.gateway.list();
    assert_eq!(
        entry(&degraded, "paid", "paid-model")
            .health
            .as_ref()
            .map(|health| health.state),
        Some(windagent_protocol::v3::HealthState::Degraded)
    );

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(matches!(
        error,
        Some(GatewayError::Overloaded { .. } | GatewayError::Server { .. })
    ));
    let open = fixture.gateway.list();
    let health = entry(&open, "paid", "paid-model")
        .health
        .clone()
        .expect("health");
    assert_eq!(health.state, windagent_protocol::v3::HealthState::Open);
    assert!(health.retry_at_ms.is_some());
    let requests = a.mock.request_count();
    assert_eq!(requests, 5, "the fifth failure opens and stops retrying");

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(events.is_empty());
    assert!(matches!(
        error,
        Some(GatewayError::Overloaded {
            retry_after: Some(_)
        })
    ));
    assert_eq!(
        a.mock.request_count(),
        requests,
        "open breaker short-circuits"
    );
}

#[tokio::test(start_paused = true)]
async fn unauthorized_errors_never_open_the_breaker() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/401", a.base_url));
    // Only the paid model: no derived fallback, so Auth short-circuits after
    // the first call quarantines the provider.
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
    ]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    for _ in 0..6 {
        let (_, error) = collect(fixture.gateway.stream(
            request(model_ref("paid", "paid-model"), false),
            CancellationToken::new(),
        ))
        .await;
        assert_eq!(error, Some(GatewayError::Auth));
    }
    assert_eq!(a.mock.request_count(), 1);
    let health = entry(&fixture.gateway.list(), "paid", "paid-model")
        .health
        .clone()
        .expect("breaker entry");
    assert_eq!(health.state, windagent_protocol::v3::HealthState::Healthy);
}

#[tokio::test]
async fn budget_reserves_and_settles_actual_usage() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/text", a.base_url));
    let fixture = build(
        catalog,
        None,
        vec![budget("daily", "1")],
        Duration::from_secs(5),
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    let status = fixture.gateway.budget_status();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].spent_usd, "0.000013");
    assert_eq!(status[0].reserved_usd, "0");
    assert_eq!(status[0].state, windagent_protocol::v3::BudgetState::Ok);
    let key = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    assert_eq!(
        fixture.ledger.totals("daily", &key).unwrap(),
        (13, 0),
        "settled at actual usage"
    );
}

#[tokio::test(start_paused = true)]
async fn gateway_charges_background_budget_only_for_tagged_calls() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/text", a.base_url));
    let mut background = budget("background", "1");
    background.scope = BudgetScope::Background;
    let fixture = build(
        catalog,
        None,
        vec![background, budget("total", "1")],
        Duration::from_secs(5),
    );
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    for (tag, expected_background, expected_total) in [(false, 0, 13), (true, 13, 26)] {
        let mut call = request(model_ref("paid", "paid-model"), false);
        call.background = tag;
        let (_, error) = collect(fixture.gateway.stream(call, CancellationToken::new())).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(
            fixture.ledger.totals("background", &period).unwrap(),
            (expected_background, 0)
        );
        assert_eq!(
            fixture.ledger.totals("total", &period).unwrap(),
            (expected_total, 0)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_exceeded_budget_downgrades_to_a_free_chain_model() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        Some(routing(vec![model_ref("free", "free-model:free")])),
        vec![budget("daily", "0")],
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("free", "free-model:free")
                    && *cause == RerouteCause::BudgetDowngrade
        ),
        "{events:?}"
    );
    assert_eq!(a.mock.request_count(), 0);
    assert_eq!(f.mock.request_count(), 1);
    assert_eq!(fixture.gateway.budget_status()[0].spent_usd, "0");
}

#[tokio::test(start_paused = true)]
async fn an_exceeded_budget_downgrades_from_the_catalog_when_the_chain_is_empty() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        None,
        vec![budget("daily", "0")],
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("free", "free-model:free")
                    && *cause == RerouteCause::BudgetDowngrade
        ),
        "{events:?}"
    );
    assert_eq!(a.mock.request_count(), 0);
    assert_eq!(f.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn nothing_eligible_ends_with_budget_exhausted() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    // Remove the free model; the remaining paid models have prices.
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
    ]);
    let fixture = build(
        catalog,
        None,
        vec![budget("daily", "0")],
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(events.is_empty());
    assert!(
        matches!(error, Some(GatewayError::BudgetExhausted { budget: Some(ref budget) }) if budget.id == "daily"),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_price_paid_model_is_ineligible_while_exceeded() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "unpriced", "display_name": "Unpriced", "context_window": 100000, "supports_tools": true }
    ]);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/text", a.base_url));
    let fixture = build(
        catalog,
        None,
        vec![budget("daily", "0")],
        Duration::from_secs(1),
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "unpriced"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::BudgetExhausted { budget: Some(ref budget) }) if budget.id == "daily"),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 0);
}

struct UnreadableLedger;

impl BudgetLedger for UnreadableLedger {
    fn reserve(&self, _budget_id: &str, _period_key: &str, _micros: u64) -> Option<u64> {
        Some(1)
    }
    fn settle(&self, _reservation: Option<u64>, _micros: u64) {}
    fn release(&self, _reservation: Option<u64>) {}
    fn totals(&self, _budget_id: &str, _period_key: &str) -> Result<(u64, u64), String> {
        Err("ledger unreadable".to_string())
    }
}

struct TrackingLedger {
    inner: MemoryBudgetLedger,
    max_reserved: Arc<AtomicU64>,
}

impl BudgetLedger for TrackingLedger {
    fn reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Option<u64> {
        let id = self.inner.reserve(budget_id, period_key, micros)?;
        if let Ok((_, reserved)) = self.inner.totals(budget_id, period_key) {
            self.max_reserved.fetch_max(reserved, Ordering::SeqCst);
        }
        Some(id)
    }
    fn settle(&self, reservation: Option<u64>, micros: u64) {
        self.inner.settle(reservation, micros);
    }
    fn release(&self, reservation: Option<u64>) {
        self.inner.release(reservation);
    }
    fn totals(&self, budget_id: &str, period_key: &str) -> Result<(u64, u64), String> {
        self.inner.totals(budget_id, period_key)
    }
}

fn paid_only_catalog(a: &str) -> Value {
    json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{a}/chat/text"), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    })
}

#[tokio::test]
async fn unreadable_ledger_denies_background_and_allows_interactive() {
    let a = start_mock().await;
    let fixture = build_with_ledger(
        paid_only_catalog(&a.base_url),
        None,
        vec![budget("daily", "1")],
        Duration::from_secs(2),
        Arc::new(UnreadableLedger),
    );
    let mut background = request(model_ref("paid", "paid-model"), false);
    background.background = true;
    let (_, error) = collect(fixture.gateway.stream(background, CancellationToken::new())).await;
    assert!(
        matches!(
            error,
            Some(GatewayError::BudgetExhausted {
                budget: Some(ref budget)
            }) if budget.id == "daily"
        ),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 0);

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(a.mock.request_count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_admission_serializes_check_and_reserve() {
    let a = start_mock().await;
    let mut catalog = paid_only_catalog(&a.base_url);
    catalog["providers"][0]["base_url"] = json!(format!("{}/chat/slow-first-byte", a.base_url));
    let max_reserved = Arc::new(AtomicU64::new(0));
    let ledger = Arc::new(TrackingLedger {
        inner: MemoryBudgetLedger::default(),
        max_reserved: Arc::clone(&max_reserved),
    });
    // Estimate is 3 input + 128 output tokens at $1/$2 per Mtok = 259
    // micro-USD; a 300 micro-USD limit admits exactly one reservation.
    let TestGateway {
        gateway,
        ledger,
        _temp,
        ..
    } = build_with_ledger(
        catalog,
        None,
        vec![budget("daily", "0.0003")],
        Duration::from_secs(5),
        ledger,
    );
    let gateway = Arc::new(gateway);
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let gateway = Arc::clone(&gateway);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("thread runtime");
            barrier.wait();
            runtime.block_on(async move {
                let (_, error) = collect(gateway.stream(
                    request(model_ref("paid", "paid-model"), false),
                    CancellationToken::new(),
                ))
                .await;
                error
            })
        }));
    }
    let results = tokio::task::spawn_blocking(move || {
        handles
            .into_iter()
            .map(|handle| handle.join().expect("admission thread"))
            .collect::<Vec<_>>()
    })
    .await
    .expect("join threads");
    let successes = results.iter().filter(|error| error.is_none()).count();
    let denied = results
        .iter()
        .filter(|error| {
            matches!(
                error,
                Some(GatewayError::BudgetExhausted {
                    budget: Some(budget)
                }) if budget.id == "daily"
            )
        })
        .count();
    assert_eq!(successes, 1, "{results:?}");
    assert_eq!(denied, 7, "{results:?}");
    assert!(
        max_reserved.load(Ordering::SeqCst) <= 300,
        "reserved peak {} exceeded the limit",
        max_reserved.load(Ordering::SeqCst)
    );
    let key = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (spent, reserved) = ledger.totals("daily", &key).unwrap();
    assert!(spent <= 300, "spent {spent}");
    assert_eq!(reserved, 0);
}

#[tokio::test]
async fn scoped_budget_denies_only_matching_company_scope() {
    let a = start_mock().await;
    let mut department = budget("eng", "0");
    department.scope = BudgetScope::Department;
    department.scope_id = Some("eng".to_string());
    let fixture = build_with_ledger(
        paid_only_catalog(&a.base_url),
        None,
        vec![department],
        Duration::from_secs(2),
        Arc::new(MemoryBudgetLedger::default()),
    );
    let scope = |department_id: &str| SpendScope {
        department_id: Some(department_id.to_string()),
        ..SpendScope::default()
    };
    let mut other = request(model_ref("paid", "paid-model"), false);
    other.spend_scope = Some(scope("qa"));
    let (_, error) = collect(fixture.gateway.stream(other, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(a.mock.request_count(), 1);

    let mut matching = request(model_ref("paid", "paid-model"), false);
    matching.spend_scope = Some(scope("eng"));
    let (_, error) = collect(fixture.gateway.stream(matching, CancellationToken::new())).await;
    assert!(
        matches!(
            error,
            Some(GatewayError::BudgetExhausted {
                budget: Some(ref budget)
            }) if budget.id == "eng"
        ),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 1);
}

#[tokio::test]
async fn approved_budget_identity_exempts_one_shot_admission() {
    let a = start_mock().await;
    let mut department = budget("eng", "0");
    department.scope = BudgetScope::Department;
    department.scope_id = Some("eng".to_string());
    let identity = windagent_gateway::budget::budget_identity(&department);
    let fixture = build_with_ledger(
        paid_only_catalog(&a.base_url),
        None,
        vec![department],
        Duration::from_secs(2),
        Arc::new(MemoryBudgetLedger::default()),
    );
    let mut call = request(model_ref("paid", "paid-model"), false);
    call.spend_scope = Some(SpendScope {
        department_id: Some("eng".to_string()),
        ..SpendScope::default()
    });
    call.budget_exemptions = vec![identity];
    let (_, error) = collect(fixture.gateway.stream(call, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(a.mock.request_count(), 1);
}

#[tokio::test]
async fn providers_test_probes_key_only_providers_with_test_base_urls() {
    let server = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, json!({ "providers": [], "models": [] }).to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("gemini"), "AIza-test");
    keys.insert(
        &ProviderId::from("exa"),
        "123e4567-e89b-12d3-a456-426614174000",
    );
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_probe_base("gemini", &format!("{}/gemini", server.base_url))
            .with_probe_base("exa", &format!("{}/exa", server.base_url)),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let gemini = gateway.test_provider(&ProviderId::from("gemini")).await;
    assert!(gemini.ok, "{gemini:?}");
    let exa = gateway.test_provider(&ProviderId::from("exa")).await;
    assert!(exa.ok, "{exa:?}");
}

#[tokio::test]
async fn providers_test_reports_auth_without_a_key() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, json!({ "providers": [], "models": [] }).to_string()).unwrap();
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let result = gateway.test_provider(&ProviderId::from("gemini")).await;
    assert!(!result.ok);
    assert_eq!(result.error_code.as_deref(), Some("auth"));
}

#[test]
fn free_and_priced_entries_carry_price_and_flags() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(
        &path,
        catalog(
            "http://127.0.0.1:1",
            "http://127.0.0.1:2",
            "http://127.0.0.1:3",
        )
        .to_string(),
    )
    .unwrap();
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let entries = gateway.list();
    let free = entry(&entries, "free", "free-model:free");
    assert!(free.free);
    assert!(!free.local);
    assert_eq!(
        free.price
            .as_ref()
            .map(|price| price.input_usd_per_mtok.as_str()),
        Some("0")
    );
    let paid = entry(&entries, "paid", "paid-model");
    assert!(!paid.free);
    assert_eq!(
        paid.price
            .as_ref()
            .map(|price| price.output_usd_per_mtok.as_str()),
        Some("2")
    );
}

fn build_with_budget(catalog: Value, routing: RoutingSettings, budget: Duration) -> TestGateway {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["paid", "backup", "free"] {
        keys.insert(&ProviderId::from(provider), "key");
    }
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(1))
            .with_retry_budget(budget)
            .with_retry_backoff(Duration::from_millis(50), Duration::from_millis(200))
            .with_routing(Some(routing))
            .with_ledger(ledger.clone()),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    TestGateway {
        gateway,
        ledger,
        keys,
        _temp: temp,
    }
}

fn catalog_with(paid_scenario: &str, a: &str, backup_scenario: &str, b: &str) -> Value {
    let mut value = catalog(a, b, b);
    value["providers"][0]["base_url"] = json!(format!("{a}/chat/{paid_scenario}"));
    value["providers"][1]["base_url"] = json!(format!("{b}/chat/{backup_scenario}"));
    value
}

#[tokio::test(start_paused = true)]
async fn retry_budget_fails_over_at_once_instead_of_waiting_on_the_first_model() {
    let a = start_mock().await;
    let b = start_mock().await;
    let fixture = build_with_budget(
        catalog_with("503", &a.base_url, "text", &b.base_url),
        routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ]),
        Duration::from_secs(600),
    );
    let started = tokio::time::Instant::now();
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1, "the first model must fail fast");
    assert_eq!(a.mock.models.lock().unwrap().as_slice(), ["paid-model"]);
    assert_eq!(
        b.mock.models.lock().unwrap().as_slice(),
        ["backup-model"],
        "the failover provider must be asked for its own model id"
    );
    assert_eq!(b.mock.request_count(), 1);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn retry_budget_rounds_return_to_the_preferred_model_first() {
    let a = start_mock().await;
    let b = start_mock().await;
    let fixture = build_with_budget(
        catalog_with("503-six", &a.base_url, "503", &b.base_url),
        routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ]),
        Duration::from_secs(600),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    // Each round tries the preferred model first, then the backup.
    assert_eq!(a.mock.request_count(), 7);
    assert!(b.mock.request_count() >= 1);
    assert!(b.mock.request_count() <= 6);
}

#[tokio::test(start_paused = true)]
async fn retry_budget_rounds_end_with_the_first_error_when_the_budget_runs_out() {
    let a = start_mock().await;
    let b = start_mock().await;
    let fixture = build_with_budget(
        catalog_with("503", &a.base_url, "503", &b.base_url),
        routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ]),
        Duration::from_millis(500),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(text_of(&events).is_empty());
    // Nếu budget cạn khi breaker còn đóng thì trả lỗi 503 gốc
    // (retry_after None); nếu breaker đã mở (tùy jitter) thì P1 trả
    // retry_after bằng cooldown ngắn nhất còn lại.
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    assert!(
        a.mock.request_count() >= 2,
        "rounds must retry the first model"
    );
    assert!(b.mock.request_count() >= 2);
    let _ = fixture.ledger;
}

#[tokio::test(start_paused = true)]
async fn auto_derived_chain_fails_over_to_free_model_when_chain_is_empty() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        None,
        Vec::new(),
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { from, to, cause })
                if from == &model_ref("paid", "paid-model")
                    && to == &model_ref("free", "free-model:free")
                    && *cause == RerouteCause::Failover
        ),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(
        b.mock.request_count(),
        0,
        "paid backup must not be auto-added"
    );
    assert_eq!(f.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn auto_chain_never_adds_paid_models_without_budgets() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
        { "provider_id": "backup", "model_id": "backup-model", "display_name": "Backup", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
    ]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    assert_eq!(b.mock.request_count(), 0);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "{events:?}"
    );
    assert_eq!(a.mock.request_count(), 3);
}

#[tokio::test(start_paused = true)]
async fn auto_chain_adds_paid_model_when_budget_configured() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let mut catalog = catalog(&a.base_url, &b.base_url, &f.base_url);
    catalog["models"] = json!([
        { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
        { "provider_id": "backup", "model_id": "backup-model", "display_name": "Backup", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
    ]);
    let fixture = build(
        catalog,
        None,
        vec![budget("daily", "100")],
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted { to, cause, .. }
                if to == &model_ref("backup", "backup-model")
                    && *cause == RerouteCause::Failover
        )),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (spent, _) = fixture.ledger.totals("daily", &period).unwrap();
    assert!(spent > 0, "paid fallback must spend the budget: {spent}");
}

#[tokio::test(start_paused = true)]
async fn provider_quarantine_skips_dead_provider_on_next_call() {
    let a = start_mock().await;
    let b = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/401", a.base_url), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat", "base_url": format!("{}/chat/text", b.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "backup-model:free", "display_name": "Backup free", "context_window": 100000, "supports_tools": true }
        ]
    });
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("backup", "backup-model:free")
                    && *cause == RerouteCause::Failover
        ),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("backup", "backup-model:free")
                    && *cause == RerouteCause::Failover
        ),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(
        a.mock.request_count(),
        1,
        "quarantined provider must be skipped"
    );
    assert_eq!(b.mock.request_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn auth_quarantine_returns_auth_when_no_alternative_and_model_breaker_stays_healthy() {
    let a = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/401", a.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(a.mock.request_count(), 1);

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(
        a.mock.request_count(),
        1,
        "quarantined provider must not be called"
    );

    let entries = fixture.gateway.list();
    assert_eq!(
        entry(&entries, "paid", "paid-model")
            .health
            .as_ref()
            .map(|health| health.state),
        Some(windagent_protocol::v3::HealthState::Healthy),
        "Auth must never open the model breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn policy_short_auth_quarantine_cooldown_recovers_before_default() {
    let a = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/401-then-text", a.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), "key");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(1))
            .with_routing(Some(RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(1),
                    cooldown_s: SafeU64::new(1),
                },
                policy: None,
            }))
            .with_policy(GatewayPolicy {
                auth_quarantine_cooldown: Duration::from_secs(5),
                ..GatewayPolicy::default()
            }),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    let (_, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(a.mock.request_count(), 1);

    tokio::time::advance(Duration::from_secs(6)).await;

    let (events, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn provider_quarantine_recovers_after_probe_succeeds() {
    let a = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/401-then-text", a.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(a.mock.request_count(), 1);

    tokio::time::advance(Duration::from_secs(301)).await;

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 2);

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 3);
}

#[tokio::test(start_paused = true)]
async fn rate_limit_cooldown_skips_candidate_on_next_call() {
    let a = start_mock().await;
    let f1 = start_mock().await;
    let f2 = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/503", a.base_url), "auth": "bearer" },
            { "id": "f1", "name": "F1", "protocol": "openai_chat", "base_url": format!("{}/chat/429", f1.base_url), "auth": "bearer" },
            { "id": "f2", "name": "F2", "protocol": "openai_chat", "base_url": format!("{}/chat/text", f2.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "f1", "model_id": "a:free", "display_name": "A", "context_window": 100000, "supports_tools": true },
            { "provider_id": "f2", "model_id": "b:free", "display_name": "B", "context_window": 100000, "supports_tools": true }
        ]
    });
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(f1.mock.request_count(), 1);
    assert_eq!(f2.mock.request_count(), 1);

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "{events:?}"
    );
    assert_eq!(
        f1.mock.request_count(),
        1,
        "cooldown must skip the 429 model"
    );
    assert_eq!(f2.mock.request_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn missing_key_requested_fails_over_to_derived_candidate() {
    let a = start_mock().await;
    let f = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/text", a.base_url), "auth": "bearer" },
            { "id": "free", "name": "Free", "protocol": "openai_chat", "base_url": format!("{}/chat/text", f.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "free", "model_id": "free-model:free", "display_name": "Free", "context_window": 100000, "supports_tools": true }
        ]
    });
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("free"), "key");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(1)),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    let (events, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted { to, cause, .. }
                if to == &model_ref("free", "free-model:free")
                    && *cause == RerouteCause::Failover
        )),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 0);
    assert_eq!(f.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn configured_chain_is_not_extended_with_derived_candidates() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let fixture = build(
        catalog(&a.base_url, &b.base_url, &f.base_url),
        Some(routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ])),
        Vec::new(),
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("backup", "backup-model")
                    && *cause == RerouteCause::Failover
        ),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
    assert_eq!(f.mock.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn same_model_on_paid_provider_is_not_derived_without_budgets() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/503", a.base_url), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat", "base_url": format!("{}/chat/text", b.base_url), "auth": "bearer" },
            { "id": "free", "name": "Free", "protocol": "openai_chat", "base_url": format!("{}/chat/text", f.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "shared-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "shared-model", "display_name": "Backup paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "shared-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    assert_eq!(
        b.mock.request_count(),
        0,
        "a same-id paid provider must not be derived without a budget"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Rerouted { .. })),
        "{events:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn same_model_on_paid_provider_is_derived_with_budget() {
    let a = start_mock().await;
    let b = start_mock().await;
    let f = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat", "base_url": format!("{}/chat/503", a.base_url), "auth": "bearer" },
            { "id": "backup", "name": "Backup", "protocol": "openai_chat", "base_url": format!("{}/chat/text", b.base_url), "auth": "bearer" },
            { "id": "free", "name": "Free", "protocol": "openai_chat", "base_url": format!("{}/chat/text", f.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "shared-model", "display_name": "Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "backup", "model_id": "shared-model", "display_name": "Backup paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build(
        catalog,
        None,
        vec![budget("daily", "100")],
        Duration::from_secs(1),
    );
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "shared-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        matches!(
            events.first(),
            Some(ModelEvent::Rerouted { to, cause, .. })
                if to == &model_ref("backup", "shared-model")
                    && *cause == RerouteCause::Failover
        ),
        "{events:?}"
    );
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn retry_budget_returns_immediately_for_non_retryable_auth_errors() {
    let a = start_mock().await;
    let b = start_mock().await;
    let fixture = build_with_budget(
        catalog_with("401", &a.base_url, "401", &b.base_url),
        routing(vec![
            model_ref("paid", "paid-model"),
            model_ref("backup", "backup-model"),
        ]),
        Duration::from_secs(600),
    );
    let started = tokio::time::Instant::now();
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(a.mock.request_count(), 1);
    assert_eq!(b.mock.request_count(), 1);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "Auth must not spin until the retry budget is exhausted"
    );
}

fn free_providers_catalog(base_url: &str, providers: &[(&str, usize)]) -> Value {
    let mut provider_values = vec![json!({
        "id": "paid", "name": "Paid", "protocol": "openai_chat",
        "base_url": format!("{base_url}/chat/503"), "auth": "bearer"
    })];
    let mut model_values = vec![json!({
        "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
        "context_window": 100000, "supports_tools": true,
        "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" }
    })];
    for (provider, count) in providers {
        provider_values.push(json!({
            "id": provider, "name": provider, "protocol": "openai_chat",
            "base_url": format!("{base_url}/chat/503"), "auth": "bearer"
        }));
        for index in 0..*count {
            model_values.push(json!({
                "provider_id": provider,
                "model_id": format!("{provider}-m{index}:free"),
                "display_name": format!("{provider} {index}"),
                "context_window": 100000,
                "supports_tools": true
            }));
        }
    }
    json!({ "providers": provider_values, "models": model_values })
}

#[tokio::test(start_paused = true)]
async fn derived_chain_interleaves_three_providers_round_robin() {
    let a = start_mock().await;
    let catalog = free_providers_catalog(&a.base_url, &[("f1", 2), ("f2", 2), ("f3", 2)]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    let models = a.mock.models.lock().unwrap().clone();
    assert_eq!(
        models,
        vec![
            "paid-model",
            "f1-m0:free",
            "f2-m0:free",
            "f3-m0:free",
            "f1-m1:free",
            "f2-m1:free",
            "f3-m1:free",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn derived_chain_limit_is_eight_below_three_providers() {
    let a = start_mock().await;
    let catalog = free_providers_catalog(&a.base_url, &[("f1", 5), ("f2", 5)]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    let models = a.mock.models.lock().unwrap().clone();
    assert_eq!(models.len(), 9, "{models:?}");
    assert_eq!(
        models,
        vec![
            "paid-model",
            "f1-m0:free",
            "f2-m0:free",
            "f1-m1:free",
            "f2-m1:free",
            "f1-m2:free",
            "f2-m2:free",
            "f1-m3:free",
            "f2-m3:free",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn derived_chain_limit_extends_to_twelve_with_three_providers() {
    let a = start_mock().await;
    let catalog = free_providers_catalog(&a.base_url, &[("f1", 5), ("f2", 5), ("f3", 5)]);
    let fixture = build(catalog, None, Vec::new(), Duration::from_secs(1));
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    let models = a.mock.models.lock().unwrap().clone();
    assert_eq!(models.len(), 13, "{models:?}");
    assert_eq!(
        models,
        vec![
            "paid-model",
            "f1-m0:free",
            "f2-m0:free",
            "f3-m0:free",
            "f1-m1:free",
            "f2-m1:free",
            "f3-m1:free",
            "f1-m2:free",
            "f2-m2:free",
            "f3-m2:free",
            "f1-m3:free",
            "f2-m3:free",
            "f3-m3:free",
        ]
    );
}

fn flaky_single_catalog(base_url: &str, scenario: &str) -> Value {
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

fn fast_breaker_routing(cooldown_s: u64) -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: Vec::new(),
        breaker: BreakerSettings {
            failures: SafeU64::new(1),
            window_s: SafeU64::new(1),
            cooldown_s: SafeU64::new(cooldown_s),
        },
        policy: None,
    }
}

#[tokio::test(start_paused = true)]
async fn all_blocked_wait_recovers_when_cooldown_fits_the_policy() {
    let a = start_mock().await;
    let fixture = build_with_policy(
        flaky_single_catalog(&a.base_url, "flaky"),
        Some(fast_breaker_routing(1)),
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy {
            all_blocked_wait: Duration::from_secs(2),
            ..GatewayPolicy::default()
        },
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 1);

    let started = tokio::time::Instant::now();
    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(a.mock.request_count(), 2);
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "cuộc gọi phải chờ hết cooldown breaker: {:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn all_blocked_remaining_above_wait_returns_overloaded_retry_after() {
    let a = start_mock().await;
    let fixture = build_with_policy(
        flaky_single_catalog(&a.base_url, "flaky"),
        Some(fast_breaker_routing(10)),
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy {
            all_blocked_wait: Duration::from_secs(2),
            ..GatewayPolicy::default()
        },
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        matches!(error, Some(GatewayError::Overloaded { .. })),
        "{error:?}"
    );
    assert_eq!(a.mock.request_count(), 1);

    let started = tokio::time::Instant::now();
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    match error {
        Some(GatewayError::Overloaded {
            retry_after: Some(remaining),
        }) => assert!(
            remaining > Duration::from_secs(2) && remaining <= Duration::from_secs(10),
            "retry_after phải là cooldown còn lại: {remaining:?}"
        ),
        other => panic!("expected Overloaded with retry_after, got {other:?}"),
    }
    assert_eq!(a.mock.request_count(), 1);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn adaptive_pacing_does_not_delay_sequential_calls() {
    let a = start_mock().await;
    let fixture = build_with_policy(
        flaky_single_catalog(&a.base_url, "text-fast"),
        None,
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy::default(),
    );
    let started = std::time::Instant::now();
    let mut durations = Vec::with_capacity(20);
    for _ in 0..20 {
        let call_started = std::time::Instant::now();
        let (_, error) = collect(fixture.gateway.stream(
            request(model_ref("paid", "paid-model"), false),
            CancellationToken::new(),
        ))
        .await;
        assert!(error.is_none(), "{error:?}");
        durations.push(call_started.elapsed().as_secs_f64() * 1000.0);
    }
    durations.sort_by(|a, b| a.total_cmp(b));
    let p50 = durations[durations.len() / 2];
    let elapsed = started.elapsed();
    assert_eq!(a.mock.request_count(), 20);
    assert!(
        elapsed < Duration::from_millis(500),
        "20 call tuần tự không bị pacing cộng dồn: {elapsed:?}"
    );
    assert!(
        p50 < 5.0,
        "p50 call mock tuần tự phải < 5ms: p50={p50}ms, {durations:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn adaptive_pacing_spaces_concurrent_calls_to_the_same_provider() {
    let a = start_mock().await;
    let fixture = build_with_policy(
        flaky_single_catalog(&a.base_url, "slow-first-byte"),
        None,
        Vec::new(),
        Duration::from_secs(2),
        GatewayPolicy {
            adaptive_pacing: true,
            pacing_interval: Duration::from_millis(200),
            ..GatewayPolicy::default()
        },
    );
    let first = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ));
    let second = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ));
    let ((_, first_error), (_, second_error)) = tokio::join!(first, second);
    assert!(first_error.is_none(), "{first_error:?}");
    assert!(second_error.is_none(), "{second_error:?}");
    let times = a.mock.request_times();
    assert_eq!(times.len(), 2);
    let gap = times[1].saturating_duration_since(times[0]);
    assert!(
        gap >= Duration::from_millis(200),
        "call đồng thời phải được giãn cách >= 200ms: {gap:?}"
    );
}

fn one_failure_routing() -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: Vec::new(),
        breaker: BreakerSettings {
            failures: SafeU64::new(1),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(60),
        },
        policy: None,
    }
}

fn provider_text(id: &str, name: &str, base_url: &str) -> Provider {
    Provider {
        id: ProviderId::from(id),
        name: name.to_string(),
        protocol: Protocol::OpenaiChat,
        protocols: vec![Protocol::OpenaiChat],
        base_url: base_url.to_string(),
        auth: AuthKind::Bearer,
        include_usage: true,
        reasoning_replay: None,
    }
}

fn free_catalog_model(provider_id: &str, model_id: &str) -> CatalogModel {
    CatalogModel {
        kind: None,
        provider_id: ProviderId::from(provider_id),
        model_id: ModelId::from(model_id),
        display_name: model_id.to_string(),
        context_window: Some(100_000),
        max_output_tokens: None,
        supports_tools: true,
        supports_reasoning: false,
        protocol: None,
        price: None,
    }
}

#[tokio::test(start_paused = true)]
async fn derived_chain_reflects_upserted_provider_and_removal_immediately() {
    let failing = start_mock().await;
    let healthy = start_mock().await;
    let catalog = json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat",
              "base_url": format!("{}/chat/503", failing.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
              "context_window": 100000, "supports_tools": true,
              "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } }
        ]
    });
    let fixture = build_with_policy(
        catalog,
        Some(one_failure_routing()),
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy::default(),
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_some(), "paid 503 phải lỗi khi chưa có ứng viên");
    assert_eq!(failing.mock.request_count(), 1);

    let new_id = ProviderId::from("newprov");
    fixture
        .gateway
        .upsert_provider(provider_text(
            "newprov",
            "New",
            &format!("{}/chat/text", healthy.base_url),
        ))
        .expect("upsert provider");
    fixture.keys.insert(&new_id, "key");
    fixture
        .gateway
        .upsert_model(free_catalog_model("newprov", "new-free:free"))
        .expect("upsert model");

    let (events, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::Rerouted { to, .. } if to.provider_id.as_str() == "newprov"
        )),
        "{events:?}"
    );
    assert_eq!(healthy.mock.request_count(), 1);

    fixture
        .gateway
        .remove_provider(&new_id)
        .expect("remove provider");
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(
        error.is_some(),
        "sau khi xoá provider, chuỗi derived không được dùng model cũ"
    );
    assert_eq!(healthy.mock.request_count(), 1);
}

fn missing_key_catalog(failing_url: &str, vault_url: &str) -> Value {
    json!({
        "providers": [
            { "id": "paid", "name": "Paid", "protocol": "openai_chat",
              "base_url": format!("{failing_url}/chat/503"), "auth": "bearer" },
            { "id": "vault", "name": "Vault", "protocol": "openai_chat",
              "base_url": format!("{vault_url}/chat/text"), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "paid", "model_id": "paid-model", "display_name": "Paid",
              "context_window": 100000, "supports_tools": true,
              "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "vault", "model_id": "vault-free:free", "display_name": "Vault Free",
              "context_window": 100000, "supports_tools": true }
        ]
    })
}

#[tokio::test(start_paused = true)]
async fn derived_cache_rebuilds_after_key_added_and_quarantine_cleared() {
    let failing = start_mock().await;
    let vault = start_mock().await;
    let fixture = build_with_policy(
        missing_key_catalog(&failing.base_url, &vault.base_url),
        Some(one_failure_routing()),
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy::default(),
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_some(), "thiếu khóa vault thì không được suy ra");
    assert_eq!(vault.mock.request_count(), 0);

    let vault_id = ProviderId::from("vault");
    fixture.keys.insert(&vault_id, "key");
    fixture.gateway.clear_provider_quarantine(&vault_id);

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(vault.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn invalidate_catalog_cache_refreshes_derived_key_state() {
    let failing = start_mock().await;
    let vault = start_mock().await;
    let fixture = build_with_policy(
        missing_key_catalog(&failing.base_url, &vault.base_url),
        Some(one_failure_routing()),
        Vec::new(),
        Duration::from_secs(1),
        GatewayPolicy::default(),
    );
    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_some());
    assert_eq!(vault.mock.request_count(), 0);

    fixture.keys.insert(&ProviderId::from("vault"), "key");
    fixture.gateway.invalidate_catalog_cache();

    let (_, error) = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(vault.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn provider_inflight_limit_serializes_concurrent_calls() {
    let a = start_mock().await;
    let catalog = flaky_single_catalog(&a.base_url, "slow-first-byte");
    let fixture = build_with_policy(
        catalog,
        None,
        Vec::new(),
        Duration::from_secs(2),
        GatewayPolicy {
            adaptive_pacing: false,
            max_inflight_per_provider: 1,
            ..GatewayPolicy::default()
        },
    );
    let started = tokio::time::Instant::now();
    let first = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ));
    let second = collect(fixture.gateway.stream(
        request(model_ref("paid", "paid-model"), false),
        CancellationToken::new(),
    ));
    let ((_, first_error), (_, second_error)) = tokio::join!(first, second);
    assert!(first_error.is_none(), "{first_error:?}");
    assert!(second_error.is_none(), "{second_error:?}");
    assert_eq!(a.mock.request_count(), 2);
    // Mỗi cuộc gọi slow-first-byte mất ~160ms + 4*10ms; tuần tự phải >= 300ms.
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "semaphore phải giới hạn 1 in-flight: {:?}",
        started.elapsed()
    );
}
