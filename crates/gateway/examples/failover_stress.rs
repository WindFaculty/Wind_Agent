//! Harness đo failover thật qua `windagent_gateway::Gateway` (P1).
//!
//! Chạy thử thật (do người điều phối cung cấp khóa qua `WA_KEY_<ID>`):
//! `cargo run -p windagent-gateway --example failover_stress -- --providers <path> --targets <path> --out <results.jsonl>`
//! Tự kiểm không mạng ngoài: thêm `--selftest-mock`.
//! Không bao giờ in khóa; chỉ in tên biến môi trường còn thiếu.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use windagent_gateway::credentials::CredentialSource;
use windagent_gateway::{
    CatalogModel, Gateway, GatewayConfig, GatewayError, Message, ModelEvent, ModelRequest, Part,
    Provider, RerouteCause, Role, ToolChoice, UsageRecord, UsageSink,
};
use windagent_protocol::Profile;
use windagent_protocol::redaction::redact_secrets;
use windagent_protocol::v3::{
    AuthKind, BreakerSettings, CallId, ErrorCode, ModelId, ModelPrice, ModelRef, Protocol,
    ProviderId, RoutingSettings, SafeU64,
};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Single,
    Chain,
    Auto,
}

impl Mode {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "single" => Ok(Self::Single),
            "chain" => Ok(Self::Chain),
            "auto" => Ok(Self::Auto),
            other => Err(format!(
                "mode không hợp lệ: {other} (chỉ single|chain|auto)"
            )),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Chain => "chain",
            Self::Auto => "auto",
        }
    }
}

struct Options {
    providers: PathBuf,
    targets: PathBuf,
    out: PathBuf,
    calls: usize,
    concurrency: usize,
    seed: u64,
    mode: Mode,
    chain_file: Option<PathBuf>,
    max_output: u32,
    call_timeout_s: u64,
    selftest_mock: bool,
}

struct RawOptions {
    providers: Option<PathBuf>,
    targets: Option<PathBuf>,
    out: Option<PathBuf>,
    calls: usize,
    concurrency: usize,
    seed: u64,
    mode: Mode,
    chain_file: Option<PathBuf>,
    max_output: u32,
    call_timeout_s: u64,
    selftest_mock: bool,
}

fn parse_args() -> Result<Options, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut raw = RawOptions {
        providers: None,
        targets: None,
        out: None,
        calls: 100,
        concurrency: 3,
        seed: 1,
        mode: Mode::Single,
        chain_file: None,
        max_output: 512,
        call_timeout_s: 180,
        selftest_mock: false,
    };
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        index += 1;
        if flag == "--selftest-mock" {
            raw.selftest_mock = true;
            continue;
        }
        let value = args
            .get(index)
            .ok_or_else(|| format!("thiếu giá trị cho {flag}"))?;
        index += 1;
        match flag {
            "--providers" => raw.providers = Some(PathBuf::from(value)),
            "--targets" => raw.targets = Some(PathBuf::from(value)),
            "--out" => raw.out = Some(PathBuf::from(value)),
            "--calls" => {
                raw.calls = value
                    .parse()
                    .map_err(|_| format!("--calls không phải số: {value}"))?;
            }
            "--concurrency" => {
                raw.concurrency = value
                    .parse::<usize>()
                    .map_err(|_| format!("--concurrency không phải số: {value}"))?
                    .max(1);
            }
            "--seed" => {
                raw.seed = value
                    .parse()
                    .map_err(|_| format!("--seed không phải số: {value}"))?;
            }
            "--mode" => raw.mode = Mode::parse(value)?,
            "--chain-file" => raw.chain_file = Some(PathBuf::from(value)),
            "--max-output" => {
                raw.max_output = value
                    .parse()
                    .map_err(|_| format!("--max-output không phải số: {value}"))?;
            }
            "--call-timeout-s" => {
                raw.call_timeout_s = value
                    .parse()
                    .map_err(|_| format!("--call-timeout-s không phải số: {value}"))?;
            }
            other => return Err(format!("tham số không hỗ trợ: {other}")),
        }
    }

    if raw.selftest_mock {
        return Ok(Options {
            providers: raw.providers.unwrap_or_default(),
            targets: raw.targets.unwrap_or_default(),
            out: raw.out.unwrap_or_default(),
            calls: raw.calls,
            concurrency: raw.concurrency,
            seed: raw.seed,
            mode: raw.mode,
            chain_file: raw.chain_file,
            max_output: raw.max_output,
            call_timeout_s: raw.call_timeout_s,
            selftest_mock: true,
        });
    }
    let providers = raw
        .providers
        .ok_or_else(|| "thiếu --providers <path>".to_string())?;
    let targets = raw
        .targets
        .ok_or_else(|| "thiếu --targets <path>".to_string())?;
    let out = raw
        .out
        .ok_or_else(|| "thiếu --out <results.jsonl>".to_string())?;
    Ok(Options {
        providers,
        targets,
        out,
        calls: raw.calls,
        concurrency: raw.concurrency,
        seed: raw.seed,
        mode: raw.mode,
        chain_file: raw.chain_file,
        max_output: raw.max_output,
        call_timeout_s: raw.call_timeout_s,
        selftest_mock: false,
    })
}

