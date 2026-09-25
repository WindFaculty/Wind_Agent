//! Deterministic verification (G04-11).
//!
//! Model text never marks a task complete. Every criterion runs through the
//! same tool pipeline as the agent's own calls, produces durable evidence and
//! is persisted to the verification-run repository.

use crate::domain::state::VerificationState;
use crate::domain::verification::{
    VerificationCheckResult, VerificationCriterion, VerificationRequest, VerificationResult,
};
use crate::ports::tool_port::{ToolDispatch, ToolDispatchOutcome, WorkspaceContext};
use crate::ports::turn_repository::{TurnRepository, VerificationRun};
use crate::ports::verifier_port::VerifierPort;
use crate::verification::plan;
use serde_json::Value;
use std::sync::Arc;
use wind_kernel::{Clock, IdKind, IdSource};
use wind_kernel::{ErrorCode, RuntimeError, Timestamp, ToolCallId};
use wind_model::domain::CancelToken;
use wind_tooling::domain::{CanonicalToolCall, ExecutionOutcome, ToolCallScope, ToolResult};

/// Executes verification plans deterministically.
pub struct VerificationRunner {
    repository: Arc<dyn TurnRepository>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    dispatch: Arc<dyn ToolDispatch>,
}

impl VerificationRunner {
    pub fn new(
        repository: Arc<dyn TurnRepository>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        dispatch: Arc<dyn ToolDispatch>,
    ) -> Self {
        Self {
            repository,
            ids,
            clock,
            dispatch,
        }
    }

