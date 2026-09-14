//! Compatibility re-export (P11): shared DTOs are owned by `wind-model::domain`
//! (messages/tool schemas) and `wind-tooling::domain` (tool call/result).

pub use wind_model::domain::{ChatMessage, ChatRole, ContentBlock, ToolSchema};
pub use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolCallScope, ToolEvidence, ToolOutput,
    ToolResult,
};
