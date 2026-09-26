//! Canonical model response shape (G03 §10, §13).
//!
//! Moved from `wind-contracts::model` at P05.

use super::error::{ProviderError, ProviderErrorKind};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use wind_kernel::{Timestamp, ToolCallId};

/// Finish reasons with an explicit unknown escape hatch: adapters must not map
/// an unrecognized provider reason onto `Stop` (G03 §13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
    Cancelled,
    Unknown(String),
}

impl FinishReason {
    pub fn as_str(&self) -> &str {
        match self {
            FinishReason::Stop => "stop",
            FinishReason::Length => "length",
            FinishReason::ToolCalls => "tool_calls",
            FinishReason::ContentFilter => "content_filter",
            FinishReason::Error => "error",
            FinishReason::Cancelled => "cancelled",
            FinishReason::Unknown(raw) => raw,
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "stop" => FinishReason::Stop,
            "length" => FinishReason::Length,
            "tool_calls" | "function_call" => FinishReason::ToolCalls,
            "content_filter" => FinishReason::ContentFilter,
            "error" => FinishReason::Error,
            "cancelled" | "canceled" => FinishReason::Cancelled,
            other => FinishReason::Unknown(other.to_string()),
        }
    }
}

impl std::fmt::Display for FinishReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for FinishReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FinishReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(FinishReason::parse(&raw))
    }
}

/// `cost_source` of a locally derived, best-effort cost (Phase 5 §6.3).
/// An estimate is reporting evidence, never billing evidence.
pub const ESTIMATED_COST_SOURCE: &str = "estimated";

/// Canonical usage. Missing values stay `None` (UNKNOWN); they are never
/// back-filled with `0` (G03 §50).
///
/// **I14:** a provider that reports no usage is `Estimated` when tokens and a
/// verified price make an estimate computable, and `UNKNOWN` when they do not.
/// It is never `0` — an empty or unpriceable response is UNKNOWN, not free.
/// `cost_source` carries the distinction: [`ESTIMATED_COST_SOURCE`] marks a
/// local number, and [`Usage::reported_cost_usd`] refuses to return one, so
/// nothing that moves money can be settled from an estimate.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_source: Option<String>,
}

impl Usage {
    pub fn fully_known(&self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some() && self.total_tokens.is_some()
    }

    /// Fill `total_tokens` only when both components are known; otherwise leave
    /// it UNKNOWN. Does not invent zero for missing fields.
    pub fn reconciled(mut self) -> Self {
        if self.total_tokens.is_none() {
            if let (Some(input), Some(output)) = (self.input_tokens, self.output_tokens) {
                self.total_tokens = Some(input.saturating_add(output));
            }
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self == &Usage::default()
    }

    /// Whether this cost was estimated locally instead of reported by the
    /// provider (Phase 5 §6.3).
    pub fn is_estimated(&self) -> bool {
        self.cost_source.as_deref() == Some(ESTIMATED_COST_SOURCE)
    }

    /// The provider-*reported* cost in USD. An estimate is refused, so a caller
    /// that moves money can only ever read a number the provider gave us.
    pub fn reported_cost_usd(&self) -> Option<f64> {
        self.cost_usd.filter(|_| !self.is_estimated())
    }
}

/// Normalized tool call. `call_id` is runtime-assigned; the provider id is
/// metadata only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalToolCall {
    pub call_id: ToolCallId,
    #[serde(default)]
    pub provider_call_id: Option<String>,
    pub tool_name: String,
    pub arguments: Value,
    pub status: ToolCallStatus,
}

/// Validation status of a normalized tool call. Only `Validated` may ever be
/// dispatched (G04); G03 persists and displays it without executing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    ArgumentsComplete,
    Validated,
    Invalid,
}

/// One fragment emitted by a provider stream. Fragments are transient; they are
/// accumulated by the assembler and never dispatched partially.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallFragment {
    pub index: u32,
    #[serde(default)]
    pub provider_call_id: Option<String>,
    #[serde(default)]
    pub tool_name_delta: Option<String>,
    #[serde(default)]
    pub arguments_delta: String,
}

/// Provider identity attached to a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderMetadata {
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
    #[serde(default)]
    pub provider_request_id: Option<String>,
    #[serde(default)]
    pub raw_finish_reason: Option<String>,
    /// Unknown provider metadata is preserved verbatim instead of being lost.
    #[serde(default)]
    pub extra: Map<String, Value>,
}

/// Stream commitment state (G03 §45, ADR-008).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommitmentState {
    Uncommitted,
    Committed {
        reason: CommitmentReason,
        at: Timestamp,
    },
}

impl CommitmentState {
    pub fn is_committed(&self) -> bool {
        matches!(self, CommitmentState::Committed { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentReason {
    UserVisibleContent,
    ExternalAction,
}

/// Canonical response (G03 §10). Application code never handles provider
/// response shapes directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelResponse {
    pub request_id: String,
    pub text: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub tool_calls: Vec<CanonicalToolCall>,
    #[serde(default)]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub usage: Usage,
    pub finish_reason: FinishReason,
    pub provider: ProviderMetadata,
    pub commitment: CommitmentState,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
}

impl ModelResponse {
    /// Final validation before a response may be persisted as `COMPLETED`.
    pub fn validate(&self) -> Result<(), ProviderError> {
        if self.request_id.trim().is_empty() {
            return Err(invalid_response("response request_id must be non-empty"));
        }
        for call in &self.tool_calls {
            if call.tool_name.trim().is_empty() {
                return Err(invalid_response("tool call name must be non-empty"));
            }
            if call.status == ToolCallStatus::Invalid {
                continue;
            }
            if !call.arguments.is_object() {
                return Err(invalid_response(
                    "tool call arguments must be a JSON object",
                ));
            }
        }
        Ok(())
    }
}

fn invalid_response(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::MalformedResponse, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_finish_reason_is_preserved() {
        let reason = FinishReason::parse("some_new_reason");
        assert_eq!(reason, FinishReason::Unknown("some_new_reason".to_string()));
        let raw = serde_json::to_string(&reason).unwrap();
        assert_eq!(raw, "\"some_new_reason\"");
        assert_eq!(serde_json::from_str::<FinishReason>(&raw).unwrap(), reason);
    }

    #[test]
    fn usage_never_invents_zero() {
        let partial = Usage {
            input_tokens: Some(10),
            output_tokens: None,
            ..Usage::default()
        };
        let reconciled = partial.reconciled();
        assert_eq!(reconciled.total_tokens, None);
        assert_eq!(reconciled.output_tokens, None);

        let complete = Usage {
            input_tokens: Some(10),
            output_tokens: Some(5),
            ..Usage::default()
        }
        .reconciled();
        assert_eq!(complete.total_tokens, Some(15));
    }

    #[test]
    fn an_estimate_is_never_a_reported_cost() {
        let estimated = Usage {
            input_tokens: Some(100),
            output_tokens: Some(50),
            cost_usd: Some(0.25),
            cost_source: Some(ESTIMATED_COST_SOURCE.to_string()),
            ..Usage::default()
        };
        assert!(estimated.is_estimated());
        assert_eq!(estimated.reported_cost_usd(), None);

        let reported = Usage {
            cost_source: Some("openrouter-usage".to_string()),
            ..estimated.clone()
        };
        assert!(!reported.is_estimated());
        assert_eq!(reported.reported_cost_usd(), Some(0.25));
    }
}