/// `WA_KEY_<ID>`: provider id viết hoa, `-` đổi thành `_`.
struct EnvCredentials;

impl EnvCredentials {
    fn var_name(provider: &ProviderId) -> String {
        let mut name = String::from("WA_KEY_");
        for ch in provider.as_str().chars() {
            if ch == '-' {
                name.push('_');
            } else {
                name.push(ch.to_ascii_uppercase());
            }
        }
        name
    }
}

impl CredentialSource for EnvCredentials {
    fn read(&self, provider: &ProviderId) -> Result<Option<Zeroizing<String>>, GatewayError> {
        let value = std::env::var(Self::var_name(provider))
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|raw| !raw.is_empty());
        Ok(value.map(Zeroizing::new))
    }

    fn exists(&self, provider: &ProviderId) -> bool {
        matches!(self.read(provider), Ok(Some(_)))
    }
}

#[derive(Debug, Deserialize)]
struct ProvidersInput {
    #[serde(default)]
    providers: Vec<ProviderInput>,
    #[serde(default)]
    models: Vec<ModelInput>,
}

#[derive(Debug, Deserialize)]
struct ProviderInput {
    id: String,
    name: String,
    protocol: Protocol,
    base_url: String,
    auth: AuthKind,
}

#[derive(Debug, Deserialize)]
struct ModelInput {
    provider: String,
    model: String,
    #[serde(default)]
    free: bool,
}

#[derive(Default)]
struct RecordingSink {
    records: Mutex<Vec<UsageRecord>>,
    attempt_records: Mutex<Vec<UsageRecord>>,
}

impl RecordingSink {
    fn finals(&self) -> Vec<UsageRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn attempts(&self) -> Vec<UsageRecord> {
        self.attempt_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl UsageSink for RecordingSink {
    fn record(&self, record: UsageRecord) {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }

    fn record_attempt(&self, record: UsageRecord) {
        self.attempt_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }
}

struct RunSpec {
    mode: Mode,
    providers_path: PathBuf,
    targets_path: PathBuf,
    chain_file: Option<PathBuf>,
    out_path: PathBuf,
    calls: usize,
    concurrency: usize,
    seed: u64,
    max_output: u32,
    call_timeout_s: u64,
}

struct RunOutput {
    lines: Vec<Value>,
    summary: Value,
}

/// Cấu hình gateway theo mode, gom một chỗ để sau này thêm mode mới (vd. `auto`).
fn configure(
    mode: Mode,
    catalog_path: PathBuf,
    chain: &[ModelRef],
) -> (GatewayConfig, Option<RoutingSettings>) {
    let base = GatewayConfig::new(catalog_path, Profile::Dev);
    match mode {
        Mode::Single => (base, None),
        Mode::Chain => {
            let routing = RoutingSettings {
                free_first: true,
                fallback_chain: chain.to_vec(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(60),
                },
                policy: None,
            };
            let config = base
                .with_retry_budget(Duration::from_secs(90))
                .with_retry_backoff(Duration::from_secs(2), Duration::from_secs(20));
            (config, Some(routing))
        }
        Mode::Auto => {
            let routing = RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(60),
                },
                policy: None,
            };
            // Mặc định runtime-host: 2 lần thử, không retry budget, chuỗi rỗng,
            // first-byte timeout 35 s.
            (
                base.with_max_attempts(2)
                    .with_first_byte_timeout(Duration::from_secs(35)),
                Some(routing),
            )
        }
    }
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn unique_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let dir =
        std::env::temp_dir().join(format!("{prefix}-{}-{}", std::process::id(), unix_nanos()));
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("không tạo được {}: {error}", dir.display()))?;
    Ok(dir)
}

fn load_providers(path: &Path) -> Result<ProvidersInput, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("không đọc được {}: {error}", path.display()))?;
    serde_json::from_str(&raw).map_err(|error| format!("{} không hợp lệ: {error}", path.display()))
}

