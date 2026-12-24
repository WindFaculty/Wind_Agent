// Portions adapted from archgw hermesllm (Apache-2.0), commit 72d42fc.
//! OpenAI Responses as a client protocol (Codex).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::types::{
    FinishReason, Message, ModelEvent, Part, ReasoningEffort, Role, ToolChoice, ToolKindIr,
    ToolSpec, Usage,
};

use super::{
    Collected, DecodeContext, DecodedRequest, Frame, ResponseContext, TranslateError, generated_id,
    timestamp, upstream_id,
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
    let mut system = value
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut messages = Vec::new();
    match value.get("input") {
        Some(Value::String(text)) => messages.push(Message {
            role: Role::User,
            parts: vec![Part::Text(text.clone())],
        }),
        Some(Value::Array(items)) => {
            for item in items {
                decode_item(item, &mut system, &mut messages);
            }
        }
        Some(Value::Object(_)) => {
            if let Some(input) = value.get("input") {
                decode_item(input, &mut system, &mut messages);
            }
        }
        _ => {}
    }

    let mut tools = Vec::new();
    for tool in value
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = tool.get("name").and_then(Value::as_str);
        let Some(name) = name else {
            continue;
        };
        match tool.get("type").and_then(Value::as_str) {
            Some("function") => tools.push(ToolSpec {
                name: name.to_string(),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                parameters: tool
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                kind: ToolKindIr::Function,
            }),
            Some("custom") => tools.push(ToolSpec {
                name: name.to_string(),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                parameters: json!({"type": "object", "properties": {}}),
                kind: ToolKindIr::Custom {
                    format: tool.get("format").cloned(),
                },
            }),
            // Hosted tools (web search, file search, computer use) are run by
            // the loopback layer (ADR-G4-004), not forwarded.
            _ => {}
        }
    }

    let request = crate::types::ModelRequest {
        call_id: context.call_id.clone(),
        model: context.model.clone(),
        system,
        messages,
        tools,
        tool_choice: tool_choice(value.get("tool_choice")),
        max_output_tokens: value
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .and_then(|tokens| u32::try_from(tokens).ok()),
        temperature: value
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|temperature| temperature as f32),
        reasoning_effort: value
            .get("reasoning")
            .and_then(|reasoning| reasoning.get("effort"))
            .and_then(Value::as_str)
            .and_then(|effort| match effort {
                "low" | "minimal" => Some(ReasoningEffort::Low),
                "medium" => Some(ReasoningEffort::Medium),
                "high" => Some(ReasoningEffort::High),
                _ => None,
            }),
        stop: value
            .get("stop")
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

