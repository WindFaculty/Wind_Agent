//! Client-protocol translation (DES-G4-021, ADR-G4-001).
//!
//! The canonical types in [`crate::types`] are the IR. Each module here owns
//! one client protocol: a request decoder, a collected-response encoder and an
//! incremental stream encoder. No IO and no tasks: the loopback layer feeds
//! frames in and writes the returned frames out.

pub mod apply_patch;
pub mod chat;
pub mod errors;
pub mod messages;
pub mod responses;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windagent_protocol::v3::{CallId, ModelRef};

use crate::types::{FinishReason, ModelEvent, ModelRequest, ToolKindIr, ToolSpec, Usage};

/// One client-facing SSE frame. `Done` is the Chat Completions `[DONE]`
/// sentinel, which is not JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Data { event: Option<String>, data: Value },
    Done,
}

impl Frame {
    #[must_use]
    pub fn data(data: Value) -> Self {
        Self::Data { event: None, data }
    }

    #[must_use]
    pub fn event(event: impl Into<String>, data: Value) -> Self {
        Self::Data {
            event: Some(event.into()),
            data,
        }
    }

    /// Serialises to an SSE event, blank-line terminated.
    #[must_use]
    pub fn to_sse(&self) -> String {
        match self {
            Self::Data {
                event: Some(event),
                data,
            } => format!("event: {event}\ndata: {data}\n\n"),
            Self::Data { event: None, data } => format!("data: {data}\n\n"),
            Self::Done => "data: [DONE]\n\n".to_string(),
        }
    }
}

/// Everything the wire decoder cannot know: the resolved call and model.
#[derive(Debug, Clone)]
pub struct DecodeContext {
    pub call_id: CallId,
    pub model: ModelRef,
    /// The model name the client asked for, echoed in its response.
    pub model_alias: String,
}

/// A decoded request plus the fields the client response must echo.
#[derive(Debug, Clone)]
pub struct DecodedRequest {
    pub request: ModelRequest,
    pub stream: bool,
    pub model_alias: String,
}

/// Context the client encoder needs beyond the canonical events.
#[derive(Debug, Clone, Copy)]
pub struct ResponseContext<'a> {
    pub model: &'a str,
    pub tools: &'a [ToolSpec],
}

impl ResponseContext<'_> {
    pub(crate) fn is_custom_tool(&self, name: &str) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.name == name && matches!(tool.kind, ToolKindIr::Custom { .. }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslateError {
    Invalid {
        field: &'static str,
        message: String,
    },
}

impl std::fmt::Display for TranslateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid { field, message } => write!(formatter, "invalid {field}: {message}"),
        }
    }
}

impl std::error::Error for TranslateError {}

pub(crate) fn generated_id(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "{prefix}{:x}{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Prefers the upstream id so clients see a stable correlation id.
pub(crate) fn upstream_id(prefix: &str, provider: Option<&str>) -> String {
    match provider.filter(|id| !id.is_empty()) {
        Some(id) => format!("{prefix}{id}"),
        None => generated_id(prefix),
    }
}

pub(crate) fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// A non-stream response aggregated from canonical events, in arrival order.
#[derive(Debug, Default)]
pub(crate) struct Collected {
    pub blocks: Vec<Block>,
    pub usage: Usage,
    pub finish: Option<FinishReason>,
    pub provider_request_id: Option<String>,
    tool_positions: BTreeMap<u32, usize>,
}

#[derive(Debug)]
pub(crate) enum Block {
    Reasoning {
        text: String,
        signature: Option<String>,
    },
    Text(String),
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
}

impl Collected {
    pub fn collect(events: &[ModelEvent]) -> Self {
        let mut collected = Self::default();
        for event in events {
            collected.push(event);
        }
        collected
    }

    fn push(&mut self, event: &ModelEvent) {
        match event {
            ModelEvent::Started {
                provider_request_id,
                ..
            } => {
                if self.provider_request_id.is_none() {
                    self.provider_request_id = provider_request_id.clone();
                }
            }
            ModelEvent::TextDelta(text) => {
                if let Some(Block::Text(existing)) = self.blocks.last_mut() {
                    existing.push_str(text);
                } else {
                    self.blocks.push(Block::Text(text.clone()));
                }
            }
            ModelEvent::ReasoningDelta { text, signature } => match self.blocks.last_mut() {
                Some(Block::Reasoning {
                    text: existing,
                    signature: existing_signature,
                }) => {
                    existing.push_str(text);
                    if signature.is_some() {
                        *existing_signature = signature.clone();
                    }
                }
                _ => self.blocks.push(Block::Reasoning {
                    text: text.clone(),
                    signature: signature.clone(),
                }),
            },
            ModelEvent::ToolCallStart { index, id, name } => {
                let position = self.blocks.len();
                self.tool_positions.insert(*index, position);
                self.blocks.push(Block::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: String::new(),
                });
            }
            ModelEvent::ToolCallArgsDelta { index, delta } => {
                let position = match self.tool_positions.get(index) {
                    Some(position) => *position,
                    None => {
                        let position = self.blocks.len();
                        self.tool_positions.insert(*index, position);
                        self.blocks.push(Block::ToolCall {
                            id: String::new(),
                            name: String::new(),
                            arguments: String::new(),
                        });
                        position
                    }
                };
                if let Some(Block::ToolCall { arguments, .. }) = self.blocks.get_mut(position) {
                    arguments.push_str(delta);
                }
            }
            ModelEvent::Usage(usage) => self.usage.merge(usage),
            ModelEvent::Rerouted { .. } | ModelEvent::Retrying { .. } => {}
            ModelEvent::Finish { reason } => {
                if self.finish.is_none() {
                    self.finish = Some(*reason);
                }
            }
        }
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn reasoning(&self) -> Option<&str> {
        self.blocks.iter().find_map(|block| match block {
            Block::Reasoning { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
    }

    pub fn has_tools(&self) -> bool {
        self.blocks
            .iter()
            .any(|block| matches!(block, Block::ToolCall { .. }))
    }

    /// `FinishReason::Stop` next to a tool call still means the model called a
    /// tool; P4 defect 3 showed clients stop early otherwise.
    pub fn effective_finish(&self) -> Option<FinishReason> {
        match self.finish {
            Some(FinishReason::Stop) if self.has_tools() => Some(FinishReason::ToolCalls),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_serialise_to_native_sse() {
        assert_eq!(
            Frame::event("message_stop", serde_json::json!({"type": "message_stop"})).to_sse(),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        assert_eq!(Frame::Done.to_sse(), "data: [DONE]\n\n");
    }
}
