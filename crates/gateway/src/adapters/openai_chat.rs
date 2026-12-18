//! OpenAI Chat Completions adapter (NVIDIA, OpenRouter, custom).

use std::collections::BTreeSet;

use reqwest::Client;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::AuthKind;
use zeroize::Zeroizing;

use crate::error::GatewayError;
use crate::providers::Provider;
use crate::types::{
    FinishReason, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice, ToolKindIr, ToolSpec,
    Usage,
};

use super::{Flow, StreamTimeouts, drive_sse, parse_json, provider_error, send};

pub(crate) async fn stream(
    client: &Client,
    provider: &Provider,
    request: &ModelRequest,
    key: Zeroizing<String>,
    timeouts: StreamTimeouts,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let body = request_body(provider, request);
    let mut builder = client.post(provider.chat_completions_url()).json(&body);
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
    let mut state = ChatState::default();
    let mut on_event = |event: &crate::sse::SseEvent| -> Result<Flow, GatewayError> {
        if event.data.trim() == "[DONE]" {
            return Ok(Flow::Done);
        }
        let value = parse_json(&event.data)?;
        state.dispatch(&value, &mut *emit)?;
        Ok(Flow::Continue)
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
pub fn request_body(provider: &Provider, request: &ModelRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model.model_id.as_str()));
    let mut messages = Vec::new();
    if !request.system.is_empty() {
        messages.push(json!({"role": "system", "content": request.system}));
    }
    for message in &request.messages {
        push_messages(&mut messages, message);
    }
    body.insert("messages".into(), Value::Array(messages));
    body.insert("stream".into(), Value::Bool(true));
    if provider.include_usage {
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    // `none` is sent as "no tools offered" instead of `tool_choice: "none"`:
    // some OpenAI-compatible upstreams (api.meta.ai) accept only "auto" and
    // reject the request with 400, which broke compaction and the last-step
    // call. Without `tools` the model cannot call one either way.
    if request.tools.is_empty() || request.tool_choice == ToolChoice::None {
        if !matches!(request.tool_choice, ToolChoice::Auto | ToolChoice::None) {
            body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
        }
    } else {
        body.insert("tools".into(), tools(&request.tools));
        body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
    }
    if let Some(max_tokens) = request.max_output_tokens {
        body.insert("max_tokens".into(), json!(max_tokens));
    }
    if !request.stop.is_empty() {
        // OpenAI Chat Completions accepts at most 4 stop sequences.
        let stop = if request.stop.len() > 4 {
            #[cfg(debug_assertions)]
            eprintln!(
                "windagent-gateway: openai_chat upstream caps stop sequences at 4 (truncating {} -> 4)",
                request.stop.len()
            );
            &request.stop[..4]
        } else {
            &request.stop[..]
        };
        body.insert("stop".into(), json!(stop));
    }
    if let Some(temperature) = request.temperature {
        body.insert("temperature".into(), json!(temperature));
    }
    if let Some(effort) = request.reasoning_effort {
        body.insert("reasoning_effort".into(), json!(effort.as_str()));
    }
    Value::Object(body)
}

fn push_messages(messages: &mut Vec<Value>, message: &Message) {
    match message.role {
        Role::User => {
            messages.push(json!({"role": "user", "content": user_content(message)}));
        }
        Role::Assistant => {
            let mut entry = Map::new();
            entry.insert("role".into(), json!("assistant"));
            let text = joined_text(message);
            let calls: Vec<Value> = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::ToolCall {
                        id,
                        name,
                        arguments_json,
                    } => Some(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": if arguments_json.trim().is_empty() { "{}" } else { arguments_json },
                        },
                    })),
                    _ => None,
                })
                .collect();
            if !text.is_empty() || calls.is_empty() {
                entry.insert("content".into(), json!(text));
            } else {
                entry.insert("content".into(), Value::Null);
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
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_call_id,
                        "content": content,
                    }));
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

