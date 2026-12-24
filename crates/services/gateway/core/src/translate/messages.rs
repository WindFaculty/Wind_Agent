// Portions adapted from archgw hermesllm (Apache-2.0), commit 72d42fc.
//! Anthropic Messages as a client protocol.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::types::{
    FinishReason, Message, ModelEvent, Part, ReasoningEffort, Role, ToolChoice, ToolKindIr,
    ToolSpec, Usage,
};

use super::{
    Collected, DecodeContext, DecodedRequest, Frame, ResponseContext, TranslateError, upstream_id,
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
    match value.get("system") {
        Some(Value::String(text)) => system.push_str(text),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty());
                if let Some(text) = text {
                    if !system.is_empty() {
                        system.push('\n');
                    }
                    system.push_str(text);
                }
            }
        }
        _ => {}
    }

    let mut messages = Vec::new();
    for entry in value
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = match entry.get("role").and_then(Value::as_str) {
            Some("assistant") => Role::Assistant,
            _ => Role::User,
        };
        let mut parts = Vec::new();
        match entry.get("content") {
            Some(Value::String(text)) if !text.is_empty() => {
                parts.push(Part::Text(text.clone()));
            }
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    if let Some(part) = content_block(block) {
                        parts.push(part);
                    }
                }
            }
            _ => {}
        }
        if parts.is_empty() {
            continue;
        }
        if role == Role::Assistant {
            messages.push(Message { role, parts });
            continue;
        }
        // Tool results are their own canonical role; keep them before the
        // remaining user text so Chat upstreams see tool -> user ordering.
        let mut pending = Vec::new();
        for part in parts {
            if matches!(part, Part::ToolResult { .. }) {
                if !pending.is_empty() {
                    messages.push(Message {
                        role: Role::User,
                        parts: std::mem::take(&mut pending),
                    });
                }
                messages.push(Message {
                    role: Role::Tool,
                    parts: vec![part],
                });
            } else {
                pending.push(part);
            }
        }
        if !pending.is_empty() {
            messages.push(Message {
                role: Role::User,
                parts: pending,
            });
        }
    }

    let mut tools = Vec::new();
    for tool in value
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(name), Some(parameters)) = (
            tool.get("name").and_then(Value::as_str),
            tool.get("input_schema").filter(|schema| schema.is_object()),
        ) else {
            // Anthropic server tools (web search, computer use) carry no input
            // schema; P4 case 1 showed strict decoders must not reject them.
            continue;
        };
        tools.push(ToolSpec {
            name: name.to_string(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parameters: parameters.clone(),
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
            .get("max_tokens")
            .and_then(Value::as_u64)
            .and_then(|tokens| u32::try_from(tokens).ok()),
        temperature: value
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|temperature| temperature as f32),
        reasoning_effort: value
            .get("thinking")
            .and_then(|thinking| thinking.get("budget_tokens"))
            .and_then(Value::as_u64)
            .map(|budget| match budget {
                0..=2048 => ReasoningEffort::Low,
                2049..=8192 => ReasoningEffort::Medium,
                _ => ReasoningEffort::High,
            }),
        stop: value
            .get("stop_sequences")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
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

fn content_block(block: &Value) -> Option<Part> {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| Part::Text(text.to_string())),
        Some("image") => {
            let source = block.get("source")?;
            match source.get("type").and_then(Value::as_str) {
                Some("base64") => Some(Part::Image {
                    media_type: source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_string(),
                    source: crate::types::ImageSource::Base64(
                        source.get("data").and_then(Value::as_str)?.to_string(),
                    ),
                }),
                Some("url") => Some(Part::Image {
                    media_type: String::new(),
                    source: crate::types::ImageSource::Url(
                        source.get("url").and_then(Value::as_str)?.to_string(),
                    ),
                }),
                _ => None,
            }
        }
        Some("thinking") => Some(Part::Reasoning {
            text: block
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            signature: block
                .get("signature")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        Some("tool_use") => Some(Part::ToolCall {
            id: block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            arguments_json: block
                .get("input")
                .map(super::apply_patch::arguments_json)
                .unwrap_or_else(|| "{}".to_string()),
        }),
        Some("tool_result") => Some(Part::ToolResult {
            tool_call_id: block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            content: tool_result_text(block.get("content")),
            is_error: block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        // `redacted_thinking`, server tool calls and future block types have no
        // canonical form; keep decoding the rest of the message.
        _ => None,
    }
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect(),
        Some(other) => super::apply_patch::arguments_json(other),
        None => String::new(),
    }
}

fn tool_choice(value: Option<&Value>) -> ToolChoice {
    let Some(value) = value else {
        return ToolChoice::Auto;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("none") => ToolChoice::None,
        Some("any") => ToolChoice::Required,
        Some("tool") => value
            .get("name")
            .and_then(Value::as_str)
            .map_or(ToolChoice::Auto, |name| ToolChoice::Named(name.to_string())),
        _ => ToolChoice::Auto,
    }
}

#[must_use]
pub fn encode_response(context: &ResponseContext<'_>, events: &[ModelEvent]) -> Value {
    let collected = Collected::collect(events);
    let id = upstream_id("msg_", collected.provider_request_id.as_deref());
    let content: Vec<Value> = collected
        .blocks
        .iter()
        .filter_map(|block| match block {
            super::Block::Reasoning { text, signature } => {
                let mut entry = json!({"type": "thinking", "thinking": text});
                if let Some(signature) = signature {
                    entry["signature"] = json!(signature);
                }
                Some(entry)
            }
            super::Block::Text(text) if !text.is_empty() => {
                Some(json!({"type": "text", "text": text}))
            }
            super::Block::ToolCall {
                id,
                name,
                arguments,
            } => {
                let input: Value = serde_json::from_str(arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                Some(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }))
            }
            _ => None,
        })
        .collect();

    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": context.model,
        "content": content,
        "stop_reason": stop_reason(collected.effective_finish()),
        "stop_sequence": Value::Null,
        "usage": usage_value(&collected.usage),
    })
}

