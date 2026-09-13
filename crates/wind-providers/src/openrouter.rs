//! OpenRouter adapter — the G03 MVP live provider (ADR-014, SP-06).
//!
//! Implements the OpenAI-compatible `/chat/completions` streaming protocol:
//! SSE with comment lines, tool-call fragments accumulated by index, usage in
//! the final chunk when `stream_options.include_usage` is set, reasoning
//! deltas kept out of content, and prompt cancellation driven by
//! [`CancelToken`].

use crate::adapter::{AdapterRequest, ProviderAdapter, SinkOutcome, StreamSink};
use crate::sse::{SseBuffer, SseEvent};
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::runtime::Builder;
use wind_contracts::dto::{ChatMessage, ChatRole, ContentBlock};
use wind_contracts::model::{
    CancelToken, FinishReason, ModelStreamEvent, ProviderError, ProviderErrorKind, Usage,
};
use wind_model_catalog::ProviderProtocol;
use wind_secrets::SecretValue;

const DEFAULT_ENDPOINT: &str = "https://openrouter.ai/api/v1";
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_FIRST_TOKEN_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_IDLE_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_OVERALL_TIMEOUT_MS: u64 = 300_000;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;

/// OpenRouter transport adapter. One instance per provider instance id; the
/// credential is supplied per call and never stored.
#[derive(Debug, Clone)]
pub struct OpenRouterAdapter {
    provider_id: String,
    endpoint: String,
}

impl OpenRouterAdapter {
    pub fn new(provider_id: impl Into<String>, endpoint: Option<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            endpoint: endpoint
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string()),
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Build the provider request body. Provider options were already schema
    /// validated; they are merged as top-level OpenRouter fields.
    pub fn build_body(request: &AdapterRequest) -> Result<Value, ProviderError> {
        let mut body = Map::new();
        body.insert(
            "model".to_string(),
            Value::String(request.provider_model_id.clone()),
        );
        body.insert("stream".to_string(), Value::Bool(true));
        body.insert("stream_options".to_string(), json!({"include_usage": true}));
        // Ask OpenRouter for cost accounting alongside token usage; the final
        // SSE chunk then carries `usage.cost`, which maps to `Usage.cost_usd`.
        body.insert("usage".to_string(), json!({"include": true}));
        body.insert(
            "messages".to_string(),
            Value::Array(map_messages(&request.messages)),
        );

        if !request.tools.is_empty() {
            body.insert(
                "tools".to_string(),
                Value::Array(
                    request
                        .tools
                        .iter()
                        .map(|tool| {
                            json!({
                                "type": "function",
                                "function": {
                                    "name": tool.name,
                                    "description": tool.description,
                                    "parameters": tool.parameters,
                                }
                            })
                        })
                        .collect(),
                ),
            );
            body.insert("tool_choice".to_string(), Value::String("auto".to_string()));
        }

        if let Some(spec) = &request.structured_output {
            let name = spec
                .name
                .clone()
                .unwrap_or_else(|| "structured_output".to_string());
            body.insert(
                "response_format".to_string(),
                json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": name,
                        "schema": spec.schema,
                        "strict": spec.strict,
                    }
                }),
            );
        }

        let generation = &request.generation;
        if let Some(temperature) = generation.temperature {
            body.insert("temperature".to_string(), json!(temperature));
        }
        if let Some(top_p) = generation.top_p {
            body.insert("top_p".to_string(), json!(top_p));
        }
        if let Some(max_tokens) = generation.max_output_tokens {
            body.insert("max_tokens".to_string(), json!(max_tokens));
        }
        if !generation.stop.is_empty() {
            body.insert("stop".to_string(), json!(generation.stop));
        }
        if let Some(seed) = generation.seed {
            body.insert("seed".to_string(), json!(seed));
        }
        if let Some(effort) = &generation.reasoning_effort {
            body.insert("reasoning".to_string(), json!({"effort": effort}));
        }

        if let Some(options) = &request.provider_options {
            options.validate()?;
            for (key, value) in &options.values {
                body.insert(key.clone(), value.clone());
            }
        }

        Ok(Value::Object(body))
    }
}

