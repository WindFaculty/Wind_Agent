mod common;

use std::sync::Arc;

use common::{TempDir, start_mock};
use serde_json::json;
use windagent_gateway::{
    Gateway, GatewayConfig, MemoryCredentials, ModelCatalogEntry, NoopUsageSink, Provider,
};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_types::{ModelId, ProviderId};

fn build_gateway(catalog_path: std::path::PathBuf, keys: Arc<MemoryCredentials>) -> Gateway {
    Gateway::new(
        GatewayConfig::new(catalog_path, windagent_types::Profile::Dev),
        keys,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway")
}

fn entry<'a>(
    entries: &'a [ModelCatalogEntry],
    provider: &str,
    model: &str,
) -> &'a ModelCatalogEntry {
    entries
        .iter()
        .find(|entry| entry.provider_id.as_str() == provider && entry.model_id.as_str() == model)
        .unwrap_or_else(|| panic!("missing {provider}/{model} in {entries:?}"))
}

#[test]
fn user_catalog_overrides_static_entries_and_adds_custom_providers() {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({
            "providers": [{
                "id": "custom",
                "name": "Custom",
                "protocol": "openai_chat",
                "base_url": "http://127.0.0.1:1234/v1",
                "auth": "bearer"
            }],
            "models": [
                {
                    "provider_id": "nvidia",
                    "model_id": "minimaxai/minimax-m3.1-flash",
                    "display_name": "Overridden",
                    "context_window": 999,
                    "supports_tools": true,
                    "supports_reasoning": false
                },
                {
                    "provider_id": "custom",
                    "model_id": "local-model",
                    "display_name": "Local",
                    "supports_tools": false
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::new("nvidia"), "secret");
    let gateway = build_gateway(path, keys);
    let entries = gateway.list();

    let nvidia = entry(&entries, "nvidia", "minimaxai/minimax-m3.1-flash");
    assert_eq!(nvidia.display_name, "Overridden");
    assert_eq!(nvidia.context_window, Some(999));
    assert_eq!(nvidia.protocol, Protocol::OpenaiChat);
    assert!(nvidia.has_key);
    assert!(!nvidia.supports_reasoning);

    let static_model = entry(&entries, "openrouter", "recursive/flint-v1.1:free");
    assert_eq!(static_model.context_window, Some(262144));
    assert_eq!(static_model.max_output_tokens, Some(235929));
    assert!(!static_model.has_key);

    let custom = entry(&entries, "custom", "local-model");
    assert_eq!(custom.protocol, Protocol::OpenaiChat);
    assert_eq!(custom.context_window, None);
    assert!(!custom.supports_tools);
}

#[tokio::test]
async fn refresh_merges_ids_and_context_sizes_and_persists() {
    let server = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let provider_id = ProviderId::new("mock-refresh");
    std::fs::write(
        &path,
        json!({
            "providers": [{
                "id": provider_id.as_str(),
                "name": "Refresh Mock",
                "protocol": "openai_chat",
                "base_url": format!("{}/models/base", server.base_url),
                "auth": "bearer"
            }],
            "models": [{
                "provider_id": provider_id.as_str(),
                "model_id": "test-model",
                "display_name": "Before",
                "context_window": 1,
                "supports_tools": true
            }]
        })
        .to_string(),
    )
    .unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&provider_id, "key");
    let gateway = build_gateway(path.clone(), keys);
    let changed = gateway.refresh(&provider_id).await.expect("refresh");
    assert_eq!(changed, 2);

    let entries = gateway.list();
    let existing = entry(&entries, "mock-refresh", "test-model");
    assert_eq!(existing.context_window, Some(999_999));
    assert_eq!(existing.display_name, "Before");
    assert!(existing.supports_tools);
    let added = entry(&entries, "mock-refresh", "new-model");
    assert_eq!(added.context_window, Some(200_000));
    assert_eq!(added.max_output_tokens, Some(8_000));
    assert!(added.supports_tools);

    // The refresh is user-file state: a fresh gateway sees the same ids.
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&provider_id, "key");
    let reloaded = build_gateway(path, keys);
    let entries = reloaded.list();
    assert_eq!(
        entry(&entries, "mock-refresh", "new-model").context_window,
        Some(200_000)
    );
    assert_eq!(server.mock.request_count(), 1);
}

#[tokio::test]
async fn anthropic_refresh_reads_v1_models_and_leaves_context_unknown() {
    let server = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let provider_id = ProviderId::new("mock-anthropic");
    std::fs::write(
        &path,
        json!({
            "providers": [{
                "id": provider_id.as_str(),
                "name": "Anthropic Mock",
                "protocol": "anthropic_messages",
                "base_url": format!("{}/models-anthropic", server.base_url),
                "auth": "x-api-key"
            }],
            "models": []
        })
        .to_string(),
    )
    .unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&provider_id, "key");
    let gateway = build_gateway(path, keys);
    gateway.refresh(&provider_id).await.expect("refresh");
    let entries = gateway.list();
    let model = entry(&entries, "mock-anthropic", "claude-mock");
    assert_eq!(model.display_name, "Claude Mock");
    assert_eq!(model.context_window, None);
    assert_eq!(model.protocol, Protocol::AnthropicMessages);
}

