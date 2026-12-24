//! Local Ollama provider adapter, discovery, VRAM management, status and pull
//! (DES-G4-026, NFR-M2-005).
//!
//! Speaks Ollama's native endpoints (`/api/chat`, `/api/tags`, `/api/show`,
//! `/api/ps`, `/api/generate`, `/api/version`, `/api/pull`) and never touches
//! Credential Manager (`AuthKind::None`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::OllamaStatusResult;
use windagent_gateway_api::{GpuInfo, OllamaLoaded};
use windagent_redaction::redact_secrets;
use windagent_types::SafeU64;

use crate::adapters::{Flow, StreamTimeouts};
use crate::error::GatewayError;
use crate::providers::Provider;
use crate::types::{
    FinishReason, ImageSource, Message, ModelEvent, ModelRequest, Part, Role, ToolKindIr, ToolSpec,
    Usage,
};

/// Built-in provider id for local Ollama.
pub const OLLAMA_PROVIDER_ID: &str = "ollama";
/// Default loopback base URL for local Ollama.
pub const OLLAMA_DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";
/// Keep-alive duration for local chat and decision models (NFR-M2-005).
pub const OLLAMA_KEEP_ALIVE: &str = "10m";
/// Default cap on `options.num_ctx` for discovered Ollama models unless the
/// owner explicitly raised `context_window` in `models.user.json`.
pub const OLLAMA_DEFAULT_NUM_CTX_CAP: u64 = 32_768;
/// Discovery cache TTL for `/api/tags` + `/api/show`.
pub const OLLAMA_DISCOVERY_TTL: Duration = Duration::from_secs(30);
/// Default Ollama decision classifier model (DES-G4-028, DES-G4-029).
pub const DEFAULT_CLASSIFIER_MODEL: &str = "tev1:4b-q4_K_M";
/// Default Ollama decision model for the browser sub-agent (DES-G4-055).
pub const DEFAULT_BROWSER_DECISION_MODEL: &str = "nimble:9b-q4_K_M";
/// Built-in decision model names/prefixes subject to the 8 GB VRAM rule.
pub const KNOWN_DECISION_MODELS: &[&str] = &["tev1:4b-q4_K_M", "nimble:9b-q4_K_M"];

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const GPU_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Discovered local Ollama model metadata from `/api/tags` + `/api/show`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaModelInfo {
    pub name: String,
    pub context_length: Option<u64>,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub supports_thinking: bool,
    pub vram_mib: Option<u64>,
    /// Capabilities named by `/api/show` (such as `completion`, `embedding`).
    pub capabilities: Vec<String>,
}

/// Progress update emitted for each NDJSON frame of `POST /api/pull`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaPullProgress {
    pub model: String,
    pub completed: u64,
    pub total: u64,
    pub status: String,
}

/// 30-second in-memory discovery cache for local Ollama models.
#[derive(Debug)]
pub struct OllamaDiscoveryCache {
    ttl: Duration,
    state: RwLock<DiscoveryState>,
}

#[derive(Debug, Default)]
struct DiscoveryState {
    fetched_at: Option<Instant>,
    models: Vec<OllamaModelInfo>,
}

impl Default for OllamaDiscoveryCache {
    fn default() -> Self {
        Self::new(OLLAMA_DISCOVERY_TTL)
    }
}

impl OllamaDiscoveryCache {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            state: RwLock::new(DiscoveryState::default()),
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<OllamaModelInfo> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .models
            .clone()
    }

    #[must_use]
    pub fn is_fresh(&self, now: Instant) -> bool {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .fetched_at
            .is_some_and(|fetched| now.saturating_duration_since(fetched) < self.ttl)
    }

    pub fn update(&self, models: Vec<OllamaModelInfo>, now: Instant) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.models = models;
        state.fetched_at = Some(now);
    }

    pub fn invalidate(&self) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.fetched_at = None;
    }
}

/// Computes `options.num_ctx` from the catalog context window: capped at 32,768
/// unless the owner explicitly raised it.
#[must_use]
pub fn effective_num_ctx(context_window: Option<u64>, owner_raised: bool) -> u64 {
    match context_window {
        Some(window) if owner_raised => window.max(1),
        Some(window) => window.clamp(1, OLLAMA_DEFAULT_NUM_CTX_CAP),
        None => OLLAMA_DEFAULT_NUM_CTX_CAP,
    }
}