/// Nạp danh sách `provider/model` từ `{targets:[...]}`, `{chain:[...]}` hoặc mảng JSON.
fn load_refs(path: &Path) -> Result<Vec<ModelRef>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("không đọc được {}: {error}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|error| format!("{} không hợp lệ: {error}", path.display()))?;
    let array = value.as_array().or_else(|| {
        value
            .get("targets")
            .or_else(|| value.get("chain"))
            .or_else(|| value.get("fallback_chain"))
            .and_then(Value::as_array)
    });
    let array = array.ok_or_else(|| {
        format!(
            "{} phải là mảng hoặc object có trường targets/chain",
            path.display()
        )
    })?;
    let mut refs = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        let provider = item
            .get("provider")
            .or_else(|| item.get("provider_id"))
            .and_then(Value::as_str);
        let model = item
            .get("model")
            .or_else(|| item.get("model_id"))
            .and_then(Value::as_str);
        let (Some(provider), Some(model)) = (provider, model) else {
            return Err(format!(
                "{} phần tử {index} thiếu provider/model",
                path.display()
            ));
        };
        refs.push(ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        });
    }
    Ok(refs)
}

fn register_catalog(gateway: &Gateway, providers: &ProvidersInput) -> Result<(), String> {
    let builtins: BTreeSet<String> = Provider::builtins()
        .into_iter()
        .map(|provider| provider.id.as_str().to_string())
        .collect();
    for input in &providers.providers {
        if builtins.contains(&input.id) {
            continue;
        }
        let provider = Provider {
            id: ProviderId::from(input.id.as_str()),
            name: input.name.clone(),
            protocol: input.protocol,
            protocols: Provider::normalize_protocols(input.protocol, &[]),
            base_url: input.base_url.clone(),
            auth: input.auth,
            include_usage: true,
            reasoning_replay: None,
        };
        gateway
            .upsert_provider(provider)
            .map_err(|error| format!("không thêm được provider {}: {error}", input.id))?;
    }
    for input in &providers.models {
        let provider_id = ProviderId::from(input.provider.as_str());
        let model_id = ModelId::from(input.model.as_str());
        let price = input.free.then(|| ModelPrice {
            input_usd_per_mtok: "0".to_string(),
            output_usd_per_mtok: "0".to_string(),
        });
        let model = CatalogModel {
            kind: None,
            provider_id,
            model_id,
            display_name: input.model.clone(),
            context_window: Some(128_000),
            max_output_tokens: Some(8192),
            supports_tools: true,
            supports_reasoning: false,
            protocol: None,
            price,
        };
        gateway.upsert_model(model).map_err(|error| {
            format!(
                "không thêm được model {}/{}: {error}",
                input.provider, input.model
            )
        })?;
    }
    Ok(())
}

fn validate_keys(
    gateway: &Gateway,
    credentials: &EnvCredentials,
    providers: &ProvidersInput,
    targets: &[ModelRef],
) -> Result<(), String> {
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for provider in &providers.providers {
        referenced.insert(provider.id.clone());
    }
    for model in &providers.models {
        referenced.insert(model.provider.clone());
    }
    for target in targets {
        referenced.insert(target.provider_id.as_str().to_string());
    }
    let auths: HashMap<String, AuthKind> = gateway
        .providers()
        .into_iter()
        .map(|provider| (provider.id.as_str().to_string(), provider.auth))
        .collect();
    let mut missing = Vec::new();
    for id in referenced {
        let Some(auth) = auths.get(&id) else {
            continue;
        };
        if *auth == AuthKind::None {
            continue;
        }
        let provider_id = ProviderId::from(id.as_str());
        if !credentials.exists(&provider_id) {
            missing.push(EnvCredentials::var_name(&provider_id));
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "thiếu khóa API, hãy đặt biến môi trường: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn shuffled(items: &[ModelRef], seed: u64) -> Vec<ModelRef> {
    let mut out = items.to_vec();
    let mut state = seed;
    for i in (1..out.len()).rev() {
        let limit = u64::try_from(i + 1).unwrap_or(u64::MAX);
        let j = usize::try_from(splitmix64(&mut state) % limit).unwrap_or(0);
        out.swap(i, j);
    }
    out
}

fn prompt_numbers(seed: u64, index: u64) -> (u32, u32) {
    let mut state = seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let a = 10 + u32::try_from(splitmix64(&mut state) % 90).unwrap_or(0);
    let b = 10 + u32::try_from(splitmix64(&mut state) % 90).unwrap_or(0);
    (a, b)
}

fn model_label(reference: &ModelRef) -> String {
    format!("{}/{}", reference.provider_id, reference.model_id)
}

fn reroute_cause(cause: RerouteCause) -> &'static str {
    match cause {
        RerouteCause::Failover => "failover",
        RerouteCause::BudgetDowngrade => "budget_downgrade",
        RerouteCause::QualityDowngrade => "quality_downgrade",
    }
}

fn gateway_error_class(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "auth",
        GatewayError::AccountQuota { .. } => "account_quota",
        GatewayError::RateLimited { .. } => "rate_limited",
        GatewayError::QuotaExceeded { .. } => "quota_exceeded",
        GatewayError::Overloaded { .. } => "overloaded",
        GatewayError::Server { .. } => "server",
        GatewayError::Client { .. } => "client",
        GatewayError::Timeout => "timeout",
        GatewayError::Network(_) => "network",
        GatewayError::Cancelled => "cancelled",
        GatewayError::BudgetExhausted { .. } => "budget_exhausted",
    }
}