    /// Run every criterion and persist the verdict. Cancellation yields an
    /// INCONCLUSIVE verdict, never a pass.
    pub fn run(
        &self,
        request: &VerificationRequest,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<VerificationResult, RuntimeError> {
        let started_at = self.clock.now();
        // Repair rounds re-run the same plan. Every execution is a distinct,
        // durable verification run, so the persisted id carries an ordinal
        // while the logical plan id stays stable.
        let ordinal = self.repository.verification_run_count(&request.turn_id)? + 1;
        let run_id = format!("{}-r{ordinal}", request.verification_id);
        let criteria_json = serde_json::to_string(&request.criteria).unwrap_or_default();
        self.persist_start(&run_id, request, &criteria_json, started_at)?;

        let mut results = Vec::new();
        for criterion in &request.criteria {
            if cancel.is_cancelled() {
                results.push(VerificationCheckResult {
                    criterion_id: criterion.criterion_id.clone(),
                    required: criterion.required,
                    passed: false,
                    executed: false,
                    detail: "cancelled before the check ran".to_string(),
                    evidence: Vec::new(),
                    artifact_refs: Vec::new(),
                });
                continue;
            }
            results.push(self.run_criterion(request, criterion, workspace, cancel));
        }

        let required: Vec<&VerificationCheckResult> =
            results.iter().filter(|result| result.required).collect();
        let all_executed = required.iter().all(|result| result.executed);
        let state = if !all_executed {
            VerificationState::Inconclusive
        } else if required.iter().all(|result| result.passed) {
            VerificationState::Passed
        } else {
            VerificationState::Failed
        };
        let finished_at = self.clock.now();
        let result = VerificationResult {
            verification_id: run_id.clone(),
            state,
            results,
            started_at,
            finished_at,
        };
        self.persist_finish(&run_id, state, &result, finished_at)?;
        Ok(result)
    }

    fn run_criterion(
        &self,
        request: &VerificationRequest,
        criterion: &VerificationCriterion,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> VerificationCheckResult {
        let prepared = match plan::prepare(criterion) {
            Ok(prepared) => prepared,
            Err(detail) => return invalid(criterion, &detail),
        };
        let call =
            match self.synthetic_call(request, workspace, prepared.tool_name, prepared.arguments) {
                Ok(call) => call,
                Err(error) => {
                    return VerificationCheckResult {
                        criterion_id: criterion.criterion_id.clone(),
                        required: criterion.required,
                        passed: false,
                        executed: false,
                        detail: error.message_safe,
                        evidence: Vec::new(),
                        artifact_refs: Vec::new(),
                    }
                }
            };
        match self
            .dispatch
            .dispatch_call(&call, &request.session_id, workspace, cancel)
        {
            Ok(ToolDispatchOutcome::Completed(result)) => {
                // P02: a denial, launch failure, timeout or cancellation is not
                // an executed check. Reporting it as executed would evaluate
                // empty exit evidence (`exited None state=""`) and hide the
                // real cause (e.g. `POLICY_DENIED`).
                if let Some(reason) = check_not_executed(&result) {
                    return VerificationCheckResult {
                        criterion_id: criterion.criterion_id.clone(),
                        required: criterion.required,
                        passed: false,
                        executed: false,
                        detail: format!("verification check did not execute: {reason}"),
                        evidence: result.evidence.clone(),
                        artifact_refs: Vec::new(),
                    };
                }
                let (passed, detail) = plan::evaluate(&prepared.expectation, criterion, &result);
                VerificationCheckResult {
                    criterion_id: criterion.criterion_id.clone(),
                    required: criterion.required,
                    passed,
                    executed: true,
                    detail,
                    evidence: result.evidence.clone(),
                    artifact_refs: result.output.artifact_refs.clone(),
                }
            }
            Ok(ToolDispatchOutcome::WaitingApproval { approval_id, .. }) => {
                VerificationCheckResult {
                    criterion_id: criterion.criterion_id.clone(),
                    required: criterion.required,
                    passed: false,
                    executed: false,
                    detail: format!(
                        "verification check requires approval (approval {approval_id}); \
                         verification is inconclusive"
                    ),
                    evidence: Vec::new(),
                    artifact_refs: Vec::new(),
                }
            }
            Err(error) => VerificationCheckResult {
                criterion_id: criterion.criterion_id.clone(),
                required: criterion.required,
                passed: false,
                executed: false,
                detail: error.message_safe,
                evidence: Vec::new(),
                artifact_refs: Vec::new(),
            },
        }
    }

    fn synthetic_call(
        &self,
        request: &VerificationRequest,
        workspace: &dyn WorkspaceContext,
        tool_name: &str,
        arguments: Value,
    ) -> Result<CanonicalToolCall, RuntimeError> {
        let call_id = ToolCallId::new(self.ids.next_id(IdKind::ToolCall)).map_err(|error| {
            RuntimeError::new(ErrorCode::Internal, error.to_string(), "verification")
        })?;
        Ok(CanonicalToolCall {
            tool_call_id: call_id,
            model_request_id: format!("verify:{}", request.verification_id),
            model_response_index: 0,
            tool_name: tool_name.to_string(),
            normalized_arguments: arguments,
            scope: ToolCallScope {
                workspace_id: workspace.workspace_id().clone(),
                turn_id: request.turn_id.clone(),
            },
        })
    }

    fn persist_start(
        &self,
        run_id: &str,
        request: &VerificationRequest,
        criteria_json: &str,
        started_at: Timestamp,
    ) -> Result<(), RuntimeError> {
        self.repository.start_verification_run(VerificationRun {
            verification_id: run_id.to_string(),
            session_id: request.session_id.clone(),
            turn_id: request.turn_id.clone(),
            task_id: request.task_id.clone(),
            plan_version: request.plan_version,
            state: VerificationState::Running,
            criteria_json: criteria_json.to_string(),
            result_json: None,
            started_at,
            finished_at: None,
        })
    }

    fn persist_finish(
        &self,
        verification_id: &str,
        state: VerificationState,
        result: &VerificationResult,
        at: Timestamp,
    ) -> Result<(), RuntimeError> {
        let result_json = serde_json::to_string(result).unwrap_or_default();
        self.repository
            .finish_verification_run(verification_id, state, &result_json, at)
    }
}

impl VerifierPort for VerificationRunner {
    fn run(
        &self,
        request: &VerificationRequest,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<VerificationResult, RuntimeError> {
        VerificationRunner::run(self, request, workspace, cancel)
    }
}

/// P02: why a completed dispatch never executed, if it did not. `None` means
/// the tool really ran and the expectation can be evaluated.
///
/// A process that ran and exited non-zero carries `error: None` and process
/// output (`state`/`exit_code`); it stays an executed, failing check. A denied
/// or unlaunched effect carries a typed error and no exit evidence.
fn check_not_executed(result: &ToolResult) -> Option<String> {
    if let Some(error) = &result.error {
        return Some(format!(
            "{}: {}",
            error.code.as_str(),
            error.message_safe
        ));
    }
    let state = result
        .output
        .data
        .as_ref()
        .and_then(|data| data.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    match result.execution_outcome {
        ExecutionOutcome::Succeeded | ExecutionOutcome::Failed => match state.as_str() {
            "TIMEDOUT" => Some("TIMEOUT: the check did not finish before its deadline".to_string()),
            "CANCELLED" => Some("CANCELLED: the check was cancelled before a result".to_string()),
            "SPAWNFAILED" => {
                Some("LAUNCH_FAILED: the check process could not be started".to_string())
            }
            _ => None,
        },
        ExecutionOutcome::Timeout => {
            Some("TIMEOUT: the check did not finish before its deadline".to_string())
        }
        ExecutionOutcome::Cancelled => {
            Some("CANCELLED: the check was cancelled before a result".to_string())
        }
    }
}

fn invalid(criterion: &VerificationCriterion, detail: &str) -> VerificationCheckResult {
    VerificationCheckResult {
        criterion_id: criterion.criterion_id.clone(),
        required: criterion.required,
        passed: false,
        executed: false,
        detail: detail.to_string(),
        evidence: Vec::new(),
        artifact_refs: Vec::new(),
    }
}