/// Compares two Ollama model identifiers, treating an omitted tag as `:latest`.
#[must_use]
pub fn same_ollama_model(left: &str, right: &str) -> bool {
    let left = normalize_model_tag(left);
    let right = normalize_model_tag(right);
    left.eq_ignore_ascii_case(&right)
}

fn normalize_model_tag(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:latest")
    }
}

/// True when `model` is a known decision model subject to the single-resident
/// VRAM rule (NFR-M2-005).
#[must_use]
pub fn is_decision_model_name(model: &str, extra_known: &HashSet<String>) -> bool {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return false;
    }
    if KNOWN_DECISION_MODELS
        .iter()
        .any(|known| same_ollama_model(trimmed, known))
    {
        return true;
    }
    if extra_known
        .iter()
        .any(|known| same_ollama_model(trimmed, known))
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "tev1"
        || lower.starts_with("tev1:")
        || lower == "nimble"
        || lower.starts_with("nimble:")
}

/// Native `POST /api/chat` streaming adapter.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream(
    client: &Client,
    provider: &Provider,
    request: &ModelRequest,
    num_ctx: u64,
    timeouts: StreamTimeouts,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let url = provider.ollama_chat_url();
    let body = request_body(request, num_ctx);
    let first_byte_deadline = tokio::time::Instant::now() + timeouts.first_byte;
    let response = send_ollama_until(
        client.post(url).json(&body),
        first_byte_deadline,
        timeouts.idle,
        cancel,
    )
    .await?;
    let first_byte_deadline = timeouts.body_deadline(first_byte_deadline);
    let mut state = OllamaChatState::default();
    let mut on_line = |line: &str| -> Result<Flow, GatewayError> {
        let value: Value = serde_json::from_str(line).map_err(|error| {
            GatewayError::Network(format!("invalid Ollama stream payload: {error}"))
        })?;
        state.dispatch(&value, &mut *emit)
    };
    drive_ndjson(
        response,
        first_byte_deadline,
        timeouts.idle,
        cancel,
        &mut on_line,
    )
    .await?;
    if !state.finish_emitted {
        emit(ModelEvent::Finish {
            reason: if state.saw_tool_calls {
                FinishReason::ToolCalls
            } else {
                FinishReason::Other
            },
        });
    }
    Ok(())
}

/// Builds the native Ollama `/api/chat` JSON request payload.
#[must_use]
pub fn request_body(request: &ModelRequest, num_ctx: u64) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model.model_id.as_str()));
    let mut messages = Vec::new();
    if !request.system.is_empty() {
        messages.push(json!({"role": "system", "content": request.system}));
    }
    let mut tool_names: HashMap<String, String> = HashMap::new();
    for message in &request.messages {
        push_message(&mut messages, message, &mut tool_names);
    }
    body.insert("messages".into(), Value::Array(messages));
    body.insert("stream".into(), Value::Bool(true));
    body.insert("keep_alive".into(), json!(OLLAMA_KEEP_ALIVE));

    if !request.tools.is_empty() {
        body.insert("tools".into(), encode_tools(&request.tools));
    }

    let mut options = Map::new();
    options.insert("num_ctx".into(), json!(num_ctx));
    if let Some(temperature) = request.temperature {
        options.insert("temperature".into(), json!(temperature));
    }
    if let Some(max_tokens) = request.max_output_tokens {
        options.insert("num_predict".into(), json!(max_tokens));
    }
    if !request.stop.is_empty() {
        options.insert("stop".into(), json!(request.stop));
    }
    body.insert("options".into(), Value::Object(options));

    if request.reasoning_effort.is_some() {
        body.insert("think".into(), Value::Bool(true));
    }
    Value::Object(body)
}