fn map_messages(messages: &[ChatMessage]) -> Vec<Value> {
    messages
        .iter()
        .flat_map(|message| {
            let role = match message.role {
                ChatRole::System => "system",
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
                ChatRole::Tool => "tool",
            };
            if message.role == ChatRole::Tool {
                return map_tool_message(message, role);
            }
            let mut text = String::new();
            let mut tool_calls = Vec::new();
            for block in &message.blocks {
                match block {
                    ContentBlock::Text { text: value } => text.push_str(value),
                    ContentBlock::Reasoning { .. } => {}
                    ContentBlock::ToolCall {
                        provider_call_id,
                        tool_name,
                        arguments,
                    } => {
                        let id = provider_call_id
                            .clone()
                            .unwrap_or_else(|| format!("call_{tool_name}"));
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": tool_name,
                                "arguments": serde_json::to_string(arguments)
                                    .unwrap_or_else(|_| "{}".to_string()),
                            }
                        }));
                    }
                    ContentBlock::ToolResult { .. } => {}
                }
            }
            let mut object = Map::new();
            object.insert("role".to_string(), Value::String(role.to_string()));
            if tool_calls.is_empty() {
                object.insert("content".to_string(), Value::String(text));
            } else {
                if text.is_empty() {
                    object.insert("content".to_string(), Value::Null);
                } else {
                    object.insert("content".to_string(), Value::String(text));
                }
                object.insert("tool_calls".to_string(), Value::Array(tool_calls));
            }
            vec![Value::Object(object)]
        })
        .collect()
}

/// OpenAI-compatible providers require one `tool` message per tool call with
/// the matching `tool_call_id`; a text-only tool message (legacy transcript)
/// is still emitted without it so old data is not silently dropped.
fn map_tool_message(message: &ChatMessage, role: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut legacy_text = String::new();
    for block in &message.blocks {
        match block {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
            } => out.push(json!({
                "role": role,
                "tool_call_id": tool_call_id,
                "content": content,
            })),
            ContentBlock::Text { text } => legacy_text.push_str(text),
            ContentBlock::Reasoning { .. } => {}
            ContentBlock::ToolCall { .. } => {}
        }
    }
    if !legacy_text.is_empty() {
        out.push(json!({"role": role, "content": legacy_text}));
    }
    out
}