fn error_code_label(code: &ErrorCode) -> String {
    match serde_json::to_value(code) {
        Ok(value) => {
            let base = value
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            match value.get("status").and_then(Value::as_u64) {
                Some(status) => format!("{base}:{status}"),
                None => base,
            }
        }
        Err(_) => code.as_str().to_string(),
    }
}

fn redact_truncate(raw: &str) -> String {
    let (clean, _) = redact_secrets(raw);
    clean.chars().take(200).collect()
}

#[derive(Debug, serde::Serialize)]
struct RerouteLine {
    from: String,
    to: String,
    cause: String,
}

#[derive(Debug, serde::Serialize)]
struct RetryLine {
    model: String,
    attempt: u32,
    reason: String,
}

#[derive(Debug, serde::Serialize)]
struct AttemptLine {
    model: String,
    error: Option<String>,
    detail: Option<String>,
}

struct CallResult {
    i: usize,
    call_id: String,
    requested: String,
    final_model: String,
    outcome: &'static str,
    correct: bool,
    text_len: usize,
    first_byte_ms: Option<u64>,
    total_ms: u64,
    reroutes: Vec<RerouteLine>,
    retries: Vec<RetryLine>,
    error: Option<String>,
    error_class: Option<&'static str>,
}

struct CompletedCall {
    result: CallResult,
    attempts: Vec<AttemptLine>,
}

#[allow(clippy::too_many_arguments)]
async fn run_call(
    gateway: Arc<Gateway>,
    i: usize,
    call_id: String,
    target: ModelRef,
    prompt: String,
    answer: u32,
    max_output: u32,
    call_timeout: Duration,
) -> CallResult {
    let started = Instant::now();
    let cancel = CancellationToken::new();
    let request = ModelRequest {
        call_id: CallId::new(call_id.clone()),
        model: target.clone(),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(prompt)],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(max_output),
        temperature: Some(0.0),
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let mut stream = Box::pin(Gateway::stream(gateway.as_ref(), request, cancel.clone()));
    let mut text = String::new();
    let mut has_text = false;
    let mut has_finish = false;
    let mut current = target.clone();
    let mut reroutes = Vec::new();
    let mut retries = Vec::new();
    let mut error: Option<GatewayError> = None;
    let mut local_first_byte: Option<u64> = None;

    let timed_out = tokio::time::timeout(call_timeout, async {
        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => {
                    if local_first_byte.is_none()
                        && !matches!(
                            event,
                            ModelEvent::Rerouted { .. } | ModelEvent::Retrying { .. }
                        )
                    {
                        local_first_byte =
                            Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                    }
                    match event {
                        ModelEvent::TextDelta(delta) => {
                            if !delta.is_empty() {
                                has_text = true;
                                text.push_str(&delta);
                            }
                        }
                        ModelEvent::Finish { .. } => has_finish = true,
                        ModelEvent::Rerouted { from, to, cause } => {
                            reroutes.push(RerouteLine {
                                from: model_label(&from),
                                to: model_label(&to),
                                cause: reroute_cause(cause).to_string(),
                            });
                            current = to;
                        }
                        ModelEvent::Retrying {
                            model,
                            attempt,
                            reason,
                            ..
                        } => retries.push(RetryLine {
                            model: model_label(&model),
                            attempt,
                            reason,
                        }),
                        ModelEvent::Started { .. }
                        | ModelEvent::ReasoningDelta { .. }
                        | ModelEvent::ToolCallStart { .. }
                        | ModelEvent::ToolCallArgsDelta { .. }
                        | ModelEvent::Usage(_) => {}
                    }
                }
                Err(failure) => {
                    error = Some(failure);
                    break;
                }
            }
        }
    })
    .await
    .is_err();

    if timed_out {
        cancel.cancel();
    }
    let total_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (outcome, error_text, error_class) = if timed_out {
        (
            "timeout",
            Some(format!("call timeout sau {} giây", call_timeout.as_secs())),
            Some("timeout"),
        )
    } else if let Some(failure) = error.as_ref() {
        let (clean, _) = redact_secrets(&failure.to_string());
        ("error", Some(clean), Some(gateway_error_class(failure)))
    } else if has_text && has_finish {
        ("ok", None, None)
    } else {
        ("empty", None, None)
    };
    CallResult {
        i,
        call_id,
        requested: model_label(&target),
        final_model: model_label(&current),
        outcome,
        correct: text.contains(&answer.to_string()),
        text_len: text.chars().count(),
        first_byte_ms: local_first_byte,
        total_ms,
        reroutes,
        retries,
        error: error_text,
        error_class,
    }
}

