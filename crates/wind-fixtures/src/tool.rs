//! Fake tool executor fixture for G04: success, failure, timeout, large output
//! and cancel behaviours, with recorded invocations.

use crate::legacy::ToolExecutor;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Mutex;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolEvidence, ToolOutput, ToolResult,
};

use super::provider::FIXTURE_CORRELATION_ID;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolBehavior {
    Success { summary: String },
    Failure { message: String },
    Timeout,
    LargeOutput { bytes: usize },
    Cancel,
}

#[derive(Debug)]
pub struct FakeToolExecutor {
    behaviors: Mutex<VecDeque<ToolBehavior>>,
    invocations: Mutex<Vec<CanonicalToolCall>>,
}

impl FakeToolExecutor {
    pub fn new(behaviors: Vec<ToolBehavior>) -> Self {
        Self {
            behaviors: Mutex::new(behaviors.into()),
            invocations: Mutex::new(Vec::new()),
        }
    }

    /// Behaviour matrix covering every documented case.
    pub fn full_matrix() -> Self {
        Self::new(vec![
            ToolBehavior::Success {
                summary: "ok".to_string(),
            },
            ToolBehavior::Failure {
                message: "scripted failure".to_string(),
            },
            ToolBehavior::Timeout,
            ToolBehavior::LargeOutput { bytes: 4096 },
            ToolBehavior::Cancel,
        ])
    }

    pub fn invocations(&self) -> Vec<CanonicalToolCall> {
        self.invocations
            .lock()
            .expect("tool fixture poisoned")
            .clone()
    }

    pub fn remaining(&self) -> usize {
        self.behaviors.lock().expect("tool fixture poisoned").len()
    }
}

impl ToolExecutor for FakeToolExecutor {
    fn execute(&self, call: CanonicalToolCall) -> Result<ToolResult, RuntimeError> {
        self.invocations
            .lock()
            .expect("tool fixture poisoned")
            .push(call.clone());
        let behavior = self
            .behaviors
            .lock()
            .expect("tool fixture poisoned")
            .pop_front()
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorCode::Internal,
                    "fake tool has no remaining behaviors",
                    FIXTURE_CORRELATION_ID,
                )
            })?;

        let result = |outcome: ExecutionOutcome,
                      effect: EffectStatus,
                      summary: String,
                      error: Option<RuntimeError>| ToolResult {
            tool_call_id: call.tool_call_id.clone(),
            attempt_id: "tatt_fixture_1".to_string(),
            execution_outcome: outcome,
            effect_status: effect,
            output: ToolOutput {
                summary,
                artifact_refs: Vec::new(),
                data: None,
            },
            evidence: vec![ToolEvidence {
                kind: "fixture".to_string(),
                value: serde_json::json!({"behavior": "scripted"}),
            }],
            error,
        };

        match behavior {
            ToolBehavior::Success { summary } => Ok(result(
                ExecutionOutcome::Succeeded,
                EffectStatus::Committed,
                summary,
                None,
            )),
            ToolBehavior::Failure { message } => Ok(result(
                ExecutionOutcome::Failed,
                EffectStatus::NotApplied,
                "failed".to_string(),
                Some(RuntimeError::new(
                    ErrorCode::Internal,
                    message,
                    FIXTURE_CORRELATION_ID,
                )),
            )),
            ToolBehavior::Timeout => Err(RuntimeError::new(
                ErrorCode::Internal,
                "fake tool execution timed out",
                FIXTURE_CORRELATION_ID,
            )),
            ToolBehavior::LargeOutput { bytes } => Ok(result(
                ExecutionOutcome::Succeeded,
                EffectStatus::Committed,
                "x".repeat(bytes),
                None,
            )),
            ToolBehavior::Cancel => Ok(result(
                ExecutionOutcome::Cancelled,
                EffectStatus::Unknown,
                "cancelled".to_string(),
                None,
            )),
        }
    }
}