fn stop_reason(reason: Option<FinishReason>) -> Value {
    match reason {
        Some(FinishReason::Length) => json!("max_tokens"),
        Some(FinishReason::ToolCalls) => json!("tool_use"),
        Some(FinishReason::ContentFilter) => json!("refusal"),
        Some(FinishReason::Stop | FinishReason::Other) => json!("end_turn"),
        None => Value::Null,
    }
}

pub(crate) fn usage_value(usage: &Usage) -> Value {
    let mut value = json!({
        "input_tokens": usage.input,
        "output_tokens": usage.output,
    });
    if let Some(cache_read) = usage.cache_read {
        value["cache_read_input_tokens"] = json!(cache_read);
    }
    if let Some(cache_write) = usage.cache_write {
        value["cache_creation_input_tokens"] = json!(cache_write);
    }
    value
}

enum OpenBlock {
    Reasoning { index: u32 },
    Text { index: u32 },
    Tool { index: u32 },
}

impl OpenBlock {
    fn index(&self) -> u32 {
        match self {
            Self::Reasoning { index } | Self::Text { index } | Self::Tool { index, .. } => *index,
        }
    }
}

/// Incremental Messages stream: one open block at a time, usage held for the
/// final `message_delta`. Call `finish` at upstream end and `error` on a
/// mid-stream failure.
pub struct StreamEncoder {
    model: String,
    provider_request_id: Option<String>,
    started: bool,
    next_index: u32,
    current: Option<OpenBlock>,
    tool_indexes: BTreeMap<u32, u32>,
    finish: Option<FinishReason>,
    usage: Usage,
    done: bool,
}