fn push_message(
    messages: &mut Vec<Value>,
    message: &Message,
    tool_names: &mut HashMap<String, String>,
) {
    match message.role {
        Role::User => {
            let text = joined_text(message);
            let images = collect_images(message);
            let mut entry = Map::new();
            entry.insert("role".into(), json!("user"));
            entry.insert("content".into(), json!(text));
            if !images.is_empty() {
                entry.insert("images".into(), json!(images));
            }
            messages.push(Value::Object(entry));
        }
        Role::Assistant => {
            let mut entry = Map::new();
            entry.insert("role".into(), json!("assistant"));
            let text = joined_text(message);
            let thinking = joined_reasoning(message);
            let calls: Vec<Value> = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::ToolCall {
                        id,
                        name,
                        arguments_json,
                    } => {
                        if !id.is_empty() && !name.is_empty() {
                            tool_names.insert(id.clone(), name.clone());
                        }
                        let arguments = parse_tool_arguments_object(arguments_json);
                        let mut call = Map::new();
                        if !id.is_empty() {
                            call.insert("id".into(), json!(id));
                        }
                        call.insert("type".into(), json!("function"));
                        call.insert(
                            "function".into(),
                            json!({
                                "name": name,
                                "arguments": arguments,
                            }),
                        );
                        Some(Value::Object(call))
                    }
                    _ => None,
                })
                .collect();
            entry.insert("content".into(), json!(text));
            if !thinking.is_empty() {
                entry.insert("thinking".into(), json!(thinking));
            }
            if !calls.is_empty() {
                entry.insert("tool_calls".into(), Value::Array(calls));
            }
            messages.push(Value::Object(entry));
        }
        Role::Tool => {
            for part in &message.parts {
                if let Part::ToolResult {
                    tool_call_id,
                    content,
                    ..
                } = part
                {
                    let mut entry = Map::new();
                    entry.insert("role".into(), json!("tool"));
                    entry.insert("content".into(), json!(content));
                    if !tool_call_id.is_empty() {
                        entry.insert("tool_call_id".into(), json!(tool_call_id));
                        if let Some(name) = tool_names.get(tool_call_id) {
                            entry.insert("tool_name".into(), json!(name));
                        }
                    }
                    messages.push(Value::Object(entry));
                }
            }
        }
    }
}

fn joined_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn joined_reasoning(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Reasoning { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn collect_images(message: &Message) -> Vec<String> {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Image { source, .. } => match source {
                ImageSource::Base64(data) => Some(strip_data_url_prefix(data).to_string()),
                ImageSource::Url(url) => url
                    .strip_prefix("data:")
                    .and_then(|rest| rest.split_once(";base64,"))
                    .map(|(_, b64)| b64.to_string()),
            },
            _ => None,
        })
        .filter(|image| !image.is_empty())
        .collect()
}

fn strip_data_url_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix("data:")
        && let Some((_, b64)) = rest.split_once(";base64,")
    {
        return b64;
    }
    raw
}

fn parse_tool_arguments_object(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(other) => json!({ "input": other }),
        Err(_) => json!({ "raw": trimmed }),
    }
}

fn encode_tools(tools: &[ToolSpec]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| match &tool.kind {
                ToolKindIr::Function => json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    },
                }),
                ToolKindIr::Custom { format } => {
                    crate::translate::apply_patch::custom_tool_as_function(tool, format.clone())
                }
            })
            .collect(),
    )
}

#[derive(Default)]
struct OllamaChatState {
    started: bool,
    finish_emitted: bool,
    saw_tool_calls: bool,
    next_tool_index: u32,
}

impl OllamaChatState {
    fn dispatch(
        &mut self,
        value: &Value,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<Flow, GatewayError> {
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            let message = match error {
                Value::String(text) => text.clone(),
                Value::Object(map) => map
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| error.to_string()),
                other => other.to_string(),
            };
            if is_loading_text(&message) {
                return Err(GatewayError::Overloaded { retry_after: None });
            }
            return Err(GatewayError::Server { status: 0 });
        }

        if !self.started {
            let model = value.get("model").and_then(Value::as_str);
            emit(ModelEvent::Started {
                provider_request_id: None,
                model_actual: model.map(str::to_string),
            });
            self.started = true;
        }

