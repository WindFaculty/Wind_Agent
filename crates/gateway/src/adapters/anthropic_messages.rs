//! Anthropic Messages adapter.

use std::collections::BTreeSet;

use reqwest::Client;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::error::GatewayError;
use crate::providers::Provider;
use crate::types::{
    FinishReason, ImageSource, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice,
    ToolKindIr, ToolSpec, Usage,
};
use windagent_protocol::v3::AuthKind;
use zeroize::Zeroizing;

use super::{Flow, StreamTimeouts, drive_sse, parse_json, provider_error, send};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 4096;
const THINKING_HEADROOM: u32 = 1024;

pub(crate) async fn stream(
    client: &Client,
    provider: &Provider,
    request: &ModelRequest,
    key: Zeroizing<String>,
    timeouts: StreamTimeouts,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let body = request_body(request);
    let mut builder = client
        .post(provider.messages_url())
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body);
    if !key.is_empty() {
        builder = match provider.auth {
            AuthKind::Bearer => builder.bearer_auth(key.as_str()),
            AuthKind::XApiKey => builder.header("x-api-key", key.as_str()),
            AuthKind::XGoogApiKey => builder.header("x-goog-api-key", key.as_str()),
            AuthKind::None => builder,
        };
    }
    drop(key);
    let first_byte_deadline = tokio::time::Instant::now() + timeouts.first_byte;
    let response = send(builder, first_byte_deadline, timeouts.idle, cancel).await?;
    let first_byte_deadline = timeouts.body_deadline(first_byte_deadline);
    let mut state = MessageState::default();
    let mut on_event = |event: &crate::sse::SseEvent| -> Result<Flow, GatewayError> {
        if event.data.trim() == "[DONE]" {
            return Ok(Flow::Done);
        }
        let value = parse_json(&event.data)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(event.event.as_deref())
            .unwrap_or_default()
            .to_string();
        state.dispatch(&kind, &value, &mut *emit)
    };
    drive_sse(
        response,
        first_byte_deadline,
        timeouts.idle,
        cancel,
        &mut on_event,
    )
    .await?;
    if !state.finish_emitted {
        emit(ModelEvent::Finish {
            reason: FinishReason::Other,
        });
    }
    Ok(())
}

#[doc(hidden)]
pub fn request_body(request: &ModelRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model.model_id.as_str()));
    if !request.system.is_empty() {
        body.insert("system".into(), json!(request.system));
    }
    body.insert("messages".into(), Value::Array(messages(&request.messages)));
    body.insert("stream".into(), Value::Bool(true));
    if !request.tools.is_empty() {
        body.insert("tools".into(), tools(&request.tools));
        body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
    } else if request.tool_choice != ToolChoice::Auto {
        body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
    }
    if !request.stop.is_empty() {
        // Anthropic accepts at most four stop sequences.
        body.insert(
            "stop_sequences".into(),
            json!(&request.stop[..request.stop.len().min(4)]),
        );
    }

    let thinking_budget = request
        .reasoning_effort
        .map(|effort| effort.anthropic_budget_tokens());
    if let Some(budget) = thinking_budget {
        body.insert(
            "thinking".into(),
            json!({"type": "enabled", "budget_tokens": budget}),
        );
    }
    let max_tokens = request.max_output_tokens.unwrap_or(DEFAULT_MAX_TOKENS).max(
        thinking_budget
            .unwrap_or(0)
            .saturating_add(THINKING_HEADROOM),
    );
    body.insert("max_tokens".into(), json!(max_tokens));
    // Extended thinking only accepts the default temperature.
    if thinking_budget.is_none()
        && let Some(temperature) = request.temperature
    {
        body.insert("temperature".into(), json!(temperature));
    }
    Value::Object(body)
}

fn messages(messages: &[Message]) -> Vec<Value> {
    let mut converted: Vec<Value> = Vec::new();
    for message in messages {
        let role = match message.role {
            Role::Assistant => "assistant",
            Role::User | Role::Tool => "user",
        };
        let mut blocks = Vec::new();
        match message.role {
            Role::Assistant => assistant_blocks(message, &mut blocks),
            Role::User | Role::Tool => user_blocks(message, &mut blocks),
        }
        if blocks.is_empty() {
            continue;
        }
        if let Some(last) = converted.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            content.extend(blocks);
            continue;
        }
        converted.push(json!({"role": role, "content": blocks}));
    }
    converted
}

fn user_blocks(message: &Message, blocks: &mut Vec<Value>) {
    for part in &message.parts {
        match part {
            Part::Text(text) if !text.is_empty() => {
                blocks.push(json!({"type": "text", "text": text}))
            }
            Part::ToolResult {
                tool_call_id,
                content,
                is_error,
            } => blocks.push(json!({
                "type": "tool_result",
                "tool_use_id": tool_call_id,
                "content": content,
                "is_error": is_error,
            })),
            Part::Image { media_type, source } => blocks.push(match source {
                ImageSource::Base64(data) => json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": media_type, "data": data},
                }),
                ImageSource::Url(url) => json!({
                    "type": "image",
                    "source": {"type": "url", "url": url},
                }),
            }),
            _ => {}
        }
    }
}