impl StreamEncoder {
    #[must_use]
    pub fn new(context: &ResponseContext<'_>) -> Self {
        Self {
            model: context.model.to_string(),
            provider_request_id: None,
            started: false,
            next_index: 0,
            current: None,
            tool_indexes: BTreeMap::new(),
            finish: None,
            usage: Usage::default(),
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
            if self.provider_request_id.is_none() {
                self.provider_request_id = provider_request_id.clone();
            }
            return self.start();
        }
        let mut frames = self.start();
        match event {
            ModelEvent::ReasoningDelta { text, signature } => {
                if text.is_empty() && signature.is_none() {
                    return frames;
                }
                let index = self.open_reasoning(&mut frames);
                if !text.is_empty() {
                    frames.push(Frame::event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": {"type": "thinking_delta", "thinking": text},
                        }),
                    ));
                }
                if let Some(signature) = signature {
                    frames.push(Frame::event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": {"type": "signature_delta", "signature": signature},
                        }),
                    ));
                }
            }
            ModelEvent::TextDelta(text) if !text.is_empty() => {
                let index = self.open_text(&mut frames);
                frames.push(Frame::event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": {"type": "text_delta", "text": text},
                    }),
                ));
            }
            ModelEvent::ToolCallStart { index, id, name } => {
                if !self.tool_indexes.contains_key(index) {
                    self.open_tool(&mut frames, *index, id, name);
                }
            }
            ModelEvent::ToolCallArgsDelta { index, delta } if !delta.is_empty() => {
                if !self.tool_indexes.contains_key(index) {
                    self.open_tool(&mut frames, *index, "", "");
                }
                let block = self.tool_indexes[index];
                if let Some(OpenBlock::Tool { index: current, .. }) = &self.current
                    && *current == block
                {
                    frames.push(Frame::event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": block,
                            "delta": {"type": "input_json_delta", "partial_json": delta},
                        }),
                    ));
                }
            }
            ModelEvent::Usage(usage) => self.usage.merge(usage),
            ModelEvent::Finish { reason } if self.finish.is_none() => {
                self.finish = Some(*reason);
            }
            _ => {}
        }
        frames
    }

    /// Closes the open block, then emits `message_delta` (final usage) and
    /// `message_stop`.
    pub fn finish(&mut self) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut frames = self.start();
        if let Some(block) = self.current.take() {
            frames.push(Frame::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": block.index()}),
            ));
        }
        let finish = match self.finish {
            Some(FinishReason::Stop) if !self.tool_indexes.is_empty() => FinishReason::ToolCalls,
            other => other.unwrap_or(FinishReason::Other),
        };
        frames.push(Frame::event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": stop_reason(Some(finish)), "stop_sequence": Value::Null},
                "usage": usage_value(&self.usage),
            }),
        ));
        frames.push(Frame::event(
            "message_stop",
            json!({"type": "message_stop"}),
        ));
        frames
    }

    pub fn error(&mut self, error: &crate::error::GatewayError) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        vec![Frame::event(
            "error",
            super::errors::messages_payload(error),
        )]
    }

    fn start(&mut self) -> Vec<Frame> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        vec![Frame::event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": upstream_id("msg_", self.provider_request_id.as_deref()),
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {"input_tokens": 0, "output_tokens": 0},
                },
            }),
        )]
    }

    fn close_block(&mut self, frames: &mut Vec<Frame>) {
        if let Some(block) = self.current.take() {
            frames.push(Frame::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": block.index()}),
            ));
        }
    }

    fn open_reasoning(&mut self, frames: &mut Vec<Frame>) -> u32 {
        if let Some(OpenBlock::Reasoning { index }) = &self.current {
            return *index;
        }
        self.close_block(frames);
        let index = self.next_index;
        self.next_index += 1;
        frames.push(Frame::event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {"type": "thinking", "thinking": ""},
            }),
        ));
        self.current = Some(OpenBlock::Reasoning { index });
        index
    }

    fn open_text(&mut self, frames: &mut Vec<Frame>) -> u32 {
        if let Some(OpenBlock::Text { index }) = &self.current {
            return *index;
        }
        self.close_block(frames);
        let index = self.next_index;
        self.next_index += 1;
        frames.push(Frame::event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {"type": "text", "text": ""},
            }),
        ));
        self.current = Some(OpenBlock::Text { index });
        index
    }

    fn open_tool(&mut self, frames: &mut Vec<Frame>, canonical: u32, id: &str, name: &str) {
        self.close_block(frames);
        let index = self.next_index;
        self.next_index += 1;
        self.tool_indexes.insert(canonical, index);
        frames.push(Frame::event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}},
            }),
        ));
        self.current = Some(OpenBlock::Tool { index });
    }
}
