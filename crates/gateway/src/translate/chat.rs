// Portions adapted from archgw hermesllm (Apache-2.0), commit 72d42fc.
//! OpenAI Chat Completions as a client protocol.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::types::{
    FinishReason, Message, ModelEvent, Part, ReasoningEffort, Role, ToolChoice, ToolKindIr,
    ToolSpec, Usage,
};

use super::{
    Collected, DecodeContext, DecodedRequest, Frame, ResponseContext, TranslateError, generated_id,
    timestamp,
};

pub fn decode_request(
    value: &Value,
    context: &DecodeContext,
) -> Result<DecodedRequest, TranslateError> {
    if !value.is_object() {
        return Err(TranslateError::Invalid {
            field: "body",
            message: "expected a JSON object".into(),
        });
    }
    let mut system = String::new();
    let mut messages = Vec::new();
    for entry in value
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match entry.get("role").and_then(Value::as_str) {
            Some("system" | "developer") => {
                let text = text_content(entry.get("content"));
                if !text.is_empty() {
                    if !system.is_empty() {
                        system.push('\n');
                    }
                    system.push_str(&text);
                }
            }
            Some("assistant") => {
                let mut parts = Vec::new();
                let text = text_content(entry.get("content"));
                if !text.is_empty() {
                    parts.push(Part::Text(text));
                }
                for field in ["reasoning_content", "reasoning"] {
                    if let Some(text) = entry
                        .get(field)
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        parts.push(Part::Reasoning {
                            text: text.to_string(),
                            signature: None,
                        });
                        break;
                    }
                }
                for call in entry
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let function = call.get("function");
                    parts.push(Part::ToolCall {
                        id: call
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: function
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        arguments_json: function
                            .and_then(|function| function.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string(),
                    });
                }
                if !parts.is_empty() {
                    messages.push(Message {
                        role: Role::Assistant,
                        parts,
                    });
                }
            }
            Some("tool") => {
                let tool_call_id = entry
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                messages.push(Message {
                    role: Role::Tool,
                    parts: vec![Part::ToolResult {
                        tool_call_id,
                        content: text_content(entry.get("content")),
                        is_error: false,
                    }],
                });
            }
            _ => {
                let parts = content_parts(entry.get("content"));
                if !parts.is_empty() {
                    messages.push(Message {
                        role: Role::User,
                        parts,
                    });
                }
            }
        }
    }

    let mut tools = Vec::new();
    for tool in value
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(function) = tool.get("function") else {
            continue;
        };
        let Some(name) = function.get("name").and_then(Value::as_str) else {
            continue;
        };
        tools.push(ToolSpec {
            name: name.to_string(),
            description: function
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parameters: function
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            kind: ToolKindIr::Function,
        });
    }

    let request = crate::types::ModelRequest {
        call_id: context.call_id.clone(),
        model: context.model.clone(),
        system,
        messages,
        tools,
        tool_choice: tool_choice(value.get("tool_choice")),
        max_output_tokens: value
            .get("max_completion_tokens")
            .or_else(|| value.get("max_tokens"))
            .and_then(Value::as_u64)
            .and_then(|tokens| u32::try_from(tokens).ok()),
        temperature: value
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|temperature| temperature as f32),
        reasoning_effort: value
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .and_then(reasoning_effort),
        stop: stop_sequences(value.get("stop")),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    Ok(DecodedRequest {
        request,
        stream: value
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        model_alias: context.model_alias.clone(),
    })
}

fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text").and_then(Value::as_str).filter(|_| {
                    matches!(
                        part.get("type").and_then(Value::as_str),
                        None | Some("text" | "input_text" | "output_text")
                    )
                })
            })
            .collect(),
        _ => String::new(),
    }
}

