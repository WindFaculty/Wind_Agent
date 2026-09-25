//! What a completed model response actually contained.

use serde::{Deserialize, Serialize};

/// A provider can report `finish_reason=stop` while carrying no usable output
/// at all; the runtime must never treat that as a successful final answer
/// (G04 invariant I15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionOutput {
    /// User-visible text, with or without tool calls.
    Text,
    /// Only tool calls.
    ToolCalls,
    /// Only hidden reasoning; reasoning is not an answer.
    ReasoningOnly,
    /// No text, no reasoning, no tool calls.
    Empty,
    /// Output was cut off by the model's output limit.
    Truncated,
    /// Provider blocked the output (content filter).
    Filtered,
}

impl CompletionOutput {
    pub const fn is_usable(self) -> bool {
        matches!(self, CompletionOutput::Text | CompletionOutput::ToolCalls)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            CompletionOutput::Text => "text",
            CompletionOutput::ToolCalls => "tool_calls",
            CompletionOutput::ReasoningOnly => "reasoning_only",
            CompletionOutput::Empty => "empty",
            CompletionOutput::Truncated => "truncated",
            CompletionOutput::Filtered => "filtered",
        }
    }
}
