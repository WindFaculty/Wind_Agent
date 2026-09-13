//! Deterministic verification (G04-11).
//!
//! Model text never marks a task complete. Every criterion runs through the
//! same tool pipeline as the agent's own calls, produces durable evidence and
//! is persisted to `verification_runs`.

use crate::coding::{ToolDispatch, ToolDispatchOutcome};
use serde_json::{json, Value};
use std::sync::Arc;
use wind_contracts::dto::{CanonicalToolCall, ToolCallScope};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::{
    VerificationCheckResult, VerificationCriterion, VerificationRequest, VerificationResult,
};
use wind_contracts::{Clock, IdKind, IdSource};
use wind_domain::{ErrorCode, RuntimeError, Timestamp, ToolCallId, VerificationState};
use wind_storage::{Storage, VerificationRunRepository, VerificationRunRow};
use wind_workspace::ResolvedWorkspaceContext;

/// Executes verification plans deterministically.
pub struct VerificationRunner {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    dispatch: Arc<dyn ToolDispatch>,
}

impl VerificationRunner {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        dispatch: Arc<dyn ToolDispatch>,
    ) -> Self {
        Self {
            storage,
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
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<VerificationResult, RuntimeError> {
        let started_at = self.clock.now();
        // Repair rounds re-run the same plan. Every execution is a distinct,
        // durable verification run, so the persisted id carries an ordinal
        // while the logical plan id stays stable.
        let ordinal = self
            .storage
            .read({
                let turn = request.turn_id.clone();
                move |conn| VerificationRunRepository.list_by_turn(conn, &turn)
            })
            .map_err(storage_error)?
            .len() as u32
            + 1;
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
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> VerificationCheckResult {
        let (tool_name, arguments, expectation) = match criterion.kind.as_str() {
            "command_exit_zero" => {
                let Some(executable) = criterion.params.get("executable").and_then(Value::as_str)
                else {
                    return invalid(criterion, "command_exit_zero requires params.executable");
                };
                let mut arguments = json!({"executable": executable});
                if let Some(args) = criterion.params.get("args") {
                    arguments["args"] = args.clone();
                }
                if let Some(cwd) = criterion.params.get("cwd") {
                    arguments["cwd"] = cwd.clone();
                }
                if let Some(timeout) = criterion.params.get("timeout_ms") {
                    arguments["timeout_ms"] = timeout.clone();
                }
                ("exec", arguments, Expectation::ExitZero)
            }
            "file_exists" => {
                let Some(path) = criterion.params.get("path").and_then(Value::as_str) else {
                    return invalid(criterion, "file_exists requires params.path");
                };
                ("read_file", json!({"path": path}), Expectation::FileExists)
            }
            "file_hash_equals" => {
                let (Some(path), Some(expected)) = (
                    criterion.params.get("path").and_then(Value::as_str),
                    criterion.params.get("sha256").and_then(Value::as_str),
                ) else {
                    return invalid(
                        criterion,
                        "file_hash_equals requires params.path and params.sha256",
                    );
                };
                (
                    "read_file",
                    json!({"path": path}),
                    Expectation::HashEquals(expected.to_string()),
                )
            }
            "file_changed" => {
                let Some(path) = criterion.params.get("path").and_then(Value::as_str) else {
                    return invalid(criterion, "file_changed requires params.path");
                };
                let baseline = criterion
                    .params
                    .get("baseline_sha256")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                (
                    "read_file",
                    json!({"path": path}),
                    Expectation::HashChanged(baseline),
                )
            }
            other => {
                return invalid(criterion, &format!("unknown criterion kind {other:?}"));
            }
        };

        let call = match self.synthetic_call(request, workspace, tool_name, arguments) {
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
                let data = result.output.data.clone().unwrap_or(Value::Null);
                let (passed, detail) = match expectation {
                    Expectation::ExitZero => {
                        let exit = data.get("exit_code").and_then(Value::as_i64);
                        let state = data.get("state").and_then(Value::as_str).unwrap_or("");
                        let passed = exit == Some(0) && state == "EXITED";
                        let command = command_display(criterion);
                        let mut detail = if passed {
                            format!("command {command} exited 0")
                        } else {
                            format!("command {command} exited {exit:?} state={state:?}")
                        };
                        if !passed {
                            // The repair prompt must carry actionable evidence:
                            // the failing command plus the relevant output.
                            append_output(&mut detail, "stdout", &data, 4_000);
                            append_output(&mut detail, "stderr", &data, 2_000);
                        }
                        (passed, detail)
                    }
                    Expectation::FileExists => (
                        result.execution_outcome
                            == wind_contracts::dto::ExecutionOutcome::Succeeded,
                        format!("read outcome {:?}", result.execution_outcome),
                    ),
                    Expectation::HashEquals(expected) => {
                        let actual = data
                            .get("content_hash")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        (
                            actual == expected,
                            format!("expected {expected}, found {actual}"),
                        )
                    }
                    Expectation::HashChanged(baseline) => {
                        let actual = data
                            .get("content_hash")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let changed = match &baseline {
                            Some(baseline) => !actual.is_empty() && &actual != baseline,
                            None => !actual.is_empty(),
                        };
                        (changed, format!("baseline {baseline:?}, found {actual}"))
                    }
                };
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
        workspace: &ResolvedWorkspaceContext,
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
                workspace_id: workspace.workspace_id.clone(),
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
        let row = VerificationRunRow {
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
        };
        self.storage
            .commit(move |tx| VerificationRunRepository.insert(tx, &row))
            .map_err(storage_error)?;
        Ok(())
    }

    fn persist_finish(
        &self,
        verification_id: &str,
        state: VerificationState,
        result: &VerificationResult,
        at: Timestamp,
    ) -> Result<(), RuntimeError> {
        let id = verification_id.to_string();
        let result_json = serde_json::to_string(result).unwrap_or_default();
        self.storage
            .commit(move |tx| VerificationRunRepository.finish(tx, &id, state, &result_json, at))
            .map_err(storage_error)?;
        Ok(())
    }
}

fn storage_error(error: wind_storage::StorageError) -> RuntimeError {
    RuntimeError::new(ErrorCode::StorageError, error.to_string(), "verification")
}

/// Convenience: build a verification plan for "fix the failing test" tasks.
pub fn command_plan(
    verification_id: impl Into<String>,
    session_id: wind_domain::SessionId,
    turn_id: wind_domain::TurnId,
    command: (&str, Vec<&str>),
) -> VerificationRequest {
    VerificationRequest {
        verification_id: verification_id.into(),
        session_id,
        turn_id,
        task_id: None,
        plan_version: 1,
        criteria: vec![VerificationCriterion {
            criterion_id: "required_command".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: json!({
                "executable": command.0,
                "args": command.1,
            }),
        }],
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

/// Human-readable command for the repair prompt (executable + args).
fn command_display(criterion: &VerificationCriterion) -> String {
    let executable = criterion
        .params
        .get("executable")
        .and_then(Value::as_str)
        .unwrap_or("<missing executable>");
    let args = criterion
        .params
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if args.is_empty() {
        executable.to_string()
    } else {
        format!("{executable} {args}")
    }
}

/// Append a bounded tail of a command output field. The tail is preferred
/// because failing assertions and summaries are usually emitted last; the
/// note says how much was cut so the model knows evidence is incomplete.
fn append_output(detail: &mut String, field: &str, data: &Value, limit: usize) {
    let Some(raw) = data.get(field).and_then(Value::as_str) else {
        return;
    };
    if raw.trim().is_empty() {
        return;
    }
    let tail: String = if raw.chars().count() > limit {
        let skip = raw.chars().count() - limit;
        raw.chars().skip(skip).collect()
    } else {
        raw.to_string()
    };
    detail.push('\n');
    detail.push_str(field);
    detail.push_str(" (tail");
    if tail.len() < raw.len() {
        detail.push_str(", truncated");
    }
    detail.push_str("):\n");
    detail.push_str(tail.trim_end());
}

enum Expectation {
    ExitZero,
    FileExists,
    HashEquals(String),
    HashChanged(Option<String>),
}