fn attempt_line(record: &UsageRecord) -> AttemptLine {
    AttemptLine {
        model: format!("{}/{}", record.provider_id, record.model_id),
        error: record.error.as_ref().map(error_code_label),
        detail: record.error_detail.as_ref().map(|raw| redact_truncate(raw)),
    }
}

async fn run_harness(spec: &RunSpec) -> Result<RunOutput, String> {
    let providers = load_providers(&spec.providers_path)?;
    let targets = load_refs(&spec.targets_path)?;
    if targets.is_empty() {
        return Err(format!(
            "{} không có target nào",
            spec.targets_path.display()
        ));
    }
    let chain = if spec.mode == Mode::Chain {
        match &spec.chain_file {
            Some(path) => load_refs(path)?,
            None => targets.clone(),
        }
    } else {
        Vec::new()
    };

    let work_dir = unique_temp_dir("windagent-gw-failover")?;
    let catalog_path = work_dir.join("models.user.json");
    let (config, routing) = configure(spec.mode, catalog_path, &chain);
    let sink = Arc::new(RecordingSink::default());
    let usage: Arc<dyn UsageSink> = sink.clone();
    let credentials = EnvCredentials;
    let gateway = Gateway::new(config.with_routing(routing), Arc::new(credentials), usage)
        .map_err(|error| format!("không khởi tạo được gateway: {error}"))?;
    register_catalog(&gateway, &providers)?;
    validate_keys(&gateway, &EnvCredentials, &providers, &targets)?;

    let gateway = Arc::new(gateway);
    let scheduled = shuffled(&targets, spec.seed);
    let semaphore = Arc::new(Semaphore::new(spec.concurrency.max(1)));
    let call_timeout = Duration::from_secs(spec.call_timeout_s.max(1));
    let run_id = format!("{}-{}", std::process::id(), unix_nanos());

    let mut handles = Vec::with_capacity(spec.calls);
    for i in 0..spec.calls {
        let target = scheduled[i % scheduled.len()].clone();
        let (a, b) = prompt_numbers(spec.seed, u64::try_from(i).unwrap_or(u64::MAX));
        let answer = a + b;
        let prompt = format!("Tính {a}+{b}. Chỉ trả lời bằng đúng một con số.");
        let call_id = format!("stress-{run_id}-{i}");
        let gateway = Arc::clone(&gateway);
        let semaphore = Arc::clone(&semaphore);
        let max_output = spec.max_output;
        handles.push(tokio::spawn(async move {
            let _permit = semaphore
                .acquire_owned()
                .await
                .map_err(|_| "semaphore đã đóng".to_string())?;
            Ok::<CallResult, String>(
                run_call(
                    gateway,
                    i,
                    call_id,
                    target,
                    prompt,
                    answer,
                    max_output,
                    call_timeout,
                )
                .await,
            )
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        let result = handle
            .await
            .map_err(|error| format!("tác vụ gọi model lỗi: {error}"))??;
        results.push(result);
    }
    results.sort_by_key(|result| result.i);

    let finals: HashMap<String, UsageRecord> = sink
        .finals()
        .into_iter()
        .map(|record| (record.call_id.as_str().to_string(), record))
        .collect();
    let mut attempts_by_call: HashMap<String, Vec<UsageRecord>> = HashMap::new();
    for record in sink.attempts() {
        let raw = record.call_id.as_str();
        let base = raw
            .split_once("#a")
            .map_or(raw, |(base, _)| base)
            .to_string();
        attempts_by_call.entry(base).or_default().push(record);
    }

    let mut completed = Vec::with_capacity(results.len());
    for mut result in results {
        let mut attempts = Vec::new();
        if let Some(records) = attempts_by_call.remove(&result.call_id) {
            attempts.extend(records.iter().map(attempt_line));
        }
        if let Some(record) = finals.get(&result.call_id) {
            if let Some(first_byte) = record.first_byte_ms {
                result.first_byte_ms = Some(first_byte);
            }
            attempts.push(attempt_line(record));
        }
        completed.push(CompletedCall { result, attempts });
    }

    let mut lines = Vec::with_capacity(completed.len());
    for call in &completed {
        let line = json!({
            "i": call.result.i,
            "requested": call.result.requested,
            "final": call.result.final_model,
            "outcome": call.result.outcome,
            "correct": call.result.correct,
            "text_len": call.result.text_len,
            "first_byte_ms": call.result.first_byte_ms,
            "total_ms": call.result.total_ms,
            "reroutes": call.result.reroutes,
            "retries": call.result.retries,
            "attempts": call.attempts,
            "error": call.result.error,
        });
        lines.push(line);
    }
    let summary = build_summary(spec.mode, &completed);

    write_outputs(&spec.out_path, &lines, &summary)?;
    Ok(RunOutput { lines, summary })
}

fn write_outputs(out_path: &Path, lines: &[Value], summary: &Value) -> Result<(), String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("không tạo được {}: {error}", parent.display()))?;
    }
    let mut jsonl = String::new();
    for line in lines {
        let encoded = serde_json::to_string(line)
            .map_err(|error| format!("không mã hóa được JSONL: {error}"))?;
        let _ = writeln!(jsonl, "{encoded}");
    }
    std::fs::write(out_path, jsonl)
        .map_err(|error| format!("không ghi được {}: {error}", out_path.display()))?;
    let summary_path = summary_path_for(out_path);
    let encoded = serde_json::to_string_pretty(summary)
        .map_err(|error| format!("không mã hóa được tóm tắt: {error}"))?;
    std::fs::write(&summary_path, encoded)
        .map_err(|error| format!("không ghi được {}: {error}", summary_path.display()))?;
    Ok(())
}