#[test]
fn unknown_model_is_reported_as_a_provider_error_and_still_records_usage() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let usage = Arc::new(common::RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev),
        keys,
        usage.clone(),
    )
    .unwrap();
    let request = windagent_gateway::ModelRequest {
        call_id: windagent_types::CallId::new("unknown-call"),
        model: windagent_types::ModelRef {
            provider_id: ProviderId::new("nvidia"),
            model_id: ModelId::new("does-not-exist"),
        },
        system: String::new(),
        messages: Vec::new(),
        tools: Vec::new(),
        tool_choice: windagent_gateway::ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (events, error) = runtime.block_on(async {
        common::collect(gateway.stream(request, tokio_util::sync::CancellationToken::new())).await
    });
    assert!(events.is_empty());
    assert!(matches!(
        error,
        Some(windagent_gateway::GatewayError::Client { status: 404, .. })
    ));
    let records = usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].call_id.as_str(), "unknown-call");
    assert!(records[0].error.is_some());
}

#[test]
fn custom_provider_upsert_and_remove_are_persisted() {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let gateway = build_gateway(path.clone(), Arc::new(MemoryCredentials::new()));
    let provider_id = ProviderId::new("custom-upsert");
    let provider = Provider {
        id: provider_id.clone(),
        name: "First".into(),
        protocol: Protocol::OpenaiChat,
        protocols: vec![
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
        ],
        base_url: "http://127.0.0.1:1234/v1".into(),
        auth: AuthKind::Bearer,
        include_usage: true,
        reasoning_replay: None,
    };
    gateway.upsert_provider(provider).expect("upsert");
    let mut renamed = gateway
        .providers()
        .into_iter()
        .find(|provider| provider.id == provider_id)
        .expect("provider listed");
    assert_eq!(renamed.name, "First");
    renamed.name = "Second".into();
    renamed.reasoning_replay = Some(windagent_gateway::ReasoningReplay::ReasoningContent);
    gateway.upsert_provider(renamed).expect("update");

    let reloaded = build_gateway(path, Arc::new(MemoryCredentials::new()));
    let provider = reloaded
        .providers()
        .into_iter()
        .find(|provider| provider.id == provider_id)
        .expect("persisted provider");
    assert_eq!(provider.name, "Second");
    assert_eq!(
        provider.reasoning_replay,
        Some(windagent_gateway::ReasoningReplay::ReasoningContent)
    );
    assert_eq!(provider.base_url, "http://127.0.0.1:1234/v1");

    reloaded.remove_provider(&provider_id).expect("remove");
    let after = build_gateway(
        temp.path.join("catalog").join("models.user.json"),
        Arc::new(MemoryCredentials::new()),
    );
    assert!(
        after
            .providers()
            .iter()
            .all(|provider| provider.id != provider_id)
    );
}