        if let Some(message) = value.get("message").and_then(Value::as_object) {
            if let Some(thinking) = message.get("thinking").and_then(Value::as_str)
                && !thinking.is_empty()
            {
                emit(ModelEvent::ReasoningDelta {
                    text: thinking.to_string(),
                    signature: None,
                });
            }
            if let Some(content) = message.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                emit(ModelEvent::TextDelta(content.to_string()));
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let Some(function) = call.get("function").and_then(Value::as_object) else {
                        continue;
                    };
                    let name = function
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let arguments = match function.get("arguments") {
                        Some(Value::String(text)) => text.clone(),
                        Some(other) => other.to_string(),
                        None => "{}".to_string(),
                    };
                    let index = self.next_tool_index;
                    self.next_tool_index = self.next_tool_index.saturating_add(1);
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("ollama-call-{index}"));
                    self.saw_tool_calls = true;
                    emit(ModelEvent::ToolCallStart { index, id, name });
                    emit(ModelEvent::ToolCallArgsDelta {
                        index,
                        delta: arguments,
                    });
                }
            }
        }

        if value.get("done").and_then(Value::as_bool) == Some(true) {
            let prompt_tokens = value.get("prompt_eval_count").and_then(Value::as_u64);
            let eval_tokens = value.get("eval_count").and_then(Value::as_u64);
            if prompt_tokens.is_some() || eval_tokens.is_some() {
                emit(ModelEvent::Usage(Usage {
                    input: prompt_tokens.unwrap_or(0),
                    output: eval_tokens.unwrap_or(0),
                    reasoning: None,
                    cache_read: None,
                    cache_write: None,
                }));
            }
            if !self.finish_emitted {
                let reason = if self.saw_tool_calls {
                    FinishReason::ToolCalls
                } else {
                    match value.get("done_reason").and_then(Value::as_str) {
                        Some("stop") | None => FinishReason::Stop,
                        Some("length") => FinishReason::Length,
                        Some("tool_calls") => FinishReason::ToolCalls,
                        Some(_) => FinishReason::Other,
                    }
                };
                emit(ModelEvent::Finish { reason });
                self.finish_emitted = true;
            }
            return Ok(Flow::Done);
        }

        Ok(Flow::Continue)
    }
}

/// Discovers installed Ollama models via `GET /api/tags` + `POST /api/show`.
pub async fn discover_models(
    client: &Client,
    base_url: &str,
) -> Result<Vec<OllamaModelInfo>, GatewayError> {
    let base = base_url.trim_end_matches('/');
    let cancel = CancellationToken::new();
    let response = send_ollama(
        client.get(format!("{base}/api/tags")),
        DISCOVERY_TIMEOUT,
        &cancel,
    )
    .await?;
    let body = tokio::time::timeout(DISCOVERY_TIMEOUT, response.bytes())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(ollama_reqwest_error)?;
    let tags: TagsResponse = serde_json::from_slice(&body)
        .map_err(|error| GatewayError::Network(format!("invalid Ollama /api/tags: {error}")))?;

    let mut discovered = Vec::with_capacity(tags.models.len());
    for entry in tags.models {
        let name = if !entry.name.trim().is_empty() {
            entry.name.trim().to_string()
        } else {
            entry.model.trim().to_string()
        };
        if name.is_empty() {
            continue;
        }
        let vram_mib = entry.size.filter(|size| *size > 0).map(bytes_to_mib);
        let details = fetch_show(client, base, &name).await.unwrap_or_default();
        discovered.push(OllamaModelInfo {
            name,
            context_length: details.context_length,
            supports_tools: details.supports_tools,
            supports_vision: details.supports_vision,
            supports_thinking: details.supports_thinking,
            vram_mib,
            capabilities: details.capabilities,
        });
    }
    Ok(discovered)
}

#[derive(Debug, Default)]
struct ShowDetails {
    context_length: Option<u64>,
    supports_tools: bool,
    supports_vision: bool,
    supports_thinking: bool,
    capabilities: Vec<String>,
}

async fn fetch_show(client: &Client, base: &str, model: &str) -> Option<ShowDetails> {
    let response = tokio::time::timeout(
        DISCOVERY_TIMEOUT,
        client
            .post(format!("{base}/api/show"))
            .json(&json!({ "model": model }))
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let value: Value = tokio::time::timeout(DISCOVERY_TIMEOUT, response.json())
        .await
        .ok()?
        .ok()?;
    Some(parse_show_details(&value))
}

fn parse_show_details(value: &Value) -> ShowDetails {
    let mut details = ShowDetails::default();
    if let Some(capabilities) = value.get("capabilities").and_then(Value::as_array) {
        for capability in capabilities.iter().filter_map(Value::as_str) {
            if !capability.trim().is_empty() {
                details.capabilities.push(capability.to_string());
            }
            if capability.eq_ignore_ascii_case("tools") {
                details.supports_tools = true;
            } else if capability.eq_ignore_ascii_case("vision") {
                details.supports_vision = true;
            } else if capability.eq_ignore_ascii_case("thinking") {
                details.supports_thinking = true;
            }
        }
    }
    if let Some(info) = value.get("model_info").and_then(Value::as_object) {
        if let Some(arch) = info.get("general.architecture").and_then(Value::as_str) {
            let key = format!("{arch}.context_length");
            details.context_length = info.get(&key).and_then(json_u64);
        }
        if details.context_length.is_none() {
            details.context_length = info.iter().find_map(|(key, val)| {
                key.ends_with(".context_length")
                    .then(|| json_u64(val))
                    .flatten()
            });
        }
    }
    details
}

fn json_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value.as_f64().and_then(|number| {
            (number.is_finite() && number >= 0.0 && number.fract() == 0.0).then_some(number as u64)
        })
    })
}