impl ProviderAdapter for OpenRouterAdapter {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn protocol(&self) -> ProviderProtocol {
        ProviderProtocol::OpenRouter
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        credential: Option<&SecretValue>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        let Some(credential) = credential else {
            return Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "provider credential is not configured",
            ));
        };
        if credential.is_empty() {
            return Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "provider credential is empty",
            ));
        }

        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: self.provider_id.clone(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_domain::Timestamp::now_utc(),
        })?;

        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| {
                ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!("cannot start provider transport runtime: {error}"),
                )
            })?;

        let endpoint = self.endpoint.clone();
        runtime.block_on(async move {
            let body = Self::build_body(request)?;
            let connect_timeout = Duration::from_millis(
                request
                    .timeouts
                    .connect_timeout_ms
                    .unwrap_or(DEFAULT_CONNECT_TIMEOUT_MS),
            );
            let client = reqwest::Client::builder()
                .connect_timeout(connect_timeout)
                .build()
                .map_err(|error| {
                    ProviderError::new(
                        ProviderErrorKind::ProviderInternal,
                        format!("cannot build HTTP client: {error}"),
                    )
                })?;
            let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
            let response = client
                .post(&url)
                .header("Authorization", format!("Bearer {}", credential.expose()))
                .header("Content-Type", "application/json")
                .header("User-Agent", "windagent-g03/0.1")
                .json(&body)
                .send()
                .await
                .map_err(map_transport_error)?;

            let status = response.status();
            if !status.is_success() {
                let bytes = response.bytes().await.unwrap_or_default();
                return Err(map_http_error(status.as_u16(), &bytes));
            }

            let overall = Duration::from_millis(
                request
                    .timeouts
                    .overall_timeout_ms
                    .unwrap_or(DEFAULT_OVERALL_TIMEOUT_MS),
            );
            let deadline = tokio::time::Instant::now() + overall;
            let first_token_timeout = Duration::from_millis(
                request
                    .timeouts
                    .first_token_timeout_ms
                    .unwrap_or(DEFAULT_FIRST_TOKEN_TIMEOUT_MS),
            );
            let idle_timeout = Duration::from_millis(
                request
                    .timeouts
                    .idle_timeout_ms
                    .unwrap_or(DEFAULT_IDLE_TIMEOUT_MS),
            );

            let mut response = response;
            let mut buffer = SseBuffer::new();
            let mut finish: Option<FinishReason> = None;
            let mut usage = Usage::default();
            let mut provider_request_id: Option<String> = None;
            let mut saw_token = false;
            // Any delta (text, reasoning or tool-call fragment) proves the
            // stream is alive. The first-token timeout must not fire while the
            // model is streaming hidden reasoning.
            let mut saw_activity = false;
            let mut done = false;
            let mut saw_any = false;

            loop {
                if cancel.is_cancelled() {
                    return Err(ProviderError::cancelled());
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    return Err(ProviderError::new(
                        ProviderErrorKind::Timeout,
                        "overall model request timeout expired",
                    ));
                }
                let wait = if saw_activity {
                    idle_timeout
                } else {
                    first_token_timeout
                };
                let chunk = tokio::select! {
                    _ = wait_for_cancel(cancel) => {
                        return Err(ProviderError::cancelled());
                    }
                    result = tokio::time::timeout(wait, response.chunk()) => result,
                };

                let bytes = match chunk {
                    Err(_) => {
                        let kind = if saw_activity {
                            "idle stream timeout"
                        } else {
                            "first-token timeout"
                        };
                        return Err(ProviderError::new(ProviderErrorKind::Timeout, kind));
                    }
                    Ok(Err(error)) => return Err(map_transport_error(error)),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(bytes))) => bytes,
                };
                saw_any = true;
                buffer.push(&String::from_utf8_lossy(&bytes));
                for event in buffer.drain() {
                    match event {
                        SseEvent::Data(payload) => {
                            process_payload(
                                &payload,
                                &mut finish,
                                &mut usage,
                                &mut provider_request_id,
                                &mut saw_token,
                                &mut saw_activity,
                                sink,
                            )?;
                        }
                        SseEvent::Done => {
                            done = true;
                        }
                    }
                }
                if done {
                    break;
                }
            }

            // Flush a trailing unterminated line before deciding on EOF.
            for event in buffer.finish() {
                match event {
                    SseEvent::Data(payload) => process_payload(
                        &payload,
                        &mut finish,
                        &mut usage,
                        &mut provider_request_id,
                        &mut saw_token,
                        &mut saw_activity,
                        sink,
                    )?,
                    SseEvent::Done => done = true,
                }
            }

            if !done && finish.is_none() {
                if !saw_any {
                    return Err(ProviderError::new(
                        ProviderErrorKind::Connection,
                        "provider returned an empty stream body",
                    ));
                }
                return Err(ProviderError::new(
                    ProviderErrorKind::StreamInterrupted,
                    "provider stream ended before a completion marker",
                ));
            }

            let finish = finish
                .unwrap_or_else(|| FinishReason::Unknown("missing_finish_reason".to_string()));
            sink.emit(ModelStreamEvent::Completed {
                finish_reason: finish,
                usage: usage.reconciled(),
                provider_request_id,
            })?;
            Ok(())
        })
    }
}