fn decode_item(item: &Value, system: &mut String, messages: &mut Vec<Message>) {
    let kind = item.get("type").and_then(Value::as_str);
    match kind {
        Some("function_call") => push_assistant(
            messages,
            Part::ToolCall {
                id: item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                arguments_json: item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_string(),
            },
        ),
        Some("custom_tool_call") => push_assistant(
            messages,
            Part::ToolCall {
                id: item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                arguments_json: super::apply_patch::wrap_custom_input(
                    item.get("input")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
            },
        ),
        Some("function_call_output" | "custom_tool_call_output") => {
            let content = match item.get("output") {
                Some(Value::String(output)) => output.clone(),
                Some(output) => output.to_string(),
                None => String::new(),
            };
            messages.push(Message {
                role: Role::Tool,
                parts: vec![Part::ToolResult {
                    tool_call_id: item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    content,
                    is_error: false,
                }],
            });
        }
        Some("reasoning") => {
            if let Some(text) = reasoning_text(item)
                && !text.is_empty()
            {
                push_assistant(
                    messages,
                    Part::Reasoning {
                        text,
                        signature: None,
                    },
                );
            }
        }
        Some("item_reference" | "web_search_call") => {}
        _ => decode_message(item, system, messages),
    }
}

fn decode_message(item: &Value, system: &mut String, messages: &mut Vec<Message>) {
    let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
    let mut parts = Vec::new();
    match item.get("content") {
        Some(Value::String(text)) if !text.is_empty() => parts.push(Part::Text(text.clone())),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("input_text" | "output_text" | "text" | "summary_text") => {
                        if let Some(text) = block
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                        {
                            parts.push(Part::Text(text.to_string()));
                        }
                    }
                    Some("input_image") => {
                        if let Some(image) = block.get("image_url").and_then(|image| {
                            super::chat::image_part(image.get("url").unwrap_or(image))
                        }) {
                            parts.push(image);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if matches!(role, "system" | "developer") {
        let text: String = parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            if !system.is_empty() {
                system.push('\n');
            }
            system.push_str(&text);
        }
        return;
    }
    if parts.is_empty() {
        return;
    }
    messages.push(Message {
        role: if role == "assistant" {
            Role::Assistant
        } else {
            Role::User
        },
        parts,
    });
}

fn push_assistant(messages: &mut Vec<Message>, part: Part) {
    if let Some(last) = messages.last_mut()
        && last.role == Role::Assistant
    {
        last.parts.push(part);
        return;
    }
    messages.push(Message {
        role: Role::Assistant,
        parts: vec![part],
    });
}

fn reasoning_text(item: &Value) -> Option<String> {
    let summary = item
        .get("summary")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default();
    if !summary.is_empty() {
        return Some(summary);
    }
    item.get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .filter(|text| !text.is_empty())
}

fn tool_choice(value: Option<&Value>) -> ToolChoice {
    match value {
        Some(Value::String(choice)) => match choice.as_str() {
            "none" => ToolChoice::None,
            "required" => ToolChoice::Required,
            _ => ToolChoice::Auto,
        },
        Some(value) => value
            .get("name")
            .and_then(Value::as_str)
            .map_or(ToolChoice::Auto, |name| ToolChoice::Named(name.to_string())),
        None => ToolChoice::Auto,
    }
}

#[must_use]
pub fn encode_response(context: &ResponseContext<'_>, events: &[ModelEvent]) -> Value {
    let collected = Collected::collect(events);
    let id = upstream_id("resp_", collected.provider_request_id.as_deref());
    let mut output = Vec::new();
    let mut output_text = String::new();
    for block in &collected.blocks {
        match block {
            super::Block::Reasoning { text, .. } => {
                output.push(json!({
                    "id": generated_id("rs_"),
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": text}],
                }));
            }
            super::Block::Text(text) if !text.is_empty() => {
                output_text.push_str(text);
                output.push(json!({
                    "id": generated_id("msg_"),
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": text, "annotations": []}],
                }));
            }
            super::Block::ToolCall {
                id,
                name,
                arguments,
            } => {
                if context.is_custom_tool(name)
                    && let Some(input) = super::apply_patch::unwrap_custom_arguments(arguments)
                {
                    output.push(json!({
                        "id": generated_id("ctc_"),
                        "type": "custom_tool_call",
                        "status": "completed",
                        "call_id": id,
                        "name": name,
                        "input": input,
                    }));
                    continue;
                }
                output.push(json!({
                    "id": generated_id("fc_"),
                    "type": "function_call",
                    "status": "completed",
                    "call_id": id,
                    "name": name,
                    "arguments": if arguments.is_empty() { "{}" } else { arguments },
                }));
            }
            _ => {}
        }
    }
    let incomplete = collected.effective_finish() == Some(FinishReason::Length);
    let mut response = json!({
        "id": id,
        "object": "response",
        "created_at": timestamp(),
        "status": if incomplete { "incomplete" } else { "completed" },
        "model": context.model,
        "output": output,
        "output_text": output_text,
        "usage": usage_value(&collected.usage),
    });
    if incomplete {
        response["incomplete_details"] = json!({"reason": "max_output_tokens"});
    }
    response
}

fn usage_value(usage: &Usage) -> Value {
    let mut value = json!({
        "input_tokens": usage.input,
        "output_tokens": usage.output,
        "total_tokens": usage.input.saturating_add(usage.output),
    });
    if let Some(reasoning) = usage.reasoning {
        value["output_tokens_details"] = json!({"reasoning_tokens": reasoning});
    }
    if let Some(cached) = usage.cache_read {
        value["input_tokens_details"] = json!({"cached_tokens": cached});
    }
    value
}

enum ItemKind {
    Message,
    Reasoning,
    FunctionCall,
}

struct Item {
    kind: ItemKind,
    id: String,
    output_index: u32,
    text: String,
    arguments: String,
    call_id: String,
    name: String,
    custom: bool,
}

/// Incremental Responses stream. Text and reasoning forward each delta; item
/// close events and `response.completed` wait for finish plus usage. Call
/// `finish` at upstream end and `error` on a mid-stream failure.
pub struct StreamEncoder {
    model: String,
    provider_request_id: Option<String>,
    created_at: u64,
    started: bool,
    items: Vec<Item>,
    tool_positions: BTreeMap<u32, usize>,
    custom_tools: BTreeSet<String>,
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
            created_at: timestamp(),
            started: false,
            items: Vec::new(),
            tool_positions: BTreeMap::new(),
            custom_tools: context
                .tools
                .iter()
                .filter(|tool| matches!(tool.kind, ToolKindIr::Custom { .. }))
                .map(|tool| tool.name.clone())
                .collect(),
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
            ModelEvent::TextDelta(text) if !text.is_empty() => {
                let position = self.open_text(&mut frames);
                if let Item {
                    kind: ItemKind::Message,
                    text: accumulated,
                    ..
                } = &mut self.items[position]
                {
                    accumulated.push_str(text);
                }
                frames.push(Frame::event(
                    "response.output_text.delta",
                    json!({
                        "type": "response.output_text.delta",
                        "item_id": self.items[position].id,
                        "output_index": self.items[position].output_index,
                        "content_index": 0,
                        "delta": text,
                    }),
                ));
            }
            ModelEvent::ReasoningDelta { text, .. } if !text.is_empty() => {
                let position = self.open_reasoning(&mut frames);
                if let Item {
                    kind: ItemKind::Reasoning,
                    text: reasoning,
                    ..
                } = &mut self.items[position]
                {
                    reasoning.push_str(text);
                }
                frames.push(Frame::event(
                    "response.reasoning_summary_text.delta",
                    json!({
                        "type": "response.reasoning_summary_text.delta",
                        "item_id": self.items[position].id,
                        "output_index": self.items[position].output_index,
                        "summary_index": 0,
                        "delta": text,
                    }),
                ));
            }
            ModelEvent::ToolCallStart { index, id, name } => {
                if !self.tool_positions.contains_key(index) {
                    self.open_tool(&mut frames, *index, id, name);
                }
            }
            ModelEvent::ToolCallArgsDelta { index, delta } if !delta.is_empty() => {
                if !self.tool_positions.contains_key(index) {
                    self.open_tool(&mut frames, *index, "", "");
                }
                let position = self.tool_positions[index];
                self.items[position].arguments.push_str(delta);
                if !self.items[position].custom {
                    frames.push(Frame::event(
                        "response.function_call_arguments.delta",
                        json!({
                            "type": "response.function_call_arguments.delta",
                            "item_id": self.items[position].id,
                            "output_index": self.items[position].output_index,
                            "delta": delta,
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

    /// Closes every output item, then emits `response.completed` (or
    /// `response.incomplete`) carrying final usage.
    pub fn finish(&mut self) -> Vec<Frame> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut frames = self.start();
        for position in 0..self.items.len() {
            let item = &self.items[position];
            match item.kind {
                ItemKind::Message => {
                    frames.push(Frame::event(
                        "response.output_text.done",
                        json!({
                            "type": "response.output_text.done",
                            "item_id": item.id,
                            "output_index": item.output_index,
                            "content_index": 0,
                            "text": item.text,
                        }),
                    ));
                    frames.push(Frame::event(
                        "response.content_part.done",
                        json!({
                            "type": "response.content_part.done",
                            "item_id": item.id,
                            "output_index": item.output_index,
                            "content_index": 0,
                            "part": {"type": "output_text", "text": item.text, "annotations": []},
                        }),
                    ));
                }
                ItemKind::Reasoning => {
                    frames.push(Frame::event(
                        "response.reasoning_summary_text.done",
                        json!({
                            "type": "response.reasoning_summary_text.done",
                            "item_id": item.id,
                            "output_index": item.output_index,
                            "summary_index": 0,
                            "text": item.text,
                        }),
                    ));
                }
                ItemKind::FunctionCall => {
                    if item.custom {
                        let input = super::apply_patch::unwrap_custom_arguments(&item.arguments)
                            .unwrap_or_else(|| item.arguments.clone());
                        frames.push(Frame::event(
                            "response.custom_tool_call_input.delta",
                            json!({
                                "type": "response.custom_tool_call_input.delta",
                                "item_id": item.id,
                                "output_index": item.output_index,
                                "delta": input,
                            }),
                        ));
                        frames.push(Frame::event(
                            "response.custom_tool_call_input.done",
                            json!({
                                "type": "response.custom_tool_call_input.done",
                                "item_id": item.id,
                                "output_index": item.output_index,
                                "input": input,
                            }),
                        ));
                    } else {
                        frames.push(Frame::event(
                            "response.function_call_arguments.done",
                            json!({
                                "type": "response.function_call_arguments.done",
                                "item_id": item.id,
                                "output_index": item.output_index,
                                "arguments": if item.arguments.is_empty() { "{}" } else { item.arguments.as_str() },
                            }),
                        ));
                    }
                }
            }
            frames.push(Frame::event(
                "response.output_item.done",
                json!({
                    "type": "response.output_item.done",
                    "output_index": item.output_index,
                    "item": done_item(item),
                }),
            ));
        }

        let incomplete = self.finish == Some(FinishReason::Length);
        let output: Vec<Value> = self.items.iter().map(done_item).collect();
        let output_text: String = self
            .items
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::Message))
            .map(|item| item.text.as_str())
            .collect();
        let usage = usage_value(&self.usage);
        let mut response = json!({
            "id": upstream_id("resp_", self.provider_request_id.as_deref()),
            "object": "response",
            "created_at": self.created_at,
            "status": if incomplete { "incomplete" } else { "completed" },
            "model": self.model,
            "output": output,
            "output_text": output_text,
            "usage": usage,
        });
        if incomplete {
            response["incomplete_details"] = json!({"reason": "max_output_tokens"});
        }
        let event = if incomplete {
            "response.incomplete"
        } else {
            "response.completed"
        };
        frames.push(Frame::event(
            event,
            json!({"type": event, "response": response}),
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
            super::errors::responses_payload(error),
        )]
    }

    fn start(&mut self) -> Vec<Frame> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        let response = json!({
            "id": upstream_id("resp_", self.provider_request_id.as_deref()),
            "object": "response",
            "created_at": self.created_at,
            "status": "in_progress",
            "model": self.model,
            "output": [],
            "output_text": "",
        });
        vec![
            Frame::event(
                "response.created",
                json!({"type": "response.created", "response": response}),
            ),
            Frame::event(
                "response.in_progress",
                json!({"type": "response.in_progress", "response": response}),
            ),
        ]
    }

    fn open_text(&mut self, frames: &mut Vec<Frame>) -> usize {
        if let Some(position) = self
            .items
            .iter()
            .rposition(|item| matches!(item.kind, ItemKind::Message))
            && position + 1 == self.items.len()
        {
            return position;
        }
        let output_index = self.items.len() as u32;
        let item = Item {
            kind: ItemKind::Message,
            id: generated_id("msg_"),
            output_index,
            text: String::new(),
            arguments: String::new(),
            call_id: String::new(),
            name: String::new(),
            custom: false,
        };
        frames.push(Frame::event(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": {
                    "id": item.id,
                    "type": "message",
                    "status": "in_progress",
                    "role": "assistant",
                    "content": [],
                },
            }),
        ));
        frames.push(Frame::event(
            "response.content_part.added",
            json!({
                "type": "response.content_part.added",
                "item_id": item.id,
                "output_index": output_index,
                "content_index": 0,
                "part": {"type": "output_text", "text": "", "annotations": []},
            }),
        ));
        self.items.push(item);
        self.items.len() - 1
    }

    fn open_reasoning(&mut self, frames: &mut Vec<Frame>) -> usize {
        if let Some(position) = self
            .items
            .iter()
            .rposition(|item| matches!(item.kind, ItemKind::Reasoning))
            && position + 1 == self.items.len()
        {
            return position;
        }
        let output_index = self.items.len() as u32;
        let item = Item {
            kind: ItemKind::Reasoning,
            id: generated_id("rs_"),
            output_index,
            text: String::new(),
            arguments: String::new(),
            call_id: String::new(),
            name: String::new(),
            custom: false,
        };
        frames.push(Frame::event(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": {"id": item.id, "type": "reasoning", "summary": []},
            }),
        ));
        self.items.push(item);
        self.items.len() - 1
    }

    fn open_tool(&mut self, frames: &mut Vec<Frame>, index: u32, id: &str, name: &str) {
        let output_index = self.items.len() as u32;
        let custom = self.custom_tools.contains(name);
        let item = Item {
            kind: ItemKind::FunctionCall,
            id: generated_id(if custom { "ctc_" } else { "fc_" }),
            output_index,
            text: String::new(),
            arguments: String::new(),
            call_id: id.to_string(),
            name: name.to_string(),
            custom,
        };
        let mut wire = json!({
            "id": item.id,
            "type": if custom { "custom_tool_call" } else { "function_call" },
            "status": "in_progress",
            "call_id": item.call_id,
            "name": item.name,
        });
        if custom {
            wire["input"] = json!("");
        } else {
            wire["arguments"] = json!("");
        }
        frames.push(Frame::event(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": wire,
            }),
        ));
        self.tool_positions.insert(index, self.items.len());
        self.items.push(item);
    }
}

fn done_item(item: &Item) -> Value {
    match item.kind {
        ItemKind::Message => json!({
            "id": item.id,
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": item.text, "annotations": []}],
        }),
        ItemKind::Reasoning => json!({
            "id": item.id,
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": item.text}],
        }),
        ItemKind::FunctionCall if item.custom => json!({
            "id": item.id,
            "type": "custom_tool_call",
            "status": "completed",
            "call_id": item.call_id,
            "name": item.name,
            "input": super::apply_patch::unwrap_custom_arguments(&item.arguments)
                .unwrap_or_else(|| item.arguments.clone()),
        }),
        ItemKind::FunctionCall => json!({
            "id": item.id,
            "type": "function_call",
            "status": "completed",
            "call_id": item.call_id,
            "name": item.name,
            "arguments": if item.arguments.is_empty() { "{}".to_string() } else { item.arguments.clone() },
        }),
    }
}
