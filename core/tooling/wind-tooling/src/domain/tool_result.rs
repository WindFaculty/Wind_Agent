//! Normalized tool results (moved from `wind-contracts::dto` at P06) and the
//! pre-normalization product returned by a tool executor.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{ArtifactId, RuntimeError, ToolCallId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcome {
    Succeeded,
    Failed,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EffectStatus {
    Committed,
    NotApplied,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOutput {
    pub summary: String,
    #[serde(default)]
    pub artifact_refs: Vec<ArtifactId>,
    /// Bounded normalized tool output (details for the model and for
    /// deterministic verification). Never carries credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEvidence {
    pub kind: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub tool_call_id: ToolCallId,
    pub attempt_id: String,
    pub execution_outcome: ExecutionOutcome,
    pub effect_status: EffectStatus,
    pub output: ToolOutput,
    #[serde(default)]
    pub evidence: Vec<ToolEvidence>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
}

/// Tool execution product before normalization.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub output: Value,
    pub summary: String,
    pub effect_status: EffectStatus,
    pub evidence: Vec<ToolEvidence>,
}

impl ToolOutcome {
    pub fn new(output: Value, summary: impl Into<String>, effect_status: EffectStatus) -> Self {
        Self {
            output,
            summary: summary.into(),
            effect_status,
            evidence: Vec::new(),
        }
    }

    pub fn with_evidence(mut self, kind: &str, value: Value) -> Self {
        self.evidence.push(ToolEvidence {
            kind: kind.to_string(),
            value,
        });
        self
    }
}