fn summary_path_for(out_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.summary.json", out_path.display()))
}

fn percentile(sorted: &[u64], percent: u32) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((sorted.len() as f64) * f64::from(percent) / 100.0).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn build_summary(mode: Mode, calls: &[CompletedCall]) -> Value {
    let total = calls.len();
    let total_f = total as f64;
    let rate = |count: usize| -> f64 {
        if total == 0 {
            0.0
        } else {
            count as f64 / total_f
        }
    };
    let mut outcomes: BTreeMap<String, usize> = ["ok", "empty", "error", "timeout"]
        .into_iter()
        .map(|key| (key.to_string(), 0))
        .collect();
    let mut final_errors: BTreeMap<String, usize> = BTreeMap::new();
    let mut attempt_errors: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_requested: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut by_final: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut latencies = Vec::with_capacity(total);
    let mut correct = 0usize;
    let mut rerouted_calls = 0usize;
    let mut retry_total = 0usize;

    for call in calls {
        let result = &call.result;
        *outcomes.entry(result.outcome.to_string()).or_default() += 1;
        if result.correct {
            correct += 1;
        }
        latencies.push(result.total_ms);
        if !result.reroutes.is_empty() {
            rerouted_calls += 1;
        }
        retry_total += result.retries.len();
        if let Some(class) = result.error_class {
            *final_errors.entry(class.to_string()).or_default() += 1;
        }
        for attempt in &call.attempts {
            if let Some(code) = &attempt.error {
                let key = format!("{}|{code}", attempt.model);
                *attempt_errors.entry(key).or_default() += 1;
            }
        }
        let requested = by_requested.entry(result.requested.clone()).or_default();
        requested.0 += 1;
        if result.outcome == "ok" {
            requested.1 += 1;
        }
        let served = by_final.entry(result.final_model.clone()).or_default();
        served.0 += 1;
        if result.outcome == "ok" {
            served.1 += 1;
        }
    }

    let ok_count = outcomes.get("ok").copied().unwrap_or(0);
    let empty_count = outcomes.get("empty").copied().unwrap_or(0);
    let error_count = outcomes.get("error").copied().unwrap_or(0);
    let timeout_count = outcomes.get("timeout").copied().unwrap_or(0);
    latencies.sort_unstable();

    let breakdown = |map: &BTreeMap<String, (usize, usize)>| -> Value {
        let mut object = serde_json::Map::new();
        for (model, (count, ok)) in map {
            let model_rate = if *count == 0 {
                0.0
            } else {
                *ok as f64 / *count as f64
            };
            object.insert(
                model.clone(),
                json!({
                    "calls": count,
                    "ok": ok,
                    "ok_rate": model_rate,
                }),
            );
        }
        Value::Object(object)
    };

    json!({
        "mode": mode.as_str(),
        "calls": total,
        "outcomes": {
            "ok": ok_count,
            "empty": empty_count,
            "error": error_count,
            "timeout": timeout_count,
        },
        "correct": correct,
        "rates": {
            "ok": rate(ok_count),
            "correct": rate(correct),
            "empty": rate(empty_count),
            "error": rate(error_count),
            "timeout": rate(timeout_count),
        },
        "total_ms": {
            "p50": percentile(&latencies, 50),
            "p95": percentile(&latencies, 95),
        },
        "final_error_classes": final_errors,
        "attempt_errors": attempt_errors,
        "calls_with_reroute": rerouted_calls,
        "total_retries": retry_total,
        "avg_retries": if total == 0 { 0.0 } else { retry_total as f64 / total_f },
        "ok_by_requested": breakdown(&by_requested),
        "ok_by_final": breakdown(&by_final),
    })
}