/// Queries `GET /api/ps` for currently resident Ollama models.
pub async fn list_running(
    client: &Client,
    base_url: &str,
    timeout: Duration,
) -> Result<Vec<OllamaLoaded>, GatewayError> {
    let url = format!("{}/api/ps", base_url.trim_end_matches('/'));
    let cancel = CancellationToken::new();
    let response = send_ollama(client.get(url), timeout, &cancel).await?;
    let body = tokio::time::timeout(timeout, response.bytes())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(ollama_reqwest_error)?;
    let parsed: PsResponse = serde_json::from_slice(&body)
        .map_err(|error| GatewayError::Network(format!("invalid Ollama /api/ps: {error}")))?;
    let loaded = parsed
        .models
        .into_iter()
        .filter_map(|entry| {
            let model = if !entry.model.trim().is_empty() {
                entry.model.trim().to_string()
            } else {
                entry.name.trim().to_string()
            };
            if model.is_empty() {
                return None;
            }
            let size_vram_mib = entry.size_vram.map(bytes_to_mib).unwrap_or(0);
            let until_ms = entry
                .expires_at
                .as_deref()
                .and_then(parse_rfc3339_ms)
                .map(SafeU64::saturating);
            Some(OllamaLoaded {
                model,
                size_vram_mib: SafeU64::saturating(size_vram_mib),
                until_ms,
            })
        })
        .collect();
    Ok(loaded)
}

/// Checks whether `model` is currently resident in Ollama (`/api/ps`).
pub async fn is_model_loaded(
    client: &Client,
    base_url: &str,
    model: &str,
    timeout: Duration,
) -> Result<bool, GatewayError> {
    let running = list_running(client, base_url, timeout).await?;
    Ok(running
        .iter()
        .any(|loaded| same_ollama_model(&loaded.model, model)))
}

/// Unloads one resident Ollama model (`POST /api/generate {model, keep_alive: 0}`).
pub async fn unload_model(
    client: &Client,
    base_url: &str,
    model: &str,
) -> Result<(), GatewayError> {
    let url = format!("{}/api/generate", base_url.trim_end_matches('/'));
    let cancel = CancellationToken::new();
    let response = send_ollama(
        client
            .post(url)
            .json(&json!({ "model": model, "keep_alive": 0 })),
        CONTROL_TIMEOUT,
        &cancel,
    )
    .await?;
    let _ = tokio::time::timeout(CONTROL_TIMEOUT, response.bytes()).await;
    Ok(())
}

/// Warms one Ollama model into VRAM with `keep_alive: "10m"`.
pub async fn warm_model(client: &Client, base_url: &str, model: &str) -> Result<(), GatewayError> {
    let url = format!("{}/api/generate", base_url.trim_end_matches('/'));
    let cancel = CancellationToken::new();
    let response = send_ollama(
        client
            .post(url)
            .json(&json!({ "model": model, "keep_alive": OLLAMA_KEEP_ALIVE })),
        Duration::from_secs(60),
        &cancel,
    )
    .await?;
    let _ = tokio::time::timeout(Duration::from_secs(60), response.bytes()).await;
    Ok(())
}

/// Enforces NFR-M2-005: unloads any resident decision model (except `keep_model`
/// if provided). Fails open if `/api/ps` is unavailable so chat is not blocked.
pub async fn unload_resident_decision_models(
    client: &Client,
    base_url: &str,
    keep_model: Option<&str>,
    extra_known: &HashSet<String>,
) -> Vec<String> {
    let Ok(running) = list_running(client, base_url, DISCOVERY_TIMEOUT).await else {
        return Vec::new();
    };
    let mut unloaded = Vec::new();
    for loaded in running {
        if !is_decision_model_name(&loaded.model, extra_known) {
            continue;
        }
        if keep_model.is_some_and(|keep| same_ollama_model(&loaded.model, keep)) {
            continue;
        }
        if unload_model(client, base_url, &loaded.model).await.is_ok() {
            unloaded.push(loaded.model);
        }
    }
    unloaded
}