async fn wait_for_cancel(cancel: &CancelToken) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn process_payload(
    payload: &str,
    finish: &mut Option<FinishReason>,
    usage: &mut Usage,
    provider_request_id: &mut Option<String>,
    saw_token: &mut bool,
    saw_activity: &mut bool,
    sink: &mut dyn StreamSink,
) -> Result<(), ProviderError> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|error| crate::adapter::malformed(format!("invalid SSE JSON: {error}")))?;

    if let Some(error) = value.get("error").filter(|value| !value.is_null()) {
        let code = error
            .get("code")
            .map(render_scalar)
            .filter(|value| !value.is_empty());
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .map(sanitize_message)
            .unwrap_or_else(|| "provider reported an error".to_string());
        let mut mapped = ProviderError::new(ProviderErrorKind::ProviderInternal, message);
        if let Some(code) = code {
            mapped = mapped.with_provider_code(code);
        }
        return Err(mapped);
    }

    if let Some(raw) = value.get("id").and_then(Value::as_str) {
        if provider_request_id.is_none() {
            *provider_request_id = Some(raw.to_string());
        }
    }

    if let Some(raw_usage) = value.get("usage").filter(|value| !value.is_null()) {
        *usage = map_usage(raw_usage);
        sink.emit(ModelStreamEvent::UsageUpdate {
            usage: usage.clone(),
        })?;
    }

    let Some(choice) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(());
    };

    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
        *finish = Some(FinishReason::parse(reason));
        if matches!(*finish, Some(FinishReason::Unknown(_))) {
            // Unknown finish reasons are preserved verbatim, never coerced.
        }
    }

    let Some(delta) = choice.get("delta") else {
        return Ok(());
    };

    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            *saw_token = true;
            *saw_activity = true;
            if sink.emit(ModelStreamEvent::TextDelta {
                text: content.to_string(),
            })? == SinkOutcome::Stop
            {
                return Err(ProviderError::cancelled());
            }
        }
    }
    // Reasoning is provider-specific: OpenRouter/OpenAI-compatible endpoints
    // use `reasoning` (and duplicate it in `reasoning_details`), several
    // Chinese-compatible endpoints use `reasoning_content`. Prefer the plain
    // string field and only fall back to the structured shape so reasoning is
    // never dropped and never double-counted (G04 invariant I16).
    let reasoning_text = delta
        .get("reasoning")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            delta
                .get("reasoning_details")
                .and_then(Value::as_array)
                .map(|details| {
                    details
                        .iter()
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .filter(|text| !text.is_empty())
        });
    if let Some(reasoning) = reasoning_text {
        if !reasoning.is_empty() {
            *saw_activity = true;
            sink.emit(ModelStreamEvent::ReasoningDelta { text: reasoning })?;
        }
    }
    if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in tool_calls {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    *saw_activity = true;
                    sink.emit(ModelStreamEvent::ToolCallStarted {
                        index,
                        provider_call_id: Some(id.to_string()),
                        tool_name: None,
                    })?;
                }
            }
            if let Some(function) = call.get("function") {
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        *saw_token = true;
                        *saw_activity = true;
                        sink.emit(ModelStreamEvent::ToolCallStarted {
                            index,
                            provider_call_id: None,
                            tool_name: Some(name.to_string()),
                        })?;
                    }
                }
                if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                    if !arguments.is_empty() {
                        *saw_token = true;
                        *saw_activity = true;
                        sink.emit(ModelStreamEvent::ToolCallArgumentsDelta {
                            index,
                            arguments_delta: arguments.to_string(),
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn render_scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn sanitize_message(message: &str) -> String {
    let redacted = wind_observability::redact_text(message);
    let mut truncated: String = redacted.chars().take(200).collect();
    if redacted.chars().count() > 200 {
        truncated.push('…');
    }
    truncated
}

/// Map the OpenRouter usage shape into canonical usage.
pub fn map_usage(raw: &Value) -> Usage {
    let details = |key: &str| raw.get(key);
    Usage {
        input_tokens: raw.get("prompt_tokens").and_then(Value::as_u64),
        output_tokens: raw.get("completion_tokens").and_then(Value::as_u64),
        cache_read_tokens: details("prompt_tokens_details")
            .and_then(|value| value.get("cached_tokens"))
            .and_then(Value::as_u64),
        cache_write_tokens: None,
        reasoning_tokens: details("completion_tokens_details")
            .and_then(|value| value.get("reasoning_tokens"))
            .and_then(Value::as_u64),
        total_tokens: raw.get("total_tokens").and_then(Value::as_u64),
        cost_usd: raw.get("cost").and_then(Value::as_f64),
        cost_source: raw
            .get("cost")
            .and_then(Value::as_f64)
            .map(|_| "openrouter-usage".to_string()),
    }
}

fn map_transport_error(error: reqwest::Error) -> ProviderError {
    let message = sanitize_message(&error.to_string());
    if error.is_timeout() {
        ProviderError::new(ProviderErrorKind::Timeout, message)
    } else if error.is_connect() || error.is_request() {
        ProviderError::new(ProviderErrorKind::Connection, message)
    } else {
        ProviderError::new(ProviderErrorKind::ProviderInternal, message)
    }
}

fn map_http_error(status: u16, body: &[u8]) -> ProviderError {
    let excerpt: String =
        String::from_utf8_lossy(&body[..body.len().min(MAX_ERROR_BODY_BYTES)]).to_string();
    let parsed: Value = serde_json::from_str(&excerpt).unwrap_or(Value::Null);
    let provider_code = parsed
        .get("error")
        .and_then(|error| error.get("code"))
        .map(render_scalar)
        .filter(|value| !value.is_empty());
    let message = parsed
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(sanitize_message)
        .unwrap_or_else(|| format!("provider returned HTTP {status}"));
    let mut error = ProviderError::from_http_status(status, provider_code.as_deref());
    error.message_safe = message;
    if let Some(code) = provider_code {
        error.provider_code = Some(code);
    }
    // A 400 mentioning context length maps to CONTEXT_OVERFLOW.
    if status == 400 && error.message_safe.to_ascii_lowercase().contains("context") {
        error.kind = ProviderErrorKind::ContextOverflow;
        error.retryable = ProviderErrorKind::ContextOverflow.default_retryable();
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AdapterRequest;

    fn request() -> AdapterRequest {
        AdapterRequest {
            request_id: "mreq_1".to_string(),
            provider_instance_id: "openrouter-main".to_string(),
            endpoint: None,
            protocol: ProviderProtocol::OpenRouter,
            model_id: "openrouter/openai/gpt-4o-mini".to_string(),
            provider_model_id: "openai/gpt-4o-mini".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            structured_output: None,
            generation: Default::default(),
            provider_options: None,
            timeouts: Default::default(),
            attempt: 1,
        }
    }

    #[test]
    fn body_contains_pinned_model_and_streaming_usage() {
        let body = OpenRouterAdapter::build_body(&request()).unwrap();
        assert_eq!(body["model"], "openai/gpt-4o-mini");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["usage"]["include"], true);
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn unknown_provider_option_is_rejected_in_body_builder() {
        let mut request = request();
        let mut options = wind_contracts::model::ProviderOptions::new("openrouter");
        options
            .values
            .insert("magic_flag".to_string(), Value::Bool(true));
        request.provider_options = Some(options);
        assert!(OpenRouterAdapter::build_body(&request).is_err());
    }

    #[test]
    fn tool_result_messages_carry_the_provider_call_id() {
        let messages = vec![
            ChatMessage {
                role: ChatRole::Assistant,
                blocks: vec![ContentBlock::ToolCall {
                    provider_call_id: Some("call_abc".to_string()),
                    tool_name: "read_file".to_string(),
                    arguments: json!({"path": "a.txt"}),
                }],
            },
            ChatMessage {
                role: ChatRole::Tool,
                blocks: vec![ContentBlock::ToolResult {
                    tool_call_id: "call_abc".to_string(),
                    content: "{\"ok\":true}".to_string(),
                }],
            },
        ];
        let mapped = map_messages(&messages);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0]["tool_calls"][0]["id"], "call_abc");
        assert_eq!(mapped[1]["role"], "tool");
        assert_eq!(mapped[1]["tool_call_id"], "call_abc");
        assert_eq!(mapped[1]["content"], "{\"ok\":true}");
    }

    #[test]
    fn usage_maps_reasoning_and_cache() {
        let raw = json!({
            "prompt_tokens": 10,
            "completion_tokens": 20,
            "total_tokens": 30,
            "prompt_tokens_details": {"cached_tokens": 4},
            "completion_tokens_details": {"reasoning_tokens": 7},
            "cost": 0.0001
        });
        let usage = map_usage(&raw);
        assert_eq!(usage.input_tokens, Some(10));
        assert_eq!(usage.output_tokens, Some(20));
        assert_eq!(usage.reasoning_tokens, Some(7));
        assert_eq!(usage.cache_read_tokens, Some(4));
        assert_eq!(usage.total_tokens, Some(30));
        assert_eq!(usage.cost_usd, Some(0.0001));
    }

    #[test]
    fn http_errors_map_to_canonical_kinds() {
        assert_eq!(
            map_http_error(401, b"{}").kind,
            ProviderErrorKind::Authentication
        );
        assert_eq!(
            map_http_error(429, b"{\"error\":{\"code\":\"rate_limited\"}}").kind,
            ProviderErrorKind::RateLimit
        );
        let overflow = map_http_error(
            400,
            b"{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"context length exceeded\"}}",
        );
        assert_eq!(overflow.kind, ProviderErrorKind::ContextOverflow);
    }

    #[test]
    fn adapter_without_credential_fails_before_network() {
        struct NullSink;
        impl StreamSink for NullSink {
            fn emit(&mut self, _event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
                Ok(SinkOutcome::Continue)
            }
        }
        let adapter = OpenRouterAdapter::new("openrouter-main", None);
        let error = adapter
            .stream(&request(), None, &mut NullSink, &CancelToken::new())
            .unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::Authentication);
    }

    #[derive(Default)]
    struct CollectSink {
        events: Vec<ModelStreamEvent>,
    }

    impl StreamSink for CollectSink {
        fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
            self.events.push(event);
            Ok(SinkOutcome::Continue)
        }
    }

    fn parse_delta(delta: Value) -> (Vec<ModelStreamEvent>, bool, bool) {
        let payload = json!({
            "id": "gen_test",
            "choices": [{"index": 0, "delta": delta, "finish_reason": null}]
        })
        .to_string();
        let mut sink = CollectSink::default();
        let mut finish = None;
        let mut usage = Usage::default();
        let mut provider_request_id = None;
        let mut saw_token = false;
        let mut saw_activity = false;
        process_payload(
            &payload,
            &mut finish,
            &mut usage,
            &mut provider_request_id,
            &mut saw_token,
            &mut saw_activity,
            &mut sink,
        )
        .expect("payload parses");
        (sink.events, saw_token, saw_activity)
    }

    fn reasoning_text(events: &[ModelStreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                ModelStreamEvent::ReasoningDelta { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reasoning_content_alias_is_forwarded_and_counts_as_activity() {
        let (events, saw_token, saw_activity) = parse_delta(
            json!({"role": "assistant", "content": "", "reasoning_content": "thinking..."}),
        );
        assert_eq!(reasoning_text(&events), "thinking...");
        assert!(!saw_token, "hidden reasoning is not user-visible output");
        assert!(saw_activity, "reasoning proves the stream is alive");
    }

    #[test]
    fn reasoning_is_not_duplicated_when_details_repeat_it() {
        // OpenRouter sends both `reasoning` and `reasoning_details` with the
        // same text; the canonical stream must carry it exactly once.
        let (events, _, _) = parse_delta(json!({
            "role": "assistant",
            "content": "",
            "reasoning": "step 1",
            "reasoning_details": [{"type": "reasoning.text", "text": "step 1"}]
        }));
        assert_eq!(reasoning_text(&events), "step 1");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ModelStreamEvent::ReasoningDelta { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn reasoning_details_is_the_fallback_shape() {
        let (events, _, saw_activity) = parse_delta(json!({
            "role": "assistant",
            "content": "",
            "reasoning_details": [
                {"type": "reasoning.text", "text": "part A"},
                {"type": "reasoning.text", "text": " + B"}
            ]
        }));
        assert_eq!(reasoning_text(&events), "part A + B");
        assert!(saw_activity);
    }

    #[test]
    fn empty_completion_has_no_events_and_no_activity() {
        let (events, saw_token, saw_activity) =
            parse_delta(json!({"role": "assistant", "content": ""}));
        assert!(events.is_empty());
        assert!(!saw_token);
        assert!(!saw_activity);
    }
}
