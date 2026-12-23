//! Benchmark mock của gateway (P0): đo overhead đường gọi model và chi phí
//! suy chuỗi dự phòng từ catalog mà không gọi mạng ngoài. Đo cả `default_policy`
//! (pacing thông minh) và `unpaced` (tắt adaptive_pacing) cho configured_chain
//! và auto_derived.
//!
//! Chạy: `cargo run -q -p windagent-gateway --example gw_bench -- --models 12 --calls 200`
//! Tùy chọn: `--warmup <n>` (20), `--out <path.json>`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::credentials::CredentialSource;
use windagent_gateway::{
    CallMeta, Gateway, GatewayConfig, GatewayPolicy, MemoryCredentials, Message, ModelEvent,
    ModelRequest, NoopUsageSink, Part, Role, ToolChoice,
};
use windagent_gateway_api::{BreakerSettings, RoutingSettings};
use windagent_types::Profile;
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

const BENCH_PROVIDER: &str = "bench";

struct Options {
    models: usize,
    calls: usize,
    warmup: usize,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Options, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = Options {
        models: 12,
        calls: 200,
        warmup: 20,
        out: None,
    };
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        index += 1;
        let value = args
            .get(index)
            .ok_or_else(|| format!("thiếu giá trị cho {flag}"))?;
        index += 1;
        match flag {
            "--models" => {
                options.models = value
                    .parse::<usize>()
                    .map_err(|_| format!("--models không phải số: {value}"))?;
            }
            "--calls" => {
                options.calls = value
                    .parse::<usize>()
                    .map_err(|_| format!("--calls không phải số: {value}"))?;
            }
            "--warmup" => {
                options.warmup = value
                    .parse::<usize>()
                    .map_err(|_| format!("--warmup không phải số: {value}"))?;
            }
            "--out" => options.out = Some(PathBuf::from(value)),
            other => return Err(format!("tham số không hỗ trợ: {other}")),
        }
    }
    if options.models == 0 {
        return Err("--models phải >= 1".to_string());
    }
    if options.calls == 0 {
        return Err("--calls phải >= 1".to_string());
    }
    Ok(options)
}