/// Collects `ollama/status` (`/api/version`, `/api/ps`, optional `nvidia-smi`).
pub async fn status(client: &Client, base_url: &str, probe_gpu: bool) -> OllamaStatusResult {
    let gpu = if probe_gpu {
        probe_nvidia_gpu().await
    } else {
        None
    };
    let base = base_url.trim_end_matches('/');
    let cancel = CancellationToken::new();
    let version = match send_ollama(
        client.get(format!("{base}/api/version")),
        DISCOVERY_TIMEOUT,
        &cancel,
    )
    .await
    {
        Ok(response) => match tokio::time::timeout(DISCOVERY_TIMEOUT, response.bytes()).await {
            Ok(Ok(bytes)) => serde_json::from_slice::<VersionResponse>(&bytes)
                .ok()
                .map(|parsed| parsed.version)
                .filter(|version| !version.trim().is_empty()),
            _ => None,
        },
        Err(_) => {
            return OllamaStatusResult {
                running: false,
                version: None,
                gpu,
                loaded: Vec::new(),
            };
        }
    };
    let loaded = list_running(client, base, DISCOVERY_TIMEOUT)
        .await
        .unwrap_or_default();
    OllamaStatusResult {
        running: true,
        version,
        gpu,
        loaded,
    }
}

/// Streams `POST /api/pull` NDJSON progress. An HTTP 200 line carrying
/// `{"error": ...}` is treated as an error (DES-G4-026).
pub async fn pull<F, Fut>(
    client: &Client,
    base_url: &str,
    model: &str,
    idle: Duration,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<(), GatewayError>
where
    F: FnMut(OllamaPullProgress) -> Fut,
    Fut: Future<Output = ()>,
{
    let url = format!("{}/api/pull", base_url.trim_end_matches('/'));
    let response = send_ollama(
        client
            .post(url)
            .json(&json!({ "model": model, "stream": true })),
        idle,
        cancel,
    )
    .await?;

    let mut chunks = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut lines = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
            result = tokio::time::timeout(idle, chunks.next()) => match result {
                Err(_) => return Err(GatewayError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(error))) => return Err(ollama_reqwest_error(error)),
                Ok(Some(Ok(chunk))) => chunk,
            },
        };
        drain_ndjson_lines(&mut buffer, &chunk, &mut lines)?;
        for line in lines.drain(..) {
            let progress = parse_pull_line(model, &line)?;
            on_progress(progress).await;
        }
    }
    if let Some(line) = flush_ndjson_tail(&mut buffer)? {
        let progress = parse_pull_line(model, &line)?;
        on_progress(progress).await;
    }
    Ok(())
}

fn parse_pull_line(model: &str, line: &str) -> Result<OllamaPullProgress, GatewayError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| GatewayError::Network(format!("invalid Ollama pull payload: {error}")))?;
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        let raw = match error {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let (clean, _) = redact_secrets(raw.trim());
        return Err(GatewayError::Client {
            status: 400,
            body: clean,
        });
    }
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let completed = value.get("completed").and_then(Value::as_u64).unwrap_or(0);
    let total = value.get("total").and_then(Value::as_u64).unwrap_or(0);
    Ok(OllamaPullProgress {
        model: model.to_string(),
        completed,
        total,
        status,
    })
}

