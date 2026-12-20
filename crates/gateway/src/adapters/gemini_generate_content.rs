//! Google Gemini native `streamGenerateContent` adapter.

use std::collections::HashMap;

use reqwest::Client;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::Protocol;
use zeroize::Zeroizing;

use crate::error::GatewayError;
use crate::providers::Provider;
use crate::types::{
    FinishReason, ImageSource, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice,
    ToolKindIr, ToolSpec, Usage,
};

use super::{ContentGuard, Flow, StreamTimeouts, drive_sse, parse_json, provider_error, send};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream(
    client: &Client,
    provider: &Provider,
    request: &ModelRequest,
    key: Zeroizing<String>,
    opencode_session: Option<&str>,
    timeouts: StreamTimeouts,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let body = request_body(request);
    let url = provider.gemini_stream_url(request.model.model_id.as_str());
    let builder = provider.apply_inference_headers(
        client.post(url).json(&body),
        Protocol::GeminiGenerateContent,
        key.as_str(),
        opencode_session,
    );
    drop(key);
    let first_byte_deadline = tokio::time::Instant::now() + timeouts.first_byte;
    let response = send(builder, first_byte_deadline, timeouts.idle, cancel).await?;
    let first_byte_deadline = timeouts.body_deadline(first_byte_deadline);
    let mut guard = ContentGuard::default();
    let mut state = GeminiState::default();
    {
        let mut on_event = |event: &crate::sse::SseEvent| -> Result<Flow, GatewayError> {
            let data = event.data.trim();
            if data.is_empty() || data == "[DONE]" {
                return Ok(Flow::Done);
            }
            let value = parse_json(data)?;
            state.dispatch(&value, &mut |event| guard.forward(event, &mut *emit))
        };
        drive_sse(
            response,
            first_byte_deadline,
            timeouts.idle,
            cancel,
            &mut on_event,
        )
        .await?;
    }
    guard.finish(
        if state.saw_tool_calls {
            FinishReason::ToolCalls
        } else {
            FinishReason::Other
        },
        emit,
    )
}

#[doc(hidden)]
pub fn request_body(request: &ModelRequest) -> Value {
    let mut body = Map::new();
    if !request.system.is_empty() {
        body.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": request.system }] }),
        );
    }

    let contents = encode_contents(&request.messages);
    body.insert("contents".into(), Value::Array(contents));

    if !request.tools.is_empty() {
        body.insert("tools".into(), encode_tools(&request.tools));
        body.insert(
            "toolConfig".into(),
            encode_tool_choice(&request.tool_choice),
        );
    } else if request.tool_choice != ToolChoice::Auto {
        body.insert(
            "toolConfig".into(),
            encode_tool_choice(&request.tool_choice),
        );
    }

    let mut generation = Map::new();
    if let Some(max_tokens) = request.max_output_tokens {
        generation.insert("maxOutputTokens".into(), json!(max_tokens));
    }
    if let Some(temperature) = request.temperature {
        generation.insert("temperature".into(), json!(temperature));
    }
    if !request.stop.is_empty() {
        generation.insert(
            "stopSequences".into(),
            json!(&request.stop[..request.stop.len().min(5)]),
        );
    }
    if request.reasoning_effort.is_some() {
        generation.insert("thinkingConfig".into(), json!({ "includeThoughts": true }));
    }
    if !generation.is_empty() {
        body.insert("generationConfig".into(), Value::Object(generation));
    }

    Value::Object(body)
}

pub(crate) fn encode_contents(messages: &[Message]) -> Vec<Value> {
    let mut tool_names: HashMap<String, String> = HashMap::new();
    let mut converted: Vec<Value> = Vec::new();
    for message in messages {
        let role = match message.role {
            Role::Assistant => "model",
            Role::User | Role::Tool => "user",
        };
        let mut parts = Vec::new();
        for part in &message.parts {
            match part {
                Part::Text(text) if !text.is_empty() => {
                    parts.push(json!({ "text": text }));
                }
                Part::Reasoning { text, signature } if !text.is_empty() => {
                    let mut entry = Map::new();
                    entry.insert("thought".into(), Value::Bool(true));
                    entry.insert("text".into(), json!(text));
                    if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                        entry.insert("thoughtSignature".into(), json!(sig));
                    }
                    parts.push(Value::Object(entry));
                }
                Part::ToolCall {
                    id,
                    name,
                    arguments_json,
                } => {
                    if !id.is_empty() && !name.is_empty() {
                        tool_names.insert(id.clone(), name.clone());
                    }
                    let args = parse_args_object(arguments_json);
                    parts.push(json!({
                        "functionCall": {
                            "name": name,
                            "args": args,
                        }
                    }));
                }
                Part::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                } => {
                    let name = tool_names
                        .get(tool_call_id)
                        .cloned()
                        .unwrap_or_else(|| "tool".to_string());
                    parts.push(json!({
                        "functionResponse": {
                            "name": name,
                            "response": {
                                "result": content,
                                "is_error": is_error,
                            }
                        }
                    }));
                }
                Part::Image { source, media_type } => {
                    if let Some(inline) = encode_image(source, media_type) {
                        parts.push(inline);
                    }
                }
                _ => {}
            }
        }
        if parts.is_empty() {
            continue;
        }
        if let Some(last) = converted.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
        {
            existing.extend(parts);
            continue;
        }
        converted.push(json!({ "role": role, "parts": parts }));
    }
    converted
}

