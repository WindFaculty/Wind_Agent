//! Context assembly port.
//!
//! The agent supplies trusted instructions, durable history and the current
//! input; the port returns the canonical model-facing message list and its
//! budget accounting. Instruction sources and storage stay behind this port.

use crate::domain::agent::ContextStrategy;
use wind_contracts::dto::{ChatMessage, ChatRole, ContentBlock};
use wind_domain::RuntimeError;

/// One durable history message to render into the prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextHistoryMessage {
    pub role: ChatRole,
    pub blocks: Vec<ContentBlock>,
}

/// Budget input for one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextLimitsView {
    /// Model context window. `None` means UNKNOWN; the port must not guess.
    pub context_limit: Option<u64>,
    pub reserved_output_tokens: u64,
    pub safety_reserve_tokens: u64,
    /// Explicit gateway input cap, if any.
    pub max_input_tokens: Option<u64>,
}

/// Everything the context port needs for one model step.
#[derive(Debug, Clone)]
pub struct ContextRequest {
    pub product_instruction: String,
    pub workspace_instruction: Option<String>,
    pub history: Vec<ContextHistoryMessage>,
    pub current_input: String,
    pub limits: ContextLimitsView,
    pub strategy: ContextStrategy,
}

/// The built prompt plus its accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltContextView {
    pub messages: Vec<ChatMessage>,
    pub estimated_input_tokens: u64,
    pub dropped_history: u64,
}

/// Port implemented by the composition root.
pub trait ContextPort: Send + Sync {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError>;
}