/// Probes the local NVIDIA GPU using `nvidia-smi` with `CREATE_NO_WINDOW` and a
/// 3-second timeout. Returns `None` when `nvidia-smi` is absent, fails, or times out.
pub async fn probe_nvidia_gpu() -> Option<GpuInfo> {
    let mut command = tokio::process::Command::new("nvidia-smi");
    command
        .args([
            "--query-gpu=name,memory.total,memory.used",
            "--format=csv,noheader,nounits",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command.spawn().ok()?;
    let output = tokio::time::timeout(GPU_PROBE_TIMEOUT, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_nvidia_smi_csv(&stdout)
}

/// Parses one line of `nvidia-smi --query-gpu=name,memory.total,memory.used --format=csv,noheader,nounits`.
#[must_use]
pub fn parse_nvidia_smi_csv(stdout: &str) -> Option<GpuInfo> {
    let line = stdout.lines().find(|line| !line.trim().is_empty())?;
    let mut parts = line.split(',');
    let name = parts.next()?.trim();
    if name.is_empty() {
        return None;
    }
    let total: u64 = parts.next()?.trim().parse().ok()?;
    let used: u64 = parts.next()?.trim().parse().ok()?;
    Some(GpuInfo {
        name: name.to_string(),
        vram_total_mib: SafeU64::saturating(total),
        vram_used_mib: SafeU64::saturating(used),
    })
}

async fn send_ollama(
    builder: reqwest::RequestBuilder,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, GatewayError> {
    let deadline = tokio::time::Instant::now() + idle;
    send_ollama_until(builder, deadline, idle, cancel).await
}

async fn send_ollama_until(
    builder: reqwest::RequestBuilder,
    first_byte_deadline: tokio::time::Instant,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, GatewayError> {
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout_at(first_byte_deadline, builder.send()) => match result {
            Err(_) => return Err(GatewayError::Timeout),
            Ok(Err(error)) => return Err(ollama_reqwest_error(error)),
            Ok(Ok(response)) => response,
        },
    };
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(response);
    }
    let headers = response.headers().clone();
    let body = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, response.text()) => match result {
            Err(_) => String::new(),
            Ok(Ok(body)) => body,
            Ok(Err(_)) => String::new(),
        },
    };
    if status == 500 && is_loading_text(&body) {
        return Err(GatewayError::Overloaded { retry_after: None });
    }
    Err(GatewayError::from_response(status, &headers, &body))
}

fn ollama_reqwest_error(error: reqwest::Error) -> GatewayError {
    if error.is_timeout() {
        GatewayError::Timeout
    } else if error.is_connect() {
        GatewayError::Network(format!("Ollama chưa chạy ({error})"))
    } else {
        GatewayError::Network(error.to_string())
    }
}

fn is_loading_text(text: &str) -> bool {
    text.to_ascii_lowercase().contains("loading")
}

async fn drive_ndjson(
    response: reqwest::Response,
    first_byte_deadline: tokio::time::Instant,
    idle: Duration,
    cancel: &CancellationToken,
    on_line: &mut (dyn FnMut(&str) -> Result<Flow, GatewayError> + Send),
) -> Result<(), GatewayError> {
    let mut chunks = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut lines = Vec::new();
    let mut saw_first_byte = false;
    loop {
        let chunk = if saw_first_byte {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                result = tokio::time::timeout(idle, chunks.next()) => match result {
                    Err(_) => return Err(GatewayError::Timeout),
                    Ok(None) => break,
                    Ok(Some(Err(error))) => return Err(ollama_reqwest_error(error)),
                    Ok(Some(Ok(chunk))) => chunk,
                },
            }
        } else {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                result = tokio::time::timeout_at(first_byte_deadline, chunks.next()) => match result {
                    Err(_) => return Err(GatewayError::Timeout),
                    Ok(None) => break,
                    Ok(Some(Err(error))) => return Err(ollama_reqwest_error(error)),
                    Ok(Some(Ok(chunk))) => chunk,
                },
            }
        };
        // Any chunk (even an empty frame) ends the first-byte wait, so later
        // waits get a fresh idle window as in the legacy per-chunk timeout.
        saw_first_byte = true;
        drain_ndjson_lines(&mut buffer, &chunk, &mut lines)?;
        for line in lines.drain(..) {
            if matches!(on_line(&line)?, Flow::Done) {
                return Ok(());
            }
        }
    }
    if let Some(line) = flush_ndjson_tail(&mut buffer)? {
        let _ = on_line(&line)?;
    }
    Ok(())
}

fn drain_ndjson_lines(
    buffer: &mut Vec<u8>,
    chunk: &[u8],
    out: &mut Vec<String>,
) -> Result<(), GatewayError> {
    buffer.extend_from_slice(chunk);
    if buffer.len() > MAX_LINE_BYTES && !buffer.contains(&b'\n') {
        return Err(GatewayError::Network(
            "Ollama NDJSON line exceeded maximum size".to_string(),
        ));
    }
    let mut start = 0usize;
    while let Some(offset) = buffer[start..].iter().position(|&byte| byte == b'\n') {
        let end = start + offset;
        let slice = &buffer[start..end];
        let trimmed = slice.strip_suffix(b"\r").unwrap_or(slice);
        if !trimmed.is_empty() {
            let line = std::str::from_utf8(trimmed)
                .map_err(|error| GatewayError::Network(format!("invalid UTF-8: {error}")))?;
            if !line.trim().is_empty() {
                out.push(line.to_string());
            }
        }
        start = end + 1;
    }
    if start > 0 {
        buffer.drain(..start);
    }
    Ok(())
}