fn user_content(message: &Message) -> Value {
    if !message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Image { .. }))
    {
        return json!(joined_text(message));
    }
    Value::Array(
        message
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(json!({"type": "text", "text": text})),
                Part::Image { media_type, source } => Some(json!({
                    "type": "image_url",
                    "image_url": {"url": crate::translate::apply_patch::image_url(media_type, source)},
                })),
                _ => None,
            })
            .collect(),
    )
}

fn tools(tools: &[ToolSpec]) -> Value {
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

fn tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Named(name) => json!({"type": "function", "function": {"name": name}}),
    }
}

/// Shared by `stream()` and the translation conformance tests so both decode a
/// frame identically.
#[doc(hidden)]
#[derive(Default)]
pub struct ChatState {
    started: bool,
    finish_emitted: bool,
    tool_started: BTreeSet<u32>,
}

impl ChatState {
    #[doc(hidden)]
    pub fn finish_emitted(&self) -> bool {
        self.finish_emitted
    }

    #[doc(hidden)]
    pub fn dispatch(
        &mut self,
        value: &Value,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<(), GatewayError> {
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(provider_error(error));
        }

        if !self.started {
            let request_id = value.get("id").and_then(Value::as_str);
            let model = value.get("model").and_then(Value::as_str);
            if request_id.is_some() || model.is_some() {
                emit(ModelEvent::Started {
                    provider_request_id: request_id.map(str::to_string),
                    model_actual: model.map(str::to_string),
                });
                self.started = true;
            }
        }

        if let Some(choices) = value.get("choices").and_then(Value::as_array) {
            for choice in choices {
                self.delta(choice.get("delta"), &mut *emit);
                if !self.finish_emitted
                    && let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                {
                    emit(ModelEvent::Finish {
                        reason: finish_reason(reason),
                    });
                    self.finish_emitted = true;
                }
            }
        }

        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null())
            && let Some(usage) = chat_usage(usage)
        {
            emit(ModelEvent::Usage(usage));
        }
        Ok(())
    }

    fn delta(&mut self, delta: Option<&Value>, emit: &mut (dyn FnMut(ModelEvent) + Send)) {
        let Some(delta) = delta else {
            return;
        };
        if let Some(content) = delta.get("content").and_then(Value::as_str)
            && !content.is_empty()
        {
            emit(ModelEvent::TextDelta(content.to_string()));
        }
        for field in ["reasoning", "reasoning_content"] {
            if let Some(reasoning) = delta.get(field).and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                emit(ModelEvent::ReasoningDelta {
                    text: reasoning.to_string(),
                    signature: None,
                });
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                let id = call.get("id").and_then(Value::as_str);
                let function = call.get("function");
                let name = function
                    .and_then(|function| function.get("name"))
                    .and_then(Value::as_str);
                let arguments = function
                    .and_then(|function| function.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if (id.is_some() || name.is_some() || !arguments.is_empty())
                    && self.tool_started.insert(index)
                {
                    emit(ModelEvent::ToolCallStart {
                        index,
                        id: id.unwrap_or_default().to_string(),
                        name: name.unwrap_or_default().to_string(),
                    });
                }
                if !arguments.is_empty() {
                    emit(ModelEvent::ToolCallArgsDelta {
                        index,
                        delta: arguments.to_string(),
                    });
                }
            }
        }
    }
}

fn finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Other,
    }
}

fn chat_usage(value: &Value) -> Option<Usage> {
    value.as_object()?;
    let field = |path: &[&str]| -> Option<u64> {
        let mut current = value;
        for key in path {
            current = current.get(*key)?;
        }
        current.as_u64()
    };
    Some(Usage {
        input: field(&["prompt_tokens"]).unwrap_or(0),
        output: field(&["completion_tokens"]).unwrap_or(0),
        reasoning: field(&["completion_tokens_details", "reasoning_tokens"]),
        cache_read: field(&["prompt_tokens_details", "cached_tokens"]),
        cache_write: field(&["prompt_tokens_details", "cache_write_tokens"]),
    })
}