fn encode_image(source: &ImageSource, media_type: &str) -> Option<Value> {
    match source {
        ImageSource::Base64(data) => {
            let clean = strip_data_url_prefix(data);
            if clean.is_empty() {
                return None;
            }
            Some(json!({
                "inlineData": {
                    "mimeType": media_type,
                    "data": clean,
                }
            }))
        }
        ImageSource::Url(url) => {
            if let Some(rest) = url.strip_prefix("data:")
                && let Some((header, b64)) = rest.split_once(";base64,")
            {
                let mime = if header.is_empty() {
                    media_type
                } else {
                    header
                };
                return Some(json!({
                    "inlineData": {
                        "mimeType": mime,
                        "data": b64,
                    }
                }));
            }
            Some(json!({
                "fileData": {
                    "mimeType": media_type,
                    "fileUri": url,
                }
            }))
        }
    }
}

fn strip_data_url_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix("data:")
        && let Some((_, b64)) = rest.split_once(";base64,")
    {
        return b64;
    }
    raw
}

fn parse_args_object(raw: &str) -> Value {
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

pub(crate) fn encode_tools(tools: &[ToolSpec]) -> Value {
    let declarations: Vec<Value> = tools
        .iter()
        .map(|tool| {
            let parameters = match &tool.kind {
                ToolKindIr::Function => sanitize_schema(&tool.parameters),
                ToolKindIr::Custom { format } => {
                    let wrapped = crate::translate::apply_patch::custom_tool_as_function(
                        tool,
                        format.clone(),
                    );
                    wrapped
                        .pointer("/function/parameters")
                        .map(sanitize_schema)
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
                }
            };
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": parameters,
            })
        })
        .collect();
    json!([{ "functionDeclarations": declarations }])
}

fn encode_tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!({ "functionCallingConfig": { "mode": "AUTO" } }),
        ToolChoice::None => json!({ "functionCallingConfig": { "mode": "NONE" } }),
        ToolChoice::Required => json!({ "functionCallingConfig": { "mode": "ANY" } }),
        ToolChoice::Named(name) => json!({
            "functionCallingConfig": {
                "mode": "ANY",
                "allowedFunctionNames": [name],
            }
        }),
    }
}

/// Strips JSON Schema keywords rejected by Gemini's `Schema` subset
/// (`$schema`, `additionalProperties`, `default`, `examples`).
fn sanitize_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                if matches!(
                    key.as_str(),
                    "$schema" | "additionalProperties" | "default" | "examples" | "$id" | "title"
                ) {
                    continue;
                }
                out.insert(key.clone(), sanitize_schema(val));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_schema).collect()),
        other => other.clone(),
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct GeminiState {
    started: bool,
    pub finish_emitted: bool,
    pub saw_tool_calls: bool,
    next_tool_index: u32,
}

impl GeminiState {
    pub fn dispatch(
        &mut self,
        value: &Value,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<Flow, GatewayError> {
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(provider_error(error));
        }

        if !self.started {
            let response_id = value
                .get("responseId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let model_version = value
                .get("modelVersion")
                .and_then(Value::as_str)
                .map(str::to_string);
            emit(ModelEvent::Started {
                provider_request_id: response_id,
                model_actual: model_version,
            });
            self.started = true;
        }

        if let Some(candidate) = value
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
        {
            if let Some(parts) = candidate
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                    if let Some(text) = part.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        if is_thought {
                            let signature = part
                                .get("thoughtSignature")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            emit(ModelEvent::ReasoningDelta {
                                text: text.to_string(),
                                signature,
                            });
                        } else {
                            emit(ModelEvent::TextDelta(text.to_string()));
                        }
                    }
                    if let Some(call) = part.get("functionCall").and_then(Value::as_object) {
                        let name = call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let args = call
                            .get("args")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "{}".to_string());
                        let index = self.next_tool_index;
                        self.next_tool_index = self.next_tool_index.saturating_add(1);
                        let id = call
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("gemini-call-{index}"));
                        self.saw_tool_calls = true;
                        emit(ModelEvent::ToolCallStart { index, id, name });
                        emit(ModelEvent::ToolCallArgsDelta { index, delta: args });
                    }
                }
            }

            if let Some(usage) = parse_usage(value.get("usageMetadata")) {
                emit(ModelEvent::Usage(usage));
            }

            if let Some(reason_str) = candidate.get("finishReason").and_then(Value::as_str)
                && !reason_str.is_empty()
                && !self.finish_emitted
            {
                let reason = if self.saw_tool_calls && reason_str == "STOP" {
                    FinishReason::ToolCalls
                } else {
                    match reason_str {
                        "STOP" => FinishReason::Stop,
                        "MAX_TOKENS" => FinishReason::Length,
                        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
                            FinishReason::ContentFilter
                        }
                        _ => FinishReason::Other,
                    }
                };
                emit(ModelEvent::Finish { reason });
                self.finish_emitted = true;
                return Ok(Flow::Done);
            }
        } else if let Some(usage) = parse_usage(value.get("usageMetadata")) {
            emit(ModelEvent::Usage(usage));
        }

        Ok(Flow::Continue)
    }
}

pub(crate) fn parse_usage(value: Option<&Value>) -> Option<Usage> {
    let map = value?.as_object()?;
    let input = map.get("promptTokenCount").and_then(Value::as_u64);
    let output = map
        .get("candidatesTokenCount")
        .or_else(|| map.get("responseTokenCount"))
        .and_then(Value::as_u64);
    let reasoning = map.get("thoughtsTokenCount").and_then(Value::as_u64);
    let cache_read = map.get("cachedContentTokenCount").and_then(Value::as_u64);
    if input.is_none() && output.is_none() && reasoning.is_none() && cache_read.is_none() {
        return None;
    }
    Some(Usage {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
        reasoning,
        cache_read,
        cache_write: None,
    })
}
