//! Canonical stream events (G03 §35).
//!
//! Moved from `wind-contracts::model` at P05.

use super::error::ProviderError;
use super::response::{CommitmentReason, FinishReason, ToolCallStatus, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{Timestamp, ToolCallId};

/// Normalized provider stream event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelStreamEvent {
    Started {
        request_id: String,
        provider: String,
        model_id: String,
        attempt: u32,
        at: Timestamp,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallStarted {
        index: u32,
        #[serde(default)]
        provider_call_id: Option<String>,
        #[serde(default)]
        tool_name: Option<String>,
    },
    ToolCallArgumentsDelta {
        index: u32,
        arguments_delta: String,
    },
    ToolCallCompleted {
        index: u32,
        call_id: ToolCallId,
        #[serde(default)]
        provider_call_id: Option<String>,
        tool_name: String,
        arguments: Value,
        status: ToolCallStatus,
    },
    UsageUpdate {
        usage: Usage,
    },
    /// Emitted by the gateway once visible content (or an external action) has
    /// committed the stream.
    Committed {
        reason: CommitmentReason,
        at: Timestamp,
    },
    Completed {
        finish_reason: FinishReason,
        usage: Usage,
        #[serde(default)]
        provider_request_id: Option<String>,
    },
    Cancelled,
    Error {
        error: ProviderError,
    },
}