fn assistant_blocks(message: &Message, blocks: &mut Vec<Value>) {
    for part in &message.parts {
        match part {
            Part::Text(text) if !text.is_empty() => {
                blocks.push(json!({"type": "text", "text": text}))
            }
            Part::Reasoning {
                text,
                signature: Some(signature),
            } => blocks.push(json!({
                "type": "thinking",
                "thinking": text,
                "signature": signature,
            })),
            Part::ToolCall {
                id,
                name,
                arguments_json,
            } => {
                let input: Value = serde_json::from_str(arguments_json)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
            _ => {}
        }
    }
}

fn tools(tools: &[ToolSpec]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                let input_schema = match &tool.kind {
                    ToolKindIr::Function => tool.parameters.clone(),
                    ToolKindIr::Custom { format } => {
                        crate::translate::apply_patch::custom_parameters(format.as_ref())
                    }
                };
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": input_schema,
                })
            })
            .collect(),
    )
}

fn tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!({"type": "auto"}),
        ToolChoice::None => json!({"type": "none"}),
        ToolChoice::Required => json!({"type": "any"}),
        ToolChoice::Named(name) => json!({"type": "tool", "name": name}),
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct MessageState {
    started: bool,
    finish_emitted: bool,
    tool_started: BTreeSet<u32>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl MessageState {
    #[doc(hidden)]
    pub fn finish_emitted(&self) -> bool {
        self.finish_emitted
    }

    #[doc(hidden)]
    pub fn dispatch(
        &mut self,
        kind: &str,
        value: &Value,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<Flow, GatewayError> {
        match kind {
            "message_start" => {
                if let Some(message) = value.get("message") {
                    if !self.started {
                        emit(ModelEvent::Started {
                            provider_request_id: message
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            model_actual: message
                                .get("model")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        });
                        self.started = true;
                    }
                    if let Some(usage) = message.get("usage") {
                        self.read_usage(usage);
                        emit(ModelEvent::Usage(self.usage()));
                    }
                }
            }
            "content_block_start" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                if let Some(block) = value.get("content_block") {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_use") if self.tool_started.insert(index) => {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            emit(ModelEvent::ToolCallStart {
                                index,
                                id: id.to_string(),
                                name: name.to_string(),
                            });
                        }
                        Some("text") => {
                            if let Some(text) = block
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                emit(ModelEvent::TextDelta(text.to_string()));
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                emit(ModelEvent::ReasoningDelta {
                                    text: text.to_string(),
                                    signature: None,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                if let Some(delta) = value.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(text) = delta
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                emit(ModelEvent::TextDelta(text.to_string()));
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta
                                .get("partial_json")
                                .and_then(Value::as_str)
                                .filter(|partial| !partial.is_empty())
                            {
                                emit(ModelEvent::ToolCallArgsDelta {
                                    index,
                                    delta: partial.to_string(),
                                });
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(thinking) = delta
                                .get("thinking")
                                .and_then(Value::as_str)
                                .filter(|thinking| !thinking.is_empty())
                            {
                                emit(ModelEvent::ReasoningDelta {
                                    text: thinking.to_string(),
                                    signature: None,
                                });
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(signature) = delta.get("signature").and_then(Value::as_str)
                            {
                                emit(ModelEvent::ReasoningDelta {
                                    text: String::new(),
                                    signature: Some(signature.to_string()),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(usage) = value.get("usage") {
                    self.read_usage(usage);
                    emit(ModelEvent::Usage(self.usage()));
                }
                if !self.finish_emitted
                    && let Some(reason) = value
                        .get("delta")
                        .and_then(|delta| delta.get("stop_reason"))
                        .and_then(Value::as_str)
                {
                    emit(ModelEvent::Finish {
                        reason: stop_reason(reason),
                    });
                    self.finish_emitted = true;
                }
            }
            "message_stop" => {
                if !self.finish_emitted {
                    emit(ModelEvent::Finish {
                        reason: FinishReason::Other,
                    });
                    self.finish_emitted = true;
                }
                return Ok(Flow::Done);
            }
            "error" => return Err(provider_error(value)),
            // `ping`, `content_block_stop` and unknown future events.
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn read_usage(&mut self, usage: &Value) {
        if let Some(input) = usage.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = input;
        }
        if let Some(output) = usage.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = self.output_tokens.max(output);
        }
        if let Some(cache_read) = usage.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read = Some(cache_read);
        }
        if let Some(cache_write) = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
        {
            self.cache_write = Some(cache_write);
        }
    }

    fn usage(&self) -> Usage {
        Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            reasoning: None,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
        }
    }
}

fn stop_reason(reason: &str) -> FinishReason {
    match reason {
        "end_turn" | "stop_sequence" => FinishReason::Stop,
        "max_tokens" => FinishReason::Length,
        "tool_use" => FinishReason::ToolCalls,
        "refusal" => FinishReason::ContentFilter,
        _ => FinishReason::Other,
    }
}
