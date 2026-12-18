//! OpenAI Responses adapter.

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
    let body = request_body(request);
    let mut builder = client.post(provider.responses_url()).json(&body);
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
    let mut state = ResponseState::default();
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
        state.dispatch(&kind, &value, &mut *emit)?;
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
pub fn request_body(request: &ModelRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model.model_id.as_str()));
    if !request.system.is_empty() {
        body.insert("instructions".into(), json!(request.system));
    }
    let mut input = Vec::new();
    for message in &request.messages {
        push_message(&mut input, message);
    }
    body.insert("input".into(), Value::Array(input));
    body.insert("stream".into(), Value::Bool(true));
    if request.tools.is_empty() {
        if request.tool_choice != ToolChoice::Auto {
            body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
        }
    } else {
        body.insert("tools".into(), tools(&request.tools));
        body.insert("tool_choice".into(), tool_choice(&request.tool_choice));
    }
    if let Some(max_output) = request.max_output_tokens {
        body.insert("max_output_tokens".into(), json!(max_output));
    }
    if let Some(temperature) = request.temperature {
        body.insert("temperature".into(), json!(temperature));
    }
    if let Some(effort) = request.reasoning_effort {
        body.insert("reasoning".into(), json!({"effort": effort.as_str()}));
    }
    Value::Object(body)
}

fn push_message(input: &mut Vec<Value>, message: &Message) {
    match message.role {
        Role::User => {
            let content: Vec<Value> = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(json!({"type": "input_text", "text": text})),
                    Part::Image { media_type, source } => Some(json!({
                        "type": "input_image",
                        "image_url": crate::translate::apply_patch::image_url(media_type, source),
                    })),
                    _ => None,
                })
                .collect();
            input.push(json!({
                "role": "user",
                "content": if content.is_empty() {
                    vec![json!({"type": "input_text", "text": ""})]
                } else {
                    content
                },
            }));
        }
        Role::Assistant => {
            let text = joined_text(message);
            if !text.is_empty() {
                input.push(json!({
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": text}],
                }));
            }
            for part in &message.parts {
                if let Part::ToolCall {
                    id,
                    name,
                    arguments_json,
                } = part
                {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": if arguments_json.trim().is_empty() { "{}" } else { arguments_json },
                    }));
                }
            }
        }
        Role::Tool => {
            for part in &message.parts {
                if let Part::ToolResult {
                    tool_call_id,
                    content,
                    ..
                } = part
                {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_call_id,
                        "output": content,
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

fn tools(tools: &[ToolSpec]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| match &tool.kind {
                ToolKindIr::Function => json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }),
                ToolKindIr::Custom { format } => {
                    let mut entry = json!({
                        "type": "custom",
                        "name": tool.name,
                        "description": tool.description,
                    });
                    if let Some(format) = format {
                        entry["format"] = format.clone();
                    }
                    entry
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
        ToolChoice::Named(name) => json!({"type": "function", "name": name}),
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct ResponseState {
    started: bool,
    finish_emitted: bool,
    tool_started: BTreeSet<u32>,
    arguments_seen: BTreeSet<u32>,
}

impl ResponseState {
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
    ) -> Result<(), GatewayError> {
        match kind {
            "response.created" | "response.in_progress" => {
                self.started(value, emit);
            }
            "response.output_item.added" => {
                self.started(value, emit);
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                if let Some(item) = value.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                    && self.tool_started.insert(index)
                {
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                    emit(ModelEvent::ToolCallStart {
                        index,
                        id: id.to_string(),
                        name: name.to_string(),
                    });
                }
            }
            "response.output_item.done" => {
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                if let Some(item) = value.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    if self.tool_started.insert(index) {
                        let id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                        emit(ModelEvent::ToolCallStart {
                            index,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                    }
                    if !self.arguments_seen.contains(&index)
                        && let Some(arguments) = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .filter(|arguments| !arguments.is_empty())
                    {
                        emit(ModelEvent::ToolCallArgsDelta {
                            index,
                            delta: arguments.to_string(),
                        });
                    }
                }
            }
            "response.output_text.delta" => {
                self.started(value, emit);
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    emit(ModelEvent::TextDelta(delta.to_string()));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    emit(ModelEvent::ReasoningDelta {
                        text: delta.to_string(),
                        signature: None,
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let index = value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    self.arguments_seen.insert(index);
                    emit(ModelEvent::ToolCallArgsDelta {
                        index,
                        delta: delta.to_string(),
                    });
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(response) = value.get("response") {
                    if let Some(usage) = response.get("usage").and_then(responses_usage) {
                        emit(ModelEvent::Usage(usage));
                    }
                    if !self.finish_emitted {
                        emit(ModelEvent::Finish {
                            reason: completed_reason(response),
                        });
                        self.finish_emitted = true;
                    }
                }
            }
            "response.failed" => {
                let payload = value.get("response").unwrap_or(value);
                if let Some(error) = payload.get("error") {
                    return Err(provider_error(error));
                }
                return Err(provider_error(value));
            }
            "error" => return Err(provider_error(value)),
            _ => {
                self.started(value, emit);
            }
        }
        Ok(())
    }

    fn started(&mut self, value: &Value, emit: &mut (dyn FnMut(ModelEvent) + Send)) {
        if self.started {
            return;
        }
        let response = value.get("response").unwrap_or(value);
        let request_id = response.get("id").and_then(Value::as_str);
        let model = response.get("model").and_then(Value::as_str);
        if request_id.is_some() || model.is_some() {
            emit(ModelEvent::Started {
                provider_request_id: request_id.map(str::to_string),
                model_actual: model.map(str::to_string),
            });
            self.started = true;
        }
    }
}

fn completed_reason(response: &Value) -> FinishReason {
    if response.get("status").and_then(Value::as_str) == Some("incomplete") {
        let reason = response
            .get("incomplete_details")
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str);
        return if reason == Some("max_output_tokens") {
            FinishReason::Length
        } else {
            FinishReason::Other
        };
    }
    let has_function_call = response
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
        });
    if has_function_call {
        FinishReason::ToolCalls
    } else {
        FinishReason::Stop
    }
}

fn responses_usage(usage: &Value) -> Option<Usage> {
    usage.as_object()?;
    let field = |path: &[&str]| -> Option<u64> {
        let mut current = usage;
        for key in path {
            current = current.get(*key)?;
        }
        current.as_u64()
    };
    Some(Usage {
        input: field(&["input_tokens"]).unwrap_or(0),
        output: field(&["output_tokens"]).unwrap_or(0),
        reasoning: field(&["output_tokens_details", "reasoning_tokens"]),
        cache_read: field(&["input_tokens_details", "cached_tokens"]),
        cache_write: None,
    })
}
