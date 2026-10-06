//! Agent facade: chat turns and the coding loop.
//!
//! The facade owns the *orchestration* only: it builds the durable `turn.submit`
//! command, runs the agent loop and reports the outcome. Model execution never
//! happens inside a SQLite transaction (G03 contract).

use crate::bootstrap::error::AppError;
use crate::composition::adapters::AgentWorkspace;
use crate::composition::core_modules::{map, RuntimeCore};
use crate::composition::recovery::operation_blocks_resume;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_adapters::agent::context_measurement::ContextMeasurementSnapshot;
use wind_adapters::persistence::{
    ControlExecutionRepository, ControlExecutionViewRow, ModelRequestRepository, ModelToolCallRow,
    ToolOperationRepository, TurnMessageRow,
};
use wind_agent::{
    command_plan, CodingReport, ModelStreamConsumer as GatewayConsumer, TurnPhase, TurnRunReport,
};
use wind_kernel::{ErrorCode, OperationId, RuntimeError, SessionId, TurnId};
use wind_model::domain::CancelToken;
use wind_platform::database::{crash_if, FaultPoint, StorageError};
use wind_protocol::{CommandKind, CommandReceipt};
use wind_tooling::{SideEffectClass, ToolOperationState};

use wind_workspace::ResolvedWorkspaceContext;

/// Runtime facade for agent work: chat, turns and coding tasks.
pub struct AgentFacade {
    pub(crate) core: Arc<RuntimeCore>,
}

