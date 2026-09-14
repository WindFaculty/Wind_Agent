//! Verification contracts (G04-11), moved from `wind-contracts` at P11.
//!
//! The verification runner owns these shapes: deterministic criteria, their
//! per-check results and the final state. Model text never marks a task
//! complete — every required check must have executed and passed.

use crate::domain::state::VerificationState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{ArtifactId, SessionId, TaskId, Timestamp, TurnId};
use wind_tooling::domain::ToolEvidence;

/// Verification criteria shape. `kind` is a closed vocabulary owned by the
/// verification engine; unknown kinds are rejected before execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCriterion {
    pub criterion_id: String,
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationRequest {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub criteria: Vec<VerificationCriterion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCheckResult {
    pub criterion_id: String,
    pub required: bool,
    pub passed: bool,
    /// True when the check ran at all; a skipped mandatory check never passes.
    pub executed: bool,
    pub detail: String,
    #[serde(default)]
    pub evidence: Vec<ToolEvidence>,
    #[serde(default)]
    pub artifact_refs: Vec<ArtifactId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationResult {
    pub verification_id: String,
    pub state: VerificationState,
    pub results: Vec<VerificationCheckResult>,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
}

impl VerificationResult {
    /// Deterministic completion rule: every required check executed and passed.
    pub fn is_pass(&self) -> bool {
        self.state == VerificationState::Passed
            && self
                .results
                .iter()
                .filter(|result| result.required)
                .all(|result| result.executed && result.passed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_pass_requires_required_checks_executed() {
        let mut result = VerificationResult {
            verification_id: "ver_1".to_string(),
            state: VerificationState::Passed,
            results: vec![VerificationCheckResult {
                criterion_id: "tests".to_string(),
                required: true,
                passed: true,
                executed: false,
                detail: "skipped".to_string(),
                evidence: vec![],
                artifact_refs: vec![],
            }],
            started_at: Timestamp::from_unix_seconds(0).unwrap(),
            finished_at: Timestamp::from_unix_seconds(1).unwrap(),
        };
        assert!(!result.is_pass());
        result.results[0].executed = true;
        assert!(result.is_pass());
    }
}