#[derive(Debug, Serialize)]
struct Stats {
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    mean_ms: f64,
    calls_per_sec: f64,
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn percentile(sorted: &[f64], percent: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (sorted.len() as f64 * percent / 100.0).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn stats_from(mut durations_ms: Vec<f64>) -> Stats {
    durations_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let total_ms: f64 = durations_ms.iter().sum();
    let count = durations_ms.len();
    let mean_ms = if count == 0 {
        0.0
    } else {
        total_ms / count as f64
    };
    let calls_per_sec = if total_ms > 0.0 {
        count as f64 / (total_ms / 1000.0)
    } else {
        0.0
    };
    Stats {
        p50_ms: round3(percentile(&durations_ms, 50.0)),
        p95_ms: round3(percentile(&durations_ms, 95.0)),
        p99_ms: round3(percentile(&durations_ms, 99.0)),
        mean_ms: round3(mean_ms),
        calls_per_sec: round3(calls_per_sec),
    }
}

fn sse_line(value: &Value) -> String {
    format!("data: {value}\n\n")
}

fn mock_chat_body() -> String {
    [
        sse_line(&json!({
            "id": "chatcmpl-bench",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "OK"}, "finish_reason": null}]
        })),
        sse_line(&json!({
            "id": "chatcmpl-bench",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        sse_line(&json!({
            "id": "chatcmpl-bench",
            "object": "chat.completion.chunk",
            "choices": [],
            "usage": {"prompt_tokens": 5, "completion_tokens": 1, "total_tokens": 6}
        })),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat()
}

async fn mock_chat(State(requests): State<Arc<AtomicUsize>>) -> Response {
    requests.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(mock_chat_body()))
        .expect("dựng SSE mock")
}

async fn start_mock() -> Result<(String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>), String> {
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(Arc::clone(&requests));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("không bind được mock 127.0.0.1: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("không lấy được địa chỉ mock: {error}"))?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}/v1"), requests, handle))
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn write_catalog(
    work_dir: &Path,
    base_url: &str,
    models: usize,
) -> Result<(PathBuf, ModelRef), String> {
    let catalog_path = work_dir.join("models.user.json");
    let model_list: Vec<Value> = (0..models)
        .map(|i| {
            json!({
                "provider_id": BENCH_PROVIDER,
                "model_id": format!("bench-model-{i}:free"),
                "display_name": format!("Bench model {i}"),
                "context_window": 128_000,
                "supports_tools": true,
                "price": {"input_usd_per_mtok": "0", "output_usd_per_mtok": "0"}
            })
        })
        .collect();
    let catalog = json!({
        "providers": [{
            "id": BENCH_PROVIDER,
            "name": "Bench Mock",
            "protocol": "openai_chat",
            "base_url": base_url,
            "auth": "none"
        }],
        "models": model_list
    });
    std::fs::write(&catalog_path, catalog.to_string())
        .map_err(|error| format!("không ghi được {}: {error}", catalog_path.display()))?;
    let target = ModelRef {
        provider_id: ProviderId::from(BENCH_PROVIDER),
        model_id: ModelId::from("bench-model-0:free"),
    };
    Ok((catalog_path, target))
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

fn build_gateway(
    catalog_path: &Path,
    routing: RoutingSettings,
    policy: GatewayPolicy,
) -> Result<Gateway, String> {
    let credentials: Arc<dyn CredentialSource> = Arc::new(MemoryCredentials::new());
    Gateway::new(
        GatewayConfig::new(catalog_path.to_path_buf(), Profile::Dev)
            .with_allow_insecure_http(true)
            .with_routing(Some(routing))
            .with_policy(policy),
        credentials,
        Arc::new(NoopUsageSink),
    )
    .map_err(|error| format!("không khởi tạo được gateway: {error}"))
}

fn bench_request(model: ModelRef, index: usize) -> ModelRequest {
    ModelRequest {
        call_id: CallId::new(format!("bench-{}-{index}", std::process::id())),
        model,
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(16),
        temperature: Some(0.0),
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

async fn run_call(gateway: &Gateway, model: &ModelRef, index: usize) -> Result<f64, String> {
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let mut stream = Box::pin(gateway.stream_with_meta(
        bench_request(model.clone(), index),
        CallMeta::default(),
        cancel,
    ));
    let mut finished = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(ModelEvent::Finish { .. }) => finished = true,
            Ok(_) => {}
            Err(error) => return Err(format!("call {index} lỗi: {error}")),
        }
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    if !finished {
        return Err(format!("call {index} kết thúc mà không có Finish"));
    }
    Ok(elapsed_ms)
}

async fn measure(
    gateway: &Gateway,
    model: &ModelRef,
    calls: usize,
    warmup: usize,
) -> Result<Stats, String> {
    for index in 0..warmup {
        run_call(gateway, model, index).await?;
    }
    let mut durations = Vec::with_capacity(calls);
    for index in 0..calls {
        durations.push(run_call(gateway, model, warmup + index).await?);
    }
    Ok(stats_from(durations))
}

async fn measure_list(gateway: &Gateway) -> f64 {
    let samples = 50usize;
    let started = Instant::now();
    for _ in 0..samples {
        let entries = gateway.list();
        std::hint::black_box(entries);
    }
    round3(started.elapsed().as_secs_f64() * 1000.0 / samples as f64)
}

async fn run(options: &Options) -> Result<Value, String> {
    let (base_url, mock_requests, server) = start_mock().await?;
    let work_dir = std::env::temp_dir().join(format!(
        "windagent-gw-bench-{}-{}",
        std::process::id(),
        unix_nanos()
    ));
    std::fs::create_dir_all(&work_dir)
        .map_err(|error| format!("không tạo được {}: {error}", work_dir.display()))?;
    let result = async {
        let (catalog_path, target) = write_catalog(&work_dir, &base_url, options.models)?;

        let default_policy = GatewayPolicy::default();
        let unpaced_policy = GatewayPolicy {
            adaptive_pacing: false,
            ..GatewayPolicy::default()
        };

        let configured = build_gateway(
            &catalog_path,
            routing(vec![target.clone()]),
            default_policy.clone(),
        )?;
        let default_configured =
            measure(&configured, &target, options.calls, options.warmup).await?;
        let auto = build_gateway(&catalog_path, routing(Vec::new()), default_policy)?;
        let default_auto = measure(&auto, &target, options.calls, options.warmup).await?;
        let list_ms_avg = measure_list(&auto).await;

        let unpaced = build_gateway(
            &catalog_path,
            routing(vec![target.clone()]),
            unpaced_policy.clone(),
        )?;
        let unpaced_configured = measure(&unpaced, &target, options.calls, options.warmup).await?;
        let unpaced_auto_gateway =
            build_gateway(&catalog_path, routing(Vec::new()), unpaced_policy)?;
        let unpaced_auto = measure(
            &unpaced_auto_gateway,
            &target,
            options.calls,
            options.warmup,
        )
        .await?;

        Ok::<Value, String>(json!({
            "models": options.models,
            "calls": options.calls,
            "default_policy": {
                "configured_chain": default_configured,
                "auto_derived": default_auto,
            },
            "unpaced": {
                "configured_chain": unpaced_configured,
                "auto_derived": unpaced_auto,
            },
            "list_ms_avg": list_ms_avg,
            "mock_requests": mock_requests.load(Ordering::SeqCst),
        }))
    }
    .await;
    server.abort();
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

#[tokio::main]
async fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let output = match run(&options).await {
        Ok(output) => output,
        Err(message) => {
            eprintln!("bench lỗi: {message}");
            std::process::exit(1);
        }
    };
    let encoded = match serde_json::to_string_pretty(&output) {
        Ok(encoded) => encoded,
        Err(error) => {
            eprintln!("không mã hóa được JSON: {error}");
            std::process::exit(1);
        }
    };
    if let Some(path) = &options.out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(path, &encoded) {
            eprintln!("không ghi được {}: {error}", path.display());
            std::process::exit(1);
        }
    }
    println!("{encoded}");
}