impl AgentFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
    }

    /// WA01.P1.T3/T4: a held turn may only re-enter the model loop when no
    /// unresolved external effect exists. Anything that may have dispatched
    /// must be reconciled first; resuming it here would risk a duplicate
    /// effect, so the retry fails with a finite reason instead.
    fn resume_held_if_safe(
        &self,
        turn_id: &TurnId,
        block_on_pending_approval: bool,
    ) -> Result<bool, AppError> {
        let Some(snapshot) = self.core.model.agent().turn_snapshot(turn_id)? else {
            return Ok(false);
        };
        if snapshot.state.is_terminal() || snapshot.execution_phase != Some(TurnPhase::RecoveryHold)
        {
            return Ok(false);
        }
        let id = turn_id.clone();
        let operations = self
            .core
            .storage
            .read(move |conn| ToolOperationRepository.list_by_turn(conn, &id))?;
        let id = turn_id.clone();
        let live_requests = self
            .core
            .storage
            .read(move |conn| ModelRequestRepository.count_nonterminal_by_turn(conn, &id))?;
        if live_requests > 0 {
            return Err(AppError::Rejected(RuntimeError::new(
                ErrorCode::InvalidTransition,
                format!(
                    "turn {turn_id} is held for recovery and still has {live_requests} \
                     non-terminal model request(s); another runtime may own it"
                ),
                self.core.correlation_id.as_str(),
            )));
        }
        for operation in &operations {
            let blocker = match operation.state {
                state if operation_blocks_resume(state) => Some(format!(
                    "operation {} may have an unresolved external effect ({})",
                    operation.operation_id,
                    state.as_str()
                )),
                ToolOperationState::WaitingApproval if block_on_pending_approval => Some(format!(
                    "operation {} is waiting for an approval decision",
                    operation.operation_id
                )),
                _ => None,
            };
            if let Some(reason) = blocker {
                return Err(AppError::Rejected(RuntimeError::new(
                    ErrorCode::InvalidTransition,
                    format!(
                        "turn {turn_id} is held for recovery: {reason}; \
                         reconcile the operation before resuming"
                    ),
                    self.core.correlation_id.as_str(),
                )));
            }
        }
        Ok(self
            .core
            .model
            .agent()
            .resume_held_turn(turn_id, &self.core.correlation_id)?)
    }

    /// Submit a chat turn: the command creates the durable turn/user message,
    /// then the direct strategy streams the model response to `consumer`.
    pub fn chat(
        &self,
        session_id: &SessionId,
        text: &str,
        idempotency_key: Option<&str>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<ChatOutcome, AppError> {
        let payload = map([
            ("session_id", json!(session_id.as_str())),
            ("input", json!({"kind": "text", "text": text})),
        ]);
        let envelope =
            self.core
                .commands
                .build_command(CommandKind::TurnSubmit, payload, idempotency_key)?;
        let receipt = self.core.commands.execute(&envelope)?;
        let turn_id = turn_id_from_receipt(&receipt)?;
        // A retry of the same logical request resumes its held turn when the
        // durable state proves no unresolved effect exists.
        self.resume_held_if_safe(&turn_id, true)?;
        let report = self.core.model.agent().run_turn(
            &turn_id,
            &self.core.correlation_id,
            consumer,
            cancel,
        )?;
        Ok(ChatOutcome { receipt, report })
    }

    /// Run an already-created turn (resume path after user confirmation).
    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<TurnRunReport, AppError> {
        Ok(self.core.model.agent().run_turn(
            turn_id,
            &self.core.correlation_id,
            consumer,
            cancel,
        )?)
    }

    /// Cancel a turn. In-process runners are signalled (the runner persists the
    /// terminal state); otherwise a durable `turn.cancel` command is used.
    pub fn cancel_turn(
        &self,
        turn_id: &TurnId,
        reason: Option<&str>,
    ) -> Result<CancelTurnOutcome, AppError> {
        if self.core.model.agent().signal_cancel(turn_id) {
            return Ok(CancelTurnOutcome::Requested {
                turn_id: turn_id.clone(),
            });
        }
        let mut payload = map([("turn_id", json!(turn_id.as_str()))]);
        if let Some(reason) = reason {
            payload.insert("reason".to_string(), json!(reason));
        }
        let envelope = self
            .core
            .commands
            .build_command(CommandKind::TurnCancel, payload, None)?;
        let receipt = self.core.commands.execute(&envelope)?;
        Ok(CancelTurnOutcome::Durable { receipt })
    }

    /// P5: bounded, read-only context measurement for the builds this runtime
    /// actually served.
    ///
    /// Counts, denominators, rates and task identifiers only — never prompt
    /// text, a rendered pack entry, an evidence payload or reasoning. A zero
    /// counter proves nothing about a turn that never built context, and the
    /// snapshot's `scope` field states what this call site can and cannot
    /// observe (refresh lag, useful-context ratio and pack churn are UNKNOWN,
    /// not zero). These token counts are the context engine's own estimate and
    /// are never billing.
    pub fn context_measurement(&self) -> ContextMeasurementSnapshot {
        self.core.model.context_measurement.snapshot()
    }

    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>, AppError> {
        Ok(self
            .core
            .model
            .agent()
            .session_messages(session_id, limit)?
            .into_iter()
            .map(|message| TurnMessageRow {
                message_id: message.message_id,
                session_id: message.session_id,
                turn_id: message.turn_id,
                ordinal: message.ordinal,
                role: message.role,
                blocks_json: message.blocks_json,
                partial: message.partial,
                created_at: message.created_at,
            })
            .collect())
    }

    pub fn turn_tool_calls(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCallRow>, AppError> {
        Ok(self
            .core
            .model
            .agent()
            .tool_calls_for_turn(turn_id)?
            .into_iter()
            .map(tool_call_row)
            .collect())
    }

    /// Run a coding task: durable turn + coding loop (model → tool → model)
    /// with deterministic verification.
    #[allow(clippy::too_many_arguments)]
    pub fn coding_task(
        &self,
        session_id: &SessionId,
        text: &str,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        idempotency_key: Option<&str>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<CodingTaskOutcome, AppError> {
        let workspace = self.core.resolve_workspace_context(workspace_root)?;
        self.core
            .tooling
            .pipeline
            .refresh_for_task()
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let payload = map([
            ("session_id", json!(session_id.as_str())),
            ("input", json!({"kind": "text", "text": text})),
        ]);
        let envelope =
            self.core
                .commands
                .build_command(CommandKind::TurnSubmit, payload, idempotency_key)?;
        let receipt = self.core.commands.execute(&envelope)?;
        let turn_id = turn_id_from_receipt(&receipt)?;
        // Same-key retry after a crash: continue the held logical turn when it
        // is safe; otherwise fail closed with the unresolved-effect reason.
        self.resume_held_if_safe(&turn_id, true)?;
        let plan = verify_command.map(|(executable, args)| {
            command_plan(
                format!("ver_{}", turn_id.as_str()),
                session_id.clone(),
                turn_id.clone(),
                (&executable, args.iter().map(String::as_str).collect()),
            )
        });
        let report = self.core.tooling.coding.run(
            &turn_id,
            session_id,
            &AgentWorkspace::new(workspace.clone()),
            &self.core.correlation_id,
            consumer,
            cancel,
            plan.as_ref(),
        )?;
        Ok(CodingTaskOutcome {
            receipt,
            turn_id,
            report,
            workspace,
        })
    }

    /// Persist a coding execution and its turn before returning acceptance.
    /// The queue row is inserted by `ChatCommandHandler` in the very same
    /// transaction as `turn.submit` and command idempotency.
    pub fn accept_coding_execution(
        &self,
        session_id: &SessionId,
        text: &str,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        idempotency_key: &str,
    ) -> Result<AcceptedCodingExecution, AppError> {
        // Validate/resolve before acceptance; execution re-resolves it after a
        // restart and never trusts a path kept only in memory.
        self.core.resolve_workspace_context(workspace_root)?;
        let semantic = json!({
            "session_id": session_id.as_str(),
            "goal": text,
            "workspace_root": workspace_root.to_string_lossy(),
            "verify": verify_command.as_ref().map(|(command, args)| json!({
                "command": command,
                "args": args,
            })),
        });
        let digest = Sha256::digest(serde_json::to_vec(&semantic).unwrap_or_default());
        let payload_hash = hex_digest(&digest);
        let operation_id = format!("cex_{}", &payload_hash[..24]);
        let payload = map([
            ("session_id", json!(session_id.as_str())),
            ("input", json!({"kind": "text", "text": text})),
            (
                "control_execution",
                json!({
                    "operation_id": operation_id,
                    "payload_hash": payload_hash,
                    "workspace_root": workspace_root.to_string_lossy(),
                    "verify": verify_command.as_ref().map(|(command, args)| json!({
                        "command": command,
                        "args": args,
                    })),
                }),
            ),
        ]);
        let envelope = self.core.commands.build_command(
            CommandKind::TurnSubmit,
            payload,
            Some(idempotency_key),
        )?;
        // P01 failpoint: abort before the acceptance transaction commits, so a
        // restart must not observe any phantom accepted task.
        crash_if(FaultPoint::BeforeAcceptCommit);
        let receipt = self.core.commands.execute(&envelope)?;
        // P01 failpoint: the acceptance row, turn and idempotency record are
        // committed; abort before the client receives its ACK.
        crash_if(FaultPoint::AfterAcceptCommit);
        let turn_id = turn_id_from_receipt(&receipt)?;
        let operation_id = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("operation_id"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                AppError::Internal("turn.submit receipt is missing operation_id".to_string())
            })?
            .to_string();
        Ok(AcceptedCodingExecution {
            operation_id,
            session_id: session_id.clone(),
            turn_id,
            state: "QUEUED".to_string(),
            receipt,
        })
    }

    /// Atomically claim a queued execution. A RUNNING execution is never
    /// reclaimed: an expired lease cannot prove the prior mutator stopped.
    /// Startup recovery moves such rows to NEEDS_RECONCILIATION instead.
    pub fn claim_coding_execution(
        &self,
        operation_id: &str,
        owner: &str,
        lease_seconds: u64,
    ) -> Result<Option<CodingExecutionClaim>, AppError> {
        let operation_id = operation_id.to_string();
        let owner = owner.to_string();
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        self.core
            .storage
            .commit(move |tx| {
                let Some(row) =
                    ControlExecutionRepository.claim(tx, &operation_id, &owner, lease_seconds)?
                else {
                    return Ok(None);
                };
                let session_id = parse_session_id(row.session_id.clone())?;
                let turn_id = parse_turn_id(row.turn_id.clone())?;
                append_execution_event(
                    &events,
                    tx,
                    "control.execution.started",
                    &session_id,
                    &correlation,
                    event_payload(&[
                        ("operation_id", json!(row.operation_id)),
                        ("turn_id", json!(turn_id.as_str())),
                        ("claim_generation", json!(row.generation)),
                    ]),
                )?;
                Ok(Some(CodingExecutionClaim {
                    operation_id: row.operation_id,
                    session_id,
                    turn_id,
                    workspace_root: PathBuf::from(row.workspace_root),
                    goal: row.goal,
                    verify_command: row.verify_json.as_deref().and_then(parse_verify),
                    generation: row.generation,
                }))
            })
            .map_err(AppError::from)
    }

    /// Execute a previously accepted turn. No new turn or idempotency record is
    /// created here; the worker only runs the identity it successfully claimed.
    pub fn run_accepted_coding(
        &self,
        claim: &CodingExecutionClaim,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<CodingExecutionOutcome, AppError> {
        let workspace = self.core.resolve_workspace_context(&claim.workspace_root)?;
        self.core
            .tooling
            .pipeline
            .refresh_for_task()
            .map_err(|error| AppError::Internal(error.to_string()))?;
        self.resume_held_if_safe(&claim.turn_id, true)?;
        let plan = claim.verify_command.as_ref().map(|(executable, args)| {
            command_plan(
                format!("ver_{}", claim.turn_id.as_str()),
                claim.session_id.clone(),
                claim.turn_id.clone(),
                (
                    executable.as_str(),
                    args.iter().map(String::as_str).collect(),
                ),
            )
        });
        let report = self.core.tooling.coding.run(
            &claim.turn_id,
            &claim.session_id,
            &AgentWorkspace::new(workspace.clone()),
            &self.core.correlation_id,
            consumer,
            cancel,
            plan.as_ref(),
        )?;
        Ok(CodingExecutionOutcome { report, workspace })
    }

    /// Fenced terminal commit. Returns false when cancellation/takeover already
    /// won or the caller's generation is stale.
    pub fn finish_coding_execution(
        &self,
        operation_id: &str,
        generation: u64,
        state: &str,
        result: Option<serde_json::Value>,
        failure_safe: Option<String>,
    ) -> Result<bool, AppError> {
        let view = self.coding_execution(operation_id)?;
        let operation_id = operation_id.to_string();
        let state = state.to_string();
        let result_json = result.map(|value| value.to_string());
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        let session_id = view
            .as_ref()
            .and_then(|view| SessionId::new(view.session_id.clone()).ok());
        let turn_id = view.map(|view| view.turn_id);
        self.core
            .storage
            .commit(move |tx| {
                let changed = ControlExecutionRepository.finish(
                    tx,
                    &operation_id,
                    generation,
                    &state,
                    result_json.as_deref(),
                    failure_safe.as_deref(),
                )?;
                if changed {
                    if let (Some(session_id), Some(turn_id)) = (&session_id, &turn_id) {
                        append_execution_event(
                            &events,
                            tx,
                            "control.execution.finished",
                            session_id,
                            &correlation,
                            event_payload(&[
                                ("operation_id", json!(operation_id)),
                                ("turn_id", json!(turn_id)),
                                ("state", json!(state)),
                            ]),
                        )?;
                    }
                }
                Ok(changed)
            })
            .map_err(AppError::from)
    }

    pub fn wait_coding_execution(
        &self,
        operation_id: &str,
        generation: u64,
        result: serde_json::Value,
    ) -> Result<bool, AppError> {
        let view = self.coding_execution(operation_id)?;
        let operation_id = operation_id.to_string();
        let result_json = result.to_string();
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        let session_id = view
            .as_ref()
            .and_then(|view| SessionId::new(view.session_id.clone()).ok());
        let turn_id = view.map(|view| view.turn_id);
        self.core
            .storage
            .commit(move |tx| {
                let changed = ControlExecutionRepository.wait_for_approval(
                    tx,
                    &operation_id,
                    generation,
                    &result_json,
                )?;
                if changed {
                    if let (Some(session_id), Some(turn_id)) = (&session_id, &turn_id) {
                        append_execution_event(
                            &events,
                            tx,
                            "control.execution.waiting_approval",
                            session_id,
                            &correlation,
                            event_payload(&[
                                ("operation_id", json!(operation_id)),
                                ("turn_id", json!(turn_id)),
                                ("state", json!("WAITING_APPROVAL")),
                            ]),
                        )?;
                    }
                }
                Ok(changed)
            })
            .map_err(AppError::from)
    }

    pub fn heartbeat_coding_execution(
        &self,
        operation_id: &str,
        generation: u64,
        lease_seconds: u64,
    ) -> Result<bool, AppError> {
        let operation_id = operation_id.to_string();
        self.core
            .storage
            .commit(move |tx| {
                ControlExecutionRepository.heartbeat(tx, &operation_id, generation, lease_seconds)
            })
            .map_err(AppError::from)
    }

    pub fn coding_execution(
        &self,
        operation_id: &str,
    ) -> Result<Option<CodingExecutionView>, AppError> {
        let operation_id = operation_id.to_string();
        self.core
            .storage
            .read(move |conn| {
                let row = ControlExecutionRepository.get(conn, &operation_id)?;
                Ok(row.map(CodingExecutionView::from_row))
            })
            .map_err(AppError::from)
    }

    /// Return the newest nonterminal model request for a turn. This exposes
    /// only its opaque request id so the control layer can join secret-free
    /// router progress to the durable execution without exposing storage rows.
    pub fn latest_active_model_request_id(
        &self,
        raw_turn_id: &str,
    ) -> Result<Option<String>, AppError> {
        let turn_id =
            TurnId::new(raw_turn_id).map_err(|error| AppError::Internal(error.to_string()))?;
        self.core
            .storage
            .read(move |conn| {
                let rows = ModelRequestRepository.list_by_turn(conn, &turn_id)?;
                Ok(rows.into_iter().rev().find_map(|row| {
                    (!matches!(
                        row.state.as_str(),
                        "COMPLETED" | "FAILED" | "CANCELLED" | "INTERRUPTED"
                    ))
                    .then_some(row.request_id)
                }))
            })
            .map_err(AppError::from)
    }

    /// Startup recovery: queued work is safe to claim; work that was RUNNING
    /// is not blindly replayed because an arbitrary tool may already have
    /// produced an effect without a durable result.
    pub fn recover_control_executions(&self) -> Result<Vec<String>, AppError> {
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        self.core
            .storage
            .commit(move |tx| {
                let report = ControlExecutionRepository.recover(tx)?;
                for row in report.quarantined {
                    let session_id = parse_session_id(row.session_id)?;
                    append_execution_event(
                        &events,
                        tx,
                        "control.execution.recovery_quarantined",
                        &session_id,
                        &correlation,
                        event_payload(&[
                            ("operation_id", json!(row.operation_id)),
                            (
                                "reason",
                                json!("host restarted with possible external effect"),
                            ),
                        ]),
                    )?;
                }
                Ok(report.queued)
            })
            .map_err(AppError::from)
    }

    pub(crate) fn cancellation_is_safe(&self, operation_id: &str) -> Result<bool, AppError> {
        let Some(view) = self.coding_execution(operation_id)? else {
            return Ok(false);
        };
        if !view.cancel_requested {
            return Ok(false);
        }
        let turn_id = parse_turn_id(view.turn_id)?;
        let operations = self
            .core
            .storage
            .read(move |conn| ToolOperationRepository.list_by_turn(conn, &turn_id))?;
        let unsafe_effect = operations.iter().any(|operation| {
            let no_effect = matches!(
                operation.error_code.as_deref(),
                Some(
                    "POLICY_DENIED"
                        | "APPROVAL_DENIED"
                        | "APPROVAL_MISMATCH"
                        | "SANDBOX_UNAVAILABLE"
                        | "CAPABILITY_UNSUPPORTED"
                        | "LAUNCH_FAILED"
                )
            );
            operation_blocks_resume(operation.state)
                || (!no_effect
                    && operation.dispatched_at.is_some()
                    && SideEffectClass::parse(&operation.side_effect_class)
                        .map(|class| class.mutates())
                        .unwrap_or(true))
        });
        Ok(!unsafe_effect)
    }

    /// Resume a coding turn that paused for approval: execute the approved
    /// operation, persist its result and continue the loop.
    #[allow(clippy::too_many_arguments)]
    pub fn resume_coding(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        operation_id: &OperationId,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<CodingReport, AppError> {
        let workspace = self.core.resolve_workspace_context(workspace_root)?;
        let result = self
            .core
            .tooling
            .resume_operation(operation_id, &workspace, cancel)?;
        let provider_call_id = self
            .core
            .model
            .agent()
            .provider_call_id_for(turn_id, result.tool_call_id.as_str())?
            .unwrap_or_else(|| result.tool_call_id.as_str().to_string());
        self.core.model.agent().append_tool_result_message(
            turn_id,
            &provider_call_id,
            json!({
                "tool_call_id": result.tool_call_id.as_str(),
                "result": serde_json::to_value(&result).unwrap_or(serde_json::Value::Null),
            }),
        )?;
        let plan = verify_command.map(|(executable, args)| {
            command_plan(
                format!("ver_{}", turn_id.as_str()),
                session_id.clone(),
                turn_id.clone(),
                (&executable, args.iter().map(String::as_str).collect()),
            )
        });
        // The approved operation was just executed; clear the recovery hold so
        // the loop can continue the same turn (pending approvals do not block
        // this explicit path).
        self.resume_held_if_safe(turn_id, false)?;
        Ok(self.core.tooling.coding.run(
            turn_id,
            session_id,
            &AgentWorkspace::new(workspace.clone()),
            &self.core.correlation_id,
            consumer,
            cancel,
            plan.as_ref(),
        )?)
    }
}

fn turn_id_from_receipt(receipt: &CommandReceipt) -> Result<TurnId, AppError> {
    // CommandRuntime represents domain rejection as a typed receipt so the
    // transaction outcome can still be audited. Do not collapse that typed
    // conflict into an INTERNAL "missing turn_id" error at the facade.
    if let Some(error) = &receipt.error {
        return Err(AppError::Rejected(error.clone()));
    }
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("turn_id"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| AppError::Internal("turn.submit receipt is missing turn_id".to_string()))?;
    TurnId::new(raw).map_err(|error| AppError::Internal(error.to_string()))
}

fn tool_call_row(call: wind_agent::ModelToolCall) -> ModelToolCallRow {
    ModelToolCallRow {
        call_id: call.call_id,
        request_id: call.request_id,
        turn_id: call.turn_id,
        provider_call_id: call.provider_call_id,
        tool_name: call.tool_name,
        arguments_json: call.arguments_json,
        status: call.status,
        created_at: call.created_at,
    }
}

/// Result of one chat turn.
#[derive(Debug, Clone)]
pub struct ChatOutcome {
    pub receipt: CommandReceipt,
    pub report: TurnRunReport,
}

/// Result of one coding task run.
#[derive(Debug, Clone)]
pub struct CodingTaskOutcome {
    pub receipt: CommandReceipt,
    pub turn_id: TurnId,
    pub report: CodingReport,
    pub workspace: ResolvedWorkspaceContext,
}

#[derive(Debug, Clone)]
pub struct AcceptedCodingExecution {
    pub operation_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub state: String,
    pub receipt: CommandReceipt,
}

#[derive(Debug, Clone)]
pub struct CodingExecutionClaim {
    pub operation_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub workspace_root: PathBuf,
    pub goal: String,
    pub verify_command: Option<(String, Vec<String>)>,
    pub generation: u64,
}

#[derive(Debug, Clone)]
pub struct CodingExecutionOutcome {
    pub report: CodingReport,
    pub workspace: ResolvedWorkspaceContext,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodingExecutionView {
    pub operation_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub state: String,
    pub claim_generation: u64,
    pub result: Option<serde_json::Value>,
    pub failure: Option<String>,
    pub accepted_at: String,
    pub updated_at: String,
    /// A cancel request is durably recorded. This is never evidence that the
    /// underlying effect stopped.
    #[serde(default)]
    pub cancel_requested: bool,
    /// Honest effect-stop state: `NOT_STARTED`, `IN_FLIGHT`, `STOPPING`,
    /// `STOPPED`, `COMPLETED`, `FAILED` or `UNKNOWN`.
    #[serde(default)]
    pub effect_state: String,
    #[serde(default)]
    pub reconciled_at: Option<String>,
    #[serde(default)]
    pub reconcile: Option<serde_json::Value>,
    /// Secret-free state reported by the router while this execution's model
    /// request is active. The host omits it when no router observer is wired.
    #[serde(default)]
    pub router_progress: Option<RouterProgressView>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RouterProgressView {
    pub state: String,
    pub model_id: String,
    pub provider_id: Option<String>,
    pub retry_after_ms: Option<u64>,
    pub note: String,
}

impl CodingExecutionView {
    pub(crate) fn from_row(row: ControlExecutionViewRow) -> Self {
        let cancel_requested = row.cancel_requested_at.is_some() || row.state == "CANCEL_REQUESTED";
        let effect_state = effect_state(&row.state).to_string();
        Self {
            operation_id: row.operation_id,
            session_id: row.session_id,
            turn_id: row.turn_id,
            state: row.state,
            claim_generation: row.claim_generation,
            result: row
                .result_json
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            failure: row.failure_safe,
            accepted_at: row.accepted_at,
            updated_at: row.updated_at,
            cancel_requested,
            effect_state,
            reconciled_at: row.reconciled_at,
            reconcile: row
                .reconcile_json
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            router_progress: None,
        }
    }
}

/// Honest effect-stop projection for an execution state. A cancel request only
/// ever reaches `STOPPING`; `STOPPED` requires the worker's terminal write.
pub(crate) fn effect_state(state: &str) -> &'static str {
    match state {
        "QUEUED" => "NOT_STARTED",
        "RUNNING" => "IN_FLIGHT",
        "CANCEL_REQUESTED" => "STOPPING",
        "WAITING_APPROVAL" => "WAITING_APPROVAL",
        "CANCELLED" => "STOPPED",
        "COMPLETED" => "COMPLETED",
        "FAILED" => "FAILED",
        _ => "UNKNOWN",
    }
}

/// Build a canonical JSON payload map for a control-execution event.
pub(crate) fn event_payload(
    entries: &[(&str, serde_json::Value)],
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (key, value) in entries {
        map.insert((*key).to_string(), value.clone());
    }
    map
}

/// Append one durable control-execution event inside the caller's unit of work.
pub(crate) fn append_execution_event(
    events: &wind_adapters::messaging::EventStore,
    tx: &wind_platform::database::WriteTx<'_>,
    kind: &str,
    session_id: &SessionId,
    correlation_id: &wind_kernel::CorrelationId,
    payload: serde_json::Map<String, serde_json::Value>,
) -> Result<(), StorageError> {
    let draft = events
        .draft(kind, session_id, correlation_id, payload)
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
    events
        .append(tx, draft)
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
    Ok(())
}

fn parse_session_id(raw: String) -> Result<SessionId, wind_platform::database::StorageError> {
    SessionId::new(raw.clone()).map_err(|_| {
        wind_platform::database::StorageError::Corrupt(format!(
            "invalid session id in control_executions: {raw}"
        ))
    })
}

fn parse_turn_id(raw: String) -> Result<TurnId, wind_platform::database::StorageError> {
    TurnId::new(raw.clone()).map_err(|_| {
        wind_platform::database::StorageError::Corrupt(format!(
            "invalid turn id in control_executions: {raw}"
        ))
    })
}

fn parse_verify(raw: &str) -> Option<(String, Vec<String>)> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let command = value.get("command")?.as_str()?.to_string();
    let args = value
        .get("args")
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some((command, args))
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Cancellation outcome: either signalled to an in-process runner (which owns
/// the terminal persistence) or durably executed as a command.
#[derive(Debug, Clone)]
pub enum CancelTurnOutcome {
    Requested { turn_id: TurnId },
    Durable { receipt: CommandReceipt },
}