fn content_parts(content: Option<&Value>) -> Vec<Part> {
    match content {
        Some(Value::String(text)) if !text.is_empty() => vec![Part::Text(text.clone())],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text" | "input_text" | "output_text") => part
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(|text| Part::Text(text.to_string())),
                Some("image_url") => part
                    .get("image_url")
                    .and_then(|image| image_part(image.get("url").unwrap_or(image))),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn image_part(url: &Value) -> Option<Part> {
    let url = url.as_str()?;
    if let Some((media_type, data)) = super::apply_patch::parse_data_url(url) {
        return Some(Part::Image {
            media_type,
            source: crate::types::ImageSource::Base64(data),
        });
    }
    Some(Part::Image {
        media_type: String::new(),
        source: crate::types::ImageSource::Url(url.to_string()),
    })
}

fn tool_choice(value: Option<&Value>) -> ToolChoice {
    match value {
        Some(Value::String(choice)) => match choice.as_str() {
            "none" => ToolChoice::None,
            "required" => ToolChoice::Required,
            _ => ToolChoice::Auto,
        },
        Some(value) => {
            let name = value
                .get("function")
                .and_then(|function| function.get("name"))
                .or_else(|| value.get("name"))
                .and_then(Value::as_str);
            match name {
                Some(name) => ToolChoice::Named(name.to_string()),
                None => ToolChoice::Auto,
            }
        }
        None => ToolChoice::Auto,
    }
}

fn stop_sequences(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(stop)) => vec![stop.clone()],
        Some(Value::Array(stops)) => stops
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn reasoning_effort(effort: &str) -> Option<ReasoningEffort> {
    match effort {
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        _ => None,
    }
}

#[must_use]
pub fn encode_response(context: &ResponseContext<'_>, events: &[ModelEvent]) -> Value {
    let collected = Collected::collect(events);
    let id = collected
        .provider_request_id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| generated_id("chatcmpl_"));
    let mut message = Map::new();
    message.insert("role".into(), json!("assistant"));
    let tool_calls: Vec<Value> = collected
        .blocks
        .iter()
        .filter_map(|block| match block {
            super::Block::ToolCall {
                id,
                name,
                arguments,
            } => Some(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if arguments.is_empty() { "{}" } else { arguments },
                },
            })),
            _ => None,
        })
        .collect();
    let text = collected.text();
    if tool_calls.is_empty() {
        message.insert("content".into(), json!(text));
    } else {
        message.insert(
            "content".into(),
            if text.is_empty() {
                Value::Null
            } else {
                json!(text)
            },
        );
        message.insert("tool_calls".into(), Value::Array(tool_calls));
    }
    if let Some(reasoning) = collected.reasoning() {
        message.insert("reasoning_content".into(), json!(reasoning));
    }

    json!({
        "id": id,
        "object": "chat.completion",
        "created": timestamp(),
        "model": context.model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": finish_reason(collected.effective_finish()),
        }],
        "usage": usage_value(&collected.usage),
    })
}

fn finish_reason(reason: Option<FinishReason>) -> &'static str {
    match reason {
        Some(FinishReason::Length) => "length",
        Some(FinishReason::ToolCalls) => "tool_calls",
        Some(FinishReason::ContentFilter) => "content_filter",
        _ => "stop",
    }
}

pub(crate) fn usage_value(usage: &Usage) -> Value {
    let mut value = json!({
        "prompt_tokens": usage.input,
        "completion_tokens": usage.output,
        "total_tokens": usage.input.saturating_add(usage.output),
    });
    if let Some(cached) = usage.cache_read {
        value["prompt_tokens_details"] = json!({"cached_tokens": cached});
    }
    if let Some(reasoning) = usage.reasoning {
        value["completion_tokens_details"] = json!({"reasoning_tokens": reasoning});
    }
    value
}

/// Incremental Chat Completions stream: role, deltas, finish, usage, `[DONE]`.
/// Feed every event to [`encode`](Self::encode); call [`finish`](Self::finish)
/// when the upstream stream ends and [`error`](Self::error) on a mid-stream
/// failure.
pub struct StreamEncoder {
    model: String,
    id: Option<String>,
    created: u64,
    started: bool,
    tool_indexes: BTreeMap<u32, u32>,
    next_tool: u32,
    finish: Option<FinishReason>,
    usage: Option<Usage>,
    done: bool,
}

