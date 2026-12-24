//! Hồi quy hiệu năng/bộ nhớ: nhiều call mock xen kẽ lỗi/thành công và chuỗi
//! call tuần tự dài không làm phình snapshot chẩn đoán.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TempDir, collect, start_mock};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    Gateway, GatewayConfig, GatewayPolicy, MemoryCredentials, Message, ModelRequest, NoopUsageSink,
    Part, Role, ToolChoice,
};
use windagent_gateway_api::{BreakerSettings, RoutingSettings};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

fn catalog(base_url: &str, models: usize, paid: bool, scenario: &str) -> Value {
    let entries: Vec<Value> = (0..models)
        .map(|index| {
            if paid {
                json!({
                    "provider_id": "bench",
                    "model_id": format!("bench-model-{index}"),
                    "display_name": format!("Bench {index}"),
                    "context_window": 128_000,
                    "supports_tools": true,
                    "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" }
                })
            } else {
                json!({
                    "provider_id": "bench",
                    "model_id": format!("bench-model-{index}:free"),
                    "display_name": format!("Bench {index}"),
                    "context_window": 128_000,
                    "supports_tools": true
                })
            }
        })
        .collect();
    json!({
        "providers": [{
            "id": "bench",
            "name": "Bench",
            "protocol": "openai_chat",
            "base_url": format!("{base_url}/chat/{scenario}"),
            "auth": "bearer"
        }],
        "models": entries
    })
}

fn request(model: ModelRef, index: usize) -> ModelRequest {
    ModelRequest {
        call_id: CallId::new(format!("perf-{}-{index}", std::process::id())),
        model,
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(16),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

fn build_gateway(
    catalog_json: Value,
    routing: Option<RoutingSettings>,
    max_attempts: u32,
) -> (Gateway, TempDir) {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog_json.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("bench"), "key");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(max_attempts)
            .with_routing(routing)
            .with_policy(GatewayPolicy::default()),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    (gateway, temp)
}

#[tokio::test]
async fn interleaved_failures_and_successes_keep_snapshot_bounded() {
    let server = start_mock().await;
    let models = 100usize;
    let routing = RoutingSettings {
        free_first: true,
        fallback_chain: Vec::new(),
        breaker: BreakerSettings {
            failures: SafeU64::new(100_000),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(60),
        },
        policy: None,
    };
    let (gateway, _temp) = build_gateway(
        catalog(&server.base_url, models, true, "alt"),
        Some(routing),
        1,
    );
    for index in 0..1000 {
        let model = ModelRef {
            provider_id: ProviderId::from("bench"),
            model_id: ModelId::from(format!("bench-model-{}", index % models)),
        };
        let (_, error) =
            collect(gateway.stream(request(model, index), CancellationToken::new())).await;
        if index % 2 == 0 {
            assert!(error.is_some(), "lượt {index} phải lỗi 503");
        } else {
            assert!(error.is_none(), "lượt {index}: {error:?}");
        }
    }
    assert_eq!(server.mock.request_count(), 1000);
    let diagnostics = gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 1000);
    assert_eq!(diagnostics.counters.calls_ok, 500);
    assert_eq!(diagnostics.counters.calls_error, 500);
    assert!(
        diagnostics.models.len() <= models,
        "snapshot breaker không được phình: {}",
        diagnostics.models.len()
    );
    assert!(
        diagnostics.recent_events.len() <= 200,
        "recent_events phải bị giới hạn 200: {}",
        diagnostics.recent_events.len()
    );
    assert!(gateway.diagnostic_events().len() <= 200);
    let encoded = serde_json::to_string(&diagnostics).expect("serialize diagnostics");
    assert!(
        encoded.len() < 200_000,
        "snapshot chẩn đoán quá lớn: {} bytes",
        encoded.len()
    );
}

#[tokio::test]
async fn two_thousand_consecutive_calls_complete_with_bounded_snapshot() {
    let server = start_mock().await;
    let models = 600usize;
    let (gateway, _temp) = build_gateway(
        catalog(&server.base_url, models, false, "text-fast"),
        None,
        1,
    );
    for index in 0..2000 {
        let model = ModelRef {
            provider_id: ProviderId::from("bench"),
            model_id: ModelId::from(format!("bench-model-{}:free", index % models)),
        };
        let (_, error) =
            collect(gateway.stream(request(model, index), CancellationToken::new())).await;
        assert!(error.is_none(), "lượt {index}: {error:?}");
    }
    assert_eq!(server.mock.request_count(), 2000);
    let diagnostics = gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 2000);
    assert_eq!(diagnostics.counters.calls_ok, 2000);
    assert_eq!(diagnostics.counters.calls_error, 0);
    assert!(
        diagnostics.models.len() <= 512,
        "diagnostics().models phải có trần: {}",
        diagnostics.models.len()
    );
    assert!(diagnostics.recent_events.len() <= 200);
    assert!(gateway.diagnostic_events().len() <= 200);
}

#[tokio::test]
async fn ten_thousand_mock_calls_keep_memory_and_diagnostics_bounded() {
    use tokio::sync::Semaphore;

    let server = start_mock().await;
    let models = 600usize;
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        catalog(&server.base_url, models, false, "text-fast").to_string(),
    )
    .unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("bench"), "key");
    let gateway = Arc::new(
        Gateway::new(
            GatewayConfig::new(path, windagent_types::Profile::Dev)
                .with_idle_timeout(Duration::from_secs(5))
                .with_max_attempts(1)
                .with_policy(GatewayPolicy {
                    adaptive_pacing: false,
                    max_inflight_per_provider: 16,
                    ..GatewayPolicy::default()
                }),
            keys,
            Arc::new(NoopUsageSink),
        )
        .expect("gateway"),
    );

    let sem = Arc::new(Semaphore::new(16));
    let mut handles = Vec::with_capacity(10_000);
    for index in 0..10_000usize {
        let permit = Arc::clone(&sem).acquire_owned().await.unwrap();
        let gw = Arc::clone(&gateway);
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let model = ModelRef {
                provider_id: ProviderId::from("bench"),
                model_id: ModelId::from(format!("bench-model-{}:free", index % models)),
            };
            let (_, error) =
                collect(gw.stream(request(model, index), CancellationToken::new())).await;
            assert!(error.is_none(), "lượt {index}: {error:?}");
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }

    assert_eq!(server.mock.request_count(), 10_000);
    let diagnostics = gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 10_000);
    assert_eq!(diagnostics.counters.calls_ok, 10_000);
    assert_eq!(diagnostics.counters.calls_error, 0);
    assert!(diagnostics.models.len() <= 512);
    assert!(diagnostics.rate_limits.len() <= 512);
    assert!(diagnostics.recent_events.len() <= 50);
    assert!(gateway.diagnostic_events().len() <= 200);
}
