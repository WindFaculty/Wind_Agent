mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use common::TempDir;
use serde_json::json;
use windagent_gateway::{
    Gateway, GatewayConfig, MemoryCredentials, NoopUsageSink, OpenRouterPriceCache, Price,
    format_usd, usd_per_token_to_micros_per_mtok,
};
use windagent_protocol::v3::{ModelId, ProviderId};

#[derive(Clone, Default)]
struct PricingMockState {
    requests: Arc<AtomicUsize>,
    fail: Arc<AtomicBool>,
}

async fn start_pricing_mock(state: PricingMockState) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/api/v1/models",
            get(|State(state): State<PricingMockState>| async move {
                state.requests.fetch_add(1, Ordering::SeqCst);
                if state.fail.load(Ordering::SeqCst) {
                    return Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Body::from("upstream down"))
                        .unwrap();
                }
                let payload = json!({
                    "data": [
                        {
                            "id": "anthropic/claude-sonnet-4",
                            "pricing": { "prompt": "0.000003", "completion": "0.000015" }
                        },
                        {
                            "id": "openai/gpt-mini",
                            "pricing": { "prompt": "2.5e-7", "completion": "0.000001" }
                        },
                        {
                            "id": "openrouter/auto",
                            "pricing": { "prompt": "-1", "completion": "-1" }
                        },
                        {
                            "id": "recursive/flint-v1.1:free",
                            "pricing": { "prompt": "0", "completion": "0" }
                        }
                    ]
                });
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap()
            }),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/api/v1/models"), handle)
}

#[test]
fn converts_openrouter_per_token_strings_to_micros_per_mtok_without_drift() {
    assert_eq!(
        usd_per_token_to_micros_per_mtok("0.000003"),
        Some(3_000_000)
    );
    assert_eq!(
        usd_per_token_to_micros_per_mtok("0.000015"),
        Some(15_000_000)
    );
    assert_eq!(usd_per_token_to_micros_per_mtok("2.5e-7"), Some(250_000));
    assert_eq!(format_usd(250_000), "0.25");
    assert_eq!(usd_per_token_to_micros_per_mtok("0"), Some(0));
    assert_eq!(usd_per_token_to_micros_per_mtok("-1"), None);
    assert_eq!(usd_per_token_to_micros_per_mtok("invalid"), None);
}

#[tokio::test]
async fn openrouter_price_cache_fetches_once_per_24h_persists_and_preserves_cache_on_failure() {
    let state = PricingMockState::default();
    let (url, handle) = start_pricing_mock(state.clone()).await;
    let temp = TempDir::new();
    let cache_path = temp.path.join("cache").join("openrouter-prices.json");
    let client = reqwest::Client::new();

    let cache = OpenRouterPriceCache::load(Some(cache_path.clone()), url.clone());
    let t0 = 1_796_700_000_000u64;

    // First refresh fetches from mock server and writes cache file.
    assert!(cache.refresh_if_stale(&client, t0, false).await.unwrap());
    assert_eq!(state.requests.load(Ordering::SeqCst), 1);
    assert!(cache_path.is_file());
    assert_eq!(
        cache.get("anthropic/claude-sonnet-4"),
        Some(Price {
            input_micros_per_mtok: 3_000_000,
            output_micros_per_mtok: 15_000_000,
        })
    );
    assert_eq!(
        cache.get("openai/gpt-mini"),
        Some(Price {
            input_micros_per_mtok: 250_000,
            output_micros_per_mtok: 1_000_000,
        })
    );
    // Dynamic -1 pricing stays unknown.
    assert_eq!(cache.get("openrouter/auto"), None);

    // Reload from disk and call within 24 h -> must NOT fetch again.
    let reloaded = OpenRouterPriceCache::load(Some(cache_path.clone()), url.clone());
    let twelve_hours_later = t0 + 12 * 60 * 60 * 1000;
    assert!(
        !reloaded
            .refresh_if_stale(&client, twelve_hours_later, false)
            .await
            .unwrap()
    );
    assert_eq!(state.requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        reloaded.get("anthropic/claude-sonnet-4"),
        Some(Price {
            input_micros_per_mtok: 3_000_000,
            output_micros_per_mtok: 15_000_000,
        })
    );

    // After 24 h, failure must preserve previously cached prices.
    state.fail.store(true, Ordering::SeqCst);
    let twenty_five_hours_later = t0 + 25 * 60 * 60 * 1000;
    assert!(
        reloaded
            .refresh_if_stale(&client, twenty_five_hours_later, false)
            .await
            .is_err()
    );
    assert_eq!(state.requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        reloaded.get("anthropic/claude-sonnet-4"),
        Some(Price {
            input_micros_per_mtok: 3_000_000,
            output_micros_per_mtok: 15_000_000,
        })
    );

    handle.abort();
}

#[tokio::test]
async fn gateway_uses_openrouter_cache_and_keeps_nvidia_and_free_models_free() {
    let state = PricingMockState::default();
    let (url, handle) = start_pricing_mock(state).await;
    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    let cache_path = temp.path.join("cache").join("openrouter-prices.json");
    std::fs::create_dir_all(catalog_path.parent().unwrap()).unwrap();
    std::fs::write(
        &catalog_path,
        json!({
            "providers": [],
            "models": [{
                "provider_id": "openrouter",
                "model_id": "anthropic/claude-sonnet-4",
                "display_name": "Claude Sonnet 4",
                "context_window": 200000,
                "supports_tools": true
            }]
        })
        .to_string(),
    )
    .unwrap();

    let gateway = Gateway::new(
        GatewayConfig::new(catalog_path, windagent_protocol::Profile::Dev)
            .with_price_cache_path(cache_path)
            .with_openrouter_prices_url(url)
            .with_idle_timeout(Duration::from_secs(5)),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .unwrap();

    assert!(gateway.refresh_openrouter_prices(false).await.unwrap());
    let entries = gateway.list();

    let sonnet = entries
        .iter()
        .find(|entry| {
            entry.provider_id.as_str() == "openrouter"
                && entry.model_id.as_str() == "anthropic/claude-sonnet-4"
        })
        .expect("sonnet entry");
    assert!(!sonnet.free);
    assert_eq!(
        sonnet.price.as_ref().map(|price| (
            price.input_usd_per_mtok.as_str(),
            price.output_usd_per_mtok.as_str()
        )),
        Some(("3", "15"))
    );
    assert_eq!(
        gateway
            .model_cost_usd(
                &ProviderId::from("openrouter"),
                &ModelId::from("anthropic/claude-sonnet-4"),
                1_000_000,
                1_000_000
            )
            .as_deref(),
        Some("18")
    );

    // NVIDIA models stay free.
    let nvidia = entries
        .iter()
        .find(|entry| entry.provider_id.as_str() == "nvidia")
        .expect("nvidia entry");
    assert!(nvidia.free);
    assert_eq!(
        gateway
            .model_cost_usd(
                &ProviderId::from("nvidia"),
                &nvidia.model_id,
                500_000,
                200_000
            )
            .as_deref(),
        Some("0")
    );

    // ":free" models stay free.
    let free_or = entries
        .iter()
        .find(|entry| entry.model_id.as_str().ends_with(":free"))
        .expect("free openrouter entry");
    assert!(free_or.free);

    handle.abort();
}