fn sse_line(value: &Value) -> String {
    format!("data: {value}\r\n\r\n")
}

fn sse_response(chunks: Vec<String>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(chunks.concat()))
        .expect("dựng SSE response")
}

fn mock_status(status: u16, retry_after: Option<u32>) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    let mut builder = Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(seconds) = retry_after {
        builder = builder.header(header::RETRY_AFTER, seconds.to_string());
    }
    builder
        .body(Body::from(format!(
            "{{\"error\":{{\"message\":\"mock {status}\"}}}}"
        )))
        .expect("dựng lỗi mock")
}

fn requested_sum(body: &Value) -> String {
    let text = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find_map(|message| message.get("content").and_then(Value::as_str))
        })
        .unwrap_or_default();
    let Some((_, rest)) = text.split_once("Tính ") else {
        return "0".to_string();
    };
    let expr = rest.split('.').next().unwrap_or(rest);
    let Some((left, right)) = expr.split_once('+') else {
        return "0".to_string();
    };
    match (left.trim().parse::<u32>(), right.trim().parse::<u32>()) {
        (Ok(a), Ok(b)) => (a + b).to_string(),
        _ => "0".to_string(),
    }
}

async fn mock_chat(body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if model.contains("bad400") {
        return mock_status(400, None);
    }
    if model.contains("bad429") {
        return mock_status(429, Some(5));
    }
    if model.contains("bad503") {
        return mock_status(503, None);
    }
    if model.contains("empty") {
        let chunks = vec![
            sse_line(&json!({
                "id": "chatcmpl-mock",
                "model": model,
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
            })),
            "data: [DONE]\r\n\r\n".to_string(),
        ];
        return sse_response(chunks);
    }
    let answer = requested_sum(&value);
    let chunks = vec![
        sse_line(&json!({
            "id": "chatcmpl-mock",
            "model": model,
            "choices": [{"index": 0, "delta": {"content": answer}, "finish_reason": null}]
        })),
        sse_line(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        sse_line(&json!({
            "choices": [],
            "usage": {"prompt_tokens": 8, "completion_tokens": 1, "total_tokens": 9}
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(chunks)
}

async fn start_selftest_mock() -> Result<(String, tokio::task::JoinHandle<()>), String> {
    let app = Router::new().route("/v1/chat/completions", post(mock_chat));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("không bind được mock 127.0.0.1: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("không lấy được địa chỉ mock: {error}"))?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}/v1"), handle))
}

fn validate_selftest_output(mode: Mode, out_path: &Path, output: &RunOutput) -> Result<(), String> {
    if output.lines.len() != 20 {
        return Err(format!(
            "selftest {}: cần 20 dòng kết quả, nhận {}",
            mode.as_str(),
            output.lines.len()
        ));
    }
    let raw = std::fs::read_to_string(out_path)
        .map_err(|error| format!("selftest không đọc được {}: {error}", out_path.display()))?;
    let file_lines: Vec<&str> = raw.lines().collect();
    if file_lines.len() != 20 {
        return Err(format!(
            "selftest {}: JSONL cần 20 dòng, nhận {}",
            mode.as_str(),
            file_lines.len()
        ));
    }
    let mut outcomes = BTreeSet::new();
    for (index, line) in file_lines.iter().enumerate() {
        let value: Value = serde_json::from_str(line).map_err(|error| {
            format!("selftest {} dòng {index} lỗi JSON: {error}", mode.as_str())
        })?;
        for key in [
            "i",
            "requested",
            "final",
            "outcome",
            "correct",
            "text_len",
            "first_byte_ms",
            "total_ms",
            "reroutes",
            "retries",
            "attempts",
            "error",
        ] {
            if value.get(key).is_none() {
                return Err(format!(
                    "selftest {} dòng {index} thiếu trường {key}",
                    mode.as_str()
                ));
            }
        }
        let outcome = value
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !matches!(outcome.as_str(), "ok" | "empty" | "error" | "timeout") {
            return Err(format!(
                "selftest {} dòng {index}: outcome lạ {outcome}",
                mode.as_str()
            ));
        }
        outcomes.insert(outcome);
    }
    let summary_path = summary_path_for(out_path);
    let summary_raw = std::fs::read_to_string(&summary_path).map_err(|error| {
        format!(
            "selftest không đọc được {}: {error}",
            summary_path.display()
        )
    })?;
    let summary: Value = serde_json::from_str(&summary_raw)
        .map_err(|error| format!("selftest tóm tắt không hợp lệ: {error}"))?;
    if summary.get("calls").and_then(Value::as_u64) != Some(20) {
        return Err(format!("selftest {}: tóm tắt calls khác 20", mode.as_str()));
    }
    if matches!(mode, Mode::Chain | Mode::Auto) {
        let reroutes = summary
            .get("calls_with_reroute")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if reroutes == 0 {
            return Err(format!(
                "selftest {}: không có cuộc gọi nào bị reroute",
                mode.as_str()
            ));
        }
        if output.lines.iter().all(|line| {
            line.get("reroutes")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        }) {
            return Err(format!(
                "selftest {}: JSONL không có reroute",
                mode.as_str()
            ));
        }
        let ok_from_mock = summary
            .get("ok_by_final")
            .and_then(Value::as_object)
            .is_some_and(|models| {
                ["mock-b/mock-ok", "mock-a/mock-ok"].iter().any(|key| {
                    models
                        .get(*key)
                        .and_then(|entry| entry.get("ok"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        > 0
                })
            });
        if !ok_from_mock {
            return Err(format!(
                "selftest {}: không có cuộc gọi ok từ mock-a/mock-ok hoặc mock-b/mock-ok",
                mode.as_str()
            ));
        }
    }
    Ok(())
}

async fn run_selftest() -> Result<(), String> {
    let (base_url, server) = start_selftest_mock().await?;
    let dir = unique_temp_dir("windagent-gw-failover-selftest")?;
    let providers_path = dir.join("providers.json");
    let targets_path = dir.join("targets.json");
    let providers_json = json!({
        "providers": [
            {"id": "mock-a", "name": "Mock A", "protocol": "openai_chat", "base_url": base_url, "auth": "none"},
            {"id": "mock-b", "name": "Mock B", "protocol": "openai_chat", "base_url": base_url, "auth": "none"},
        ],
        "models": [
            {"provider": "mock-a", "model": "mock-ok", "free": true},
            {"provider": "mock-a", "model": "mock-empty", "free": true},
            {"provider": "mock-a", "model": "mock-bad400", "free": true},
            {"provider": "mock-a", "model": "mock-bad503", "free": true},
            {"provider": "mock-a", "model": "mock-bad429", "free": true},
            {"provider": "mock-b", "model": "mock-ok", "free": true},
        ]
    });
    let targets_json = json!({
        "targets": [
            {"provider": "mock-a", "model": "mock-ok"},
            {"provider": "mock-b", "model": "mock-ok"},
            {"provider": "mock-a", "model": "mock-empty"},
            {"provider": "mock-a", "model": "mock-bad400"},
            {"provider": "mock-a", "model": "mock-bad503"},
            {"provider": "mock-a", "model": "mock-bad429"},
        ]
    });
    std::fs::write(&providers_path, providers_json.to_string())
        .map_err(|error| format!("không ghi được providers.json: {error}"))?;
    std::fs::write(&targets_path, targets_json.to_string())
        .map_err(|error| format!("không ghi được targets.json: {error}"))?;

    let mut summaries = Vec::new();
    for mode in [Mode::Single, Mode::Chain, Mode::Auto] {
        let out_path = dir.join(format!("results-{}.jsonl", mode.as_str()));
        let spec = RunSpec {
            mode,
            providers_path: providers_path.clone(),
            targets_path: targets_path.clone(),
            chain_file: None,
            out_path: out_path.clone(),
            calls: 20,
            concurrency: 4,
            seed: 1,
            max_output: 512,
            call_timeout_s: 4,
        };
        let output = run_harness(&spec).await?;
        validate_selftest_output(mode, &out_path, &output)?;
        summaries.push((mode, output.summary));
    }
    server.abort();

    for (mode, summary) in &summaries {
        println!("=== selftest mode={} ===", mode.as_str());
        let encoded = serde_json::to_string_pretty(summary)
            .map_err(|error| format!("không mã hóa được tóm tắt: {error}"))?;
        println!("{encoded}");
    }
    println!(
        "selftest ok: 20 cuộc gọi mỗi mode, JSONL + tóm tắt hợp lệ, chain/auto có reroute và cuộc gọi ok"
    );
    Ok(())
}

async fn run_real(options: Options) -> Result<(), String> {
    let spec = RunSpec {
        mode: options.mode,
        providers_path: options.providers,
        targets_path: options.targets,
        chain_file: options.chain_file,
        out_path: options.out,
        calls: options.calls,
        concurrency: options.concurrency,
        seed: options.seed,
        max_output: options.max_output,
        call_timeout_s: options.call_timeout_s,
    };
    let output = run_harness(&spec).await?;
    let encoded = serde_json::to_string_pretty(&output.summary)
        .map_err(|error| format!("không mã hóa được tóm tắt: {error}"))?;
    println!("{encoded}");
    Ok(())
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
    if options.selftest_mock {
        if let Err(message) = run_selftest().await {
            eprintln!("selftest thất bại: {message}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(message) = run_real(options).await {
        eprintln!("{message}");
        std::process::exit(2);
    }
}
