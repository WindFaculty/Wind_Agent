//! Scripted (offline) model gateway fixture. No network, no credentials.

use crate::dto::{ContentBlock, FinishReason, ModelRequest, ModelResult, ModelUsage};
use crate::error::ContractError;
use crate::ports::ModelGateway;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use wind_domain::{ErrorCode, RuntimeError};

pub const FIXTURE_CORRELATION_ID: &str = "corr_fixture_scripted";

/// One scripted provider step, matching `fixtures/provider/scripted-model/scenarios.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderStep {
    Text { text: String },
    ToolCall { tool_name: String, arguments: Value },
    Timeout,
    Malformed,
}

/// A named scenario: request #1 -> step #1, request #2 -> step #2, ...
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderScenario {
    pub id: String,
    pub steps: Vec<ProviderStep>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderScenarioFile {
    version: u32,
    #[serde(default)]
    #[allow(dead_code)]
    description: Option<String>,
    scenarios: Vec<ProviderScenario>,
}

/// Deterministic offline provider. Each `complete` call consumes the next step.
#[derive(Debug)]
pub struct ScriptedModelGateway {
    scenario_id: String,
    steps: Mutex<VecDeque<ProviderStep>>,
    calls: Mutex<u64>,
}

impl ScriptedModelGateway {
    pub fn new(scenario_id: impl Into<String>, steps: Vec<ProviderStep>) -> Self {
        Self {
            scenario_id: scenario_id.into(),
            steps: Mutex::new(steps.into()),
            calls: Mutex::new(0),
        }
    }

    /// Load a scenario from a fixture file (see `fixtures/provider/scripted-model`).
    pub fn from_scenario_file(
        path: &Path,
        scenario_id: &str,
    ) -> Result<Self, ProviderFixtureError> {
        let raw = fs::read_to_string(path)?;
        let file: ProviderScenarioFile = serde_json::from_str(&raw)?;
        if file.version != 1 {
            return Err(ProviderFixtureError::UnsupportedVersion(file.version));
        }
        let scenario = file
            .scenarios
            .into_iter()
            .find(|s| s.id == scenario_id)
            .ok_or_else(|| ProviderFixtureError::UnknownScenario(scenario_id.to_string()))?;
        Ok(Self::new(scenario.id, scenario.steps))
    }

    pub fn scenario_id(&self) -> &str {
        &self.scenario_id
    }

    pub fn remaining_steps(&self) -> usize {
        self.steps.lock().expect("provider fixture poisoned").len()
    }

    pub fn call_count(&self) -> u64 {
        *self.calls.lock().expect("provider fixture poisoned")
    }
}

impl ModelGateway for ScriptedModelGateway {
    fn complete(&self, _request: ModelRequest) -> Result<ModelResult, RuntimeError> {
        *self.calls.lock().expect("provider fixture poisoned") += 1;
        let step = self
            .steps
            .lock()
            .expect("provider fixture poisoned")
            .pop_front()
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorCode::Internal,
                    "scripted provider has no remaining steps",
                    FIXTURE_CORRELATION_ID,
                )
            })?;

        match step {
            ProviderStep::Text { text } => Ok(ModelResult {
                finish_reason: FinishReason::Stop,
                output_blocks: vec![ContentBlock::Text { text }],
                usage: ModelUsage {
                    input_tokens: 8,
                    output_tokens: 4,
                    reasoning_tokens: 0,
                    cached_tokens: 0,
                    cost_usd: Some(0.0),
                },
                provider: "scripted".to_string(),
                stream_committed: true,
                error: None,
            }),
            ProviderStep::ToolCall {
                tool_name,
                arguments,
            } => Ok(ModelResult {
                finish_reason: FinishReason::ToolCalls,
                output_blocks: vec![ContentBlock::ToolCall {
                    provider_call_id: Some("call_fixture_1".to_string()),
                    tool_name,
                    arguments,
                }],
                usage: ModelUsage::default(),
                provider: "scripted".to_string(),
                stream_committed: true,
                error: None,
            }),
            ProviderStep::Timeout => Err(RuntimeError::new(
                ErrorCode::ProviderTimeout,
                "scripted provider timeout",
                FIXTURE_CORRELATION_ID,
            )),
            ProviderStep::Malformed => Err(RuntimeError::new(
                ErrorCode::ProviderMalformedStream,
                "scripted provider malformed stream",
                FIXTURE_CORRELATION_ID,
            )),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderFixtureError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported fixture version {0}")]
    UnsupportedVersion(u32),
    #[error("unknown scenario {0}")]
    UnknownScenario(String),
}

impl From<ProviderFixtureError> for ContractError {
    fn from(value: ProviderFixtureError) -> Self {
        ContractError::InvalidField {
            field: "provider_fixture".to_string(),
            reason: value.to_string(),
        }
    }
}
