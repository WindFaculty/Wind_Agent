//! One durable history message to render into the prompt.

use crate::budget::estimate_tokens;
use wind_model::domain::{ChatMessage, ChatRole, ContentBlock};

/// One durable history message (already persisted, not yet rendered).
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryMessage {
    pub role: ChatRole,
    pub blocks: Vec<ContentBlock>,
}

impl HistoryMessage {
    pub(crate) fn token_estimate(&self) -> u64 {
        self.blocks.iter().map(block_tokens).sum()
    }

    pub(crate) fn to_message(&self) -> ChatMessage {
        ChatMessage {
            role: self.role,
            blocks: self.blocks.clone(),
        }
    }
}

/// Deterministic token estimate of one content block.
pub(crate) fn block_tokens(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text { text } => estimate_tokens(text),
        ContentBlock::Reasoning { text } => estimate_tokens(text),
        ContentBlock::ToolCall {
            tool_name,
            arguments,
            ..
        } => estimate_tokens(tool_name) + estimate_tokens(&arguments.to_string()),
        ContentBlock::ToolResult { content, .. } => estimate_tokens(content),
    }
}