fn flush_ndjson_tail(buffer: &mut Vec<u8>) -> Result<Option<String>, GatewayError> {
    if buffer.is_empty() {
        return Ok(None);
    }
    let slice = buffer.strip_suffix(b"\r").unwrap_or(buffer.as_slice());
    let line = std::str::from_utf8(slice)
        .map_err(|error| GatewayError::Network(format!("invalid UTF-8: {error}")))?
        .trim()
        .to_string();
    buffer.clear();
    Ok((!line.is_empty()).then_some(line))
}

fn bytes_to_mib(bytes: u64) -> u64 {
    if bytes == 0 {
        0
    } else {
        bytes.div_ceil(1024 * 1024)
    }
}

/// Parses an RFC 3339 / RFC 3339 Nano timestamp (as emitted by Go / Ollama
/// `expires_at`) into Unix epoch milliseconds.
#[must_use]
pub fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.len() < 20 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = trimmed[0..4].parse().ok()?;
    let month: u32 = trimmed[5..7].parse().ok()?;
    let day: u32 = trimmed[8..10].parse().ok()?;
    let hour: u32 = trimmed[11..13].parse().ok()?;
    let minute: u32 = trimmed[14..16].parse().ok()?;
    let second: u32 = trimmed[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &trimmed[19..];
    let mut millis = 0i64;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits_len == 0 {
            return None;
        }
        let frac = &after_dot[..digits_len];
        let mut ms = 0i64;
        for (index, byte) in frac.bytes().take(3).enumerate() {
            let weight = match index {
                0 => 100,
                1 => 10,
                _ => 1,
            };
            ms += i64::from(byte - b'0') * weight;
        }
        millis = ms;
        rest = &after_dot[digits_len..];
    }
    let offset_seconds: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign: i64 = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let off_h: i64 = rest[1..3].parse().ok()?;
        let off_m: i64 = rest[4..6].parse().ok()?;
        if off_h > 23 || off_m > 59 {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day)?;
    let total_seconds = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_seconds)?;
    if total_seconds < 0 {
        return None;
    }
    let total_ms = total_seconds.checked_mul(1000)?.checked_add(millis)?;
    u64::try_from(total_ms).ok()
}

/// Howard Hinnant's `days_from_civil` (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[derive(Debug, Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<TagModel>,
}

#[derive(Debug, Deserialize)]
struct TagModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct PsResponse {
    #[serde(default)]
    models: Vec<PsModel>,
}

#[derive(Debug, Deserialize)]
struct PsModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    size_vram: Option<u64>,
    #[serde(default)]
    expires_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VersionResponse {
    #[serde(default)]
    version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_smi_csv_output() {
        let gpu = parse_nvidia_smi_csv("NVIDIA GeForce RTX 5060 Laptop GPU, 8151, 1382\r\n")
            .expect("gpu parsed");
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 5060 Laptop GPU");
        assert_eq!(gpu.vram_total_mib.get(), 8151);
        assert_eq!(gpu.vram_used_mib.get(), 1382);
        assert!(parse_nvidia_smi_csv("").is_none());
        assert!(parse_nvidia_smi_csv("bad line").is_none());
    }

    #[test]
    fn parses_rfc3339_timestamps_with_offsets_and_nanoseconds() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-08T10:00:00.250999Z"),
            Some(1_796_724_000_250)
        );
        // +07:00 is 7 hours ahead of UTC.
        assert_eq!(
            parse_rfc3339_ms("2026-12-08T17:00:00.25+07:00"),
            Some(1_796_724_000_250)
        );
        assert_eq!(parse_rfc3339_ms("not-a-timestamp"), None);
    }

    #[test]
    fn caps_num_ctx_unless_owner_raised_it() {
        assert_eq!(effective_num_ctx(Some(131_072), false), 32_768);
        assert_eq!(effective_num_ctx(Some(8_192), false), 8_192);
        assert_eq!(effective_num_ctx(Some(65_536), true), 65_536);
        assert_eq!(effective_num_ctx(None, false), 32_768);
    }

    #[test]
    fn identifies_decision_models_and_tags() {
        let extra = HashSet::from(["custom-decider:latest".to_string()]);
        assert!(is_decision_model_name("tev1:4b-q4_K_M", &extra));
        assert!(is_decision_model_name("nimble:9b-q4_K_M", &extra));
        assert!(is_decision_model_name("custom-decider", &extra));
        assert!(!is_decision_model_name("qwen3:8b", &extra));
        assert!(same_ollama_model("qwen3", "qwen3:latest"));
        assert!(!same_ollama_model("qwen3:4b", "qwen3:8b"));
    }
}