#[tokio::test]
async fn refresh_parses_pricing_free_hints_and_capabilities_and_supports_auto_routing() {
    use axum::Router;
    use axum::http::{StatusCode, header};
    use axum::response::Response;
    use axum::routing::get;
    use windagent_gateway::AutoResolveInput;

    let app = Router::new().route(
        "/v1/models",
        get(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(
                    json!({
                        "data": [
                            {
                                "id": "priced-free",
                                "name": "Priced Zero",
                                "context_length": 131072,
                                "pricing": { "prompt": "0", "completion": "0" },
                                "supported_parameters": ["tools", "reasoning"]
                            },
                            {
                                "id": "priced-paid",
                                "name": "Priced Paid",
                                "context_window": 200000,
                                "max_output_tokens": 16384,
                                "pricing": { "prompt": "0.0000025", "completion": "0.00001" },
                                "capabilities": { "tools": false, "reasoning": true }
                            },
                            {
                                "id": "glm-5.3-flash-free",
                                "name": "GLM 5.3 Flash Free",
                                "context_length": 128000
                            },
                            {
                                "id": "glm-5.3-alias",
                                "name": "GLM 5.3 Flash Free"
                            },
                            {
                                "id": "paid-with-free-label",
                                "name": "Promo Free",
                                "pricing": { "prompt": "0.000001", "completion": "0.000002" }
                            },
                            {
                                "id": "text-embedding-3-large",
                                "name": "Embedding Large"
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap()
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let provider_id = ProviderId::new("kiraai");
    std::fs::write(
        &path,
        json!({
            "providers": [{
                "id": provider_id.as_str(),
                "name": "KiraAI",
                "protocol": "openai_chat",
                "base_url": format!("http://{addr}/v1"),
                "auth": "bearer"
            }],
            "models": []
        })
        .to_string(),
    )
    .unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&provider_id, "test-key");
    let gateway = build_gateway(path, keys);
    let merged = gateway.refresh(&provider_id).await.expect("refresh");
    assert_eq!(merged, 6);

    let entries = gateway.list();

    let priced_free = entry(&entries, "kiraai", "priced-free");
    assert!(priced_free.free);
    assert!(priced_free.supports_tools);
    assert!(priced_free.supports_reasoning);
    assert_eq!(
        priced_free.price.as_ref().map(|p| (
            p.input_usd_per_mtok.as_str(),
            p.output_usd_per_mtok.as_str()
        )),
        Some(("0", "0"))
    );

    let priced_paid = entry(&entries, "kiraai", "priced-paid");
    assert!(!priced_paid.free);
    assert!(!priced_paid.supports_tools);
    assert!(priced_paid.supports_reasoning);
    assert_eq!(priced_paid.max_output_tokens, Some(16_384));
    assert_eq!(
        priced_paid.price.as_ref().map(|p| (
            p.input_usd_per_mtok.as_str(),
            p.output_usd_per_mtok.as_str()
        )),
        Some(("2.5", "10"))
    );

    let glm_free = entry(&entries, "kiraai", "glm-5.3-flash-free");
    assert!(glm_free.free);
    assert!(glm_free.supports_tools);
    assert!(!glm_free.supports_reasoning);

    let alias_free = entry(&entries, "kiraai", "glm-5.3-alias");
    assert!(alias_free.free);
    assert!(alias_free.supports_tools);

    // Explicit non-zero price takes precedence over "Free" in display name.
    let paid_with_free_label = entry(&entries, "kiraai", "paid-with-free-label");
    assert!(!paid_with_free_label.free);
    assert_eq!(
        paid_with_free_label
            .price
            .as_ref()
            .map(|p| p.input_usd_per_mtok.as_str()),
        Some("1")
    );

    let embedding = entry(&entries, "kiraai", "text-embedding-3-large");
    assert!(!embedding.supports_tools);

    // Refreshed free chat models are immediately eligible for Auto Model with tools.
    gateway.configure_model_selection(&[], &[]);
    let resolved = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Sửa lỗi hàm tính tổng".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 1_000,
        })
        .await
        .expect("refreshed custom model should be auto-eligible with tools");
    assert_eq!(resolved.chosen.provider_id.as_str(), "kiraai");

    task.abort();
}