impl StreamEncoder {
    #[must_use]
    pub fn new(context: &ResponseContext<'_>) -> Self {
        Self {
            model: context.model.to_string(),
            id: None,
            created: timestamp(),
            started: false,
            tool_indexes: BTreeMap::new(),
            next_tool: 0,
            finish: None,
            usage: None,
            done: false,
        }
    }

    pub fn encode(&mut self, event: &ModelEvent) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        if let ModelEvent::Started {
            provider_request_id,
            ..
        } = event
        {
            if let Some(id) = provider_request_id.as_deref().filter(|id| !id.is_empty()) {
                self.id = Some(id.to_string());
            }
            return self.start();
        }
        let mut frames = self.start();
        match event {
            ModelEvent::TextDelta(text) if !text.is_empty() => {
                frames.push(self.chunk(json!({"content": text}), Value::Null));
            }
            ModelEvent::ReasoningDelta { text, .. } if !text.is_empty() => {
                frames.push(self.chunk(json!({"reasoning_content": text}), Value::Null));
            }
            ModelEvent::ToolCallStart { index, id, name } => {
                let client = self.client_tool_index(*index);
                frames.push(self.chunk(
                    json!({"tool_calls": [{
                        "index": client,
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": ""},
                    }]}),
                    Value::Null,
                ));
            }
            ModelEvent::ToolCallArgsDelta { index, delta } if !delta.is_empty() => {
                let client = self.client_tool_index(*index);
                frames.push(self.chunk(
                    json!({"tool_calls": [{
                        "index": client,
                        "function": {"arguments": delta},
                    }]}),
                    Value::Null,
                ));
            }
            ModelEvent::Usage(usage) => match &mut self.usage {
                Some(current) => current.merge(usage),
                None => self.usage = Some(*usage),
            },
            ModelEvent::Finish { reason } if self.finish.is_none() => {
                self.finish = Some(*reason);
            }
            _ => {}
        }
        frames
    }

    /// Closes the stream: finish chunk, final usage chunk, `[DONE]`.
    pub fn finish(&mut self) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut frames = self.start();
        frames.push(self.chunk(json!({}), json!(finish_reason(self.effective_finish()))));
        if let Some(usage) = &self.usage {
            frames.push(self.usage_chunk(usage));
        }
        frames.push(Frame::Done);
        frames
    }

    pub fn error(&mut self, error: &crate::error::GatewayError) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        vec![Frame::data(super::errors::chat_payload(error))]
    }

    fn start(&mut self) -> Vec<Frame> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        if self.id.is_none() {
            self.id = Some(generated_id("chatcmpl_"));
        }
        vec![self.chunk(json!({"role": "assistant"}), Value::Null)]
    }

    fn chunk(&self, delta: Value, finish: Value) -> Frame {
        Frame::data(json!({
            "id": self.id.as_deref().unwrap_or_default(),
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish,
            }],
        }))
    }

    fn usage_chunk(&self, usage: &Usage) -> Frame {
        Frame::data(json!({
            "id": self.id.as_deref().unwrap_or_default(),
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [],
            "usage": usage_value(usage),
        }))
    }

    fn client_tool_index(&mut self, index: u32) -> u32 {
        if let Some(client) = self.tool_indexes.get(&index) {
            return *client;
        }
        let client = self.next_tool;
        self.next_tool += 1;
        self.tool_indexes.insert(index, client);
        client
    }

    fn effective_finish(&self) -> Option<FinishReason> {
        match self.finish {
            Some(FinishReason::Stop) if !self.tool_indexes.is_empty() => {
                Some(FinishReason::ToolCalls)
            }
            other => other,
        }
    }
}
