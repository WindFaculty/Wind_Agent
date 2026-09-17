//! Agent facade: chat turns and the coding loop.
//!
//! The facade owns the *orchestration* only: it builds the durable `turn.submit`
//! command, runs the agent loop and reports the outcome. Model execution never
//! happens inside a SQLite transaction (G03 contract).

use crate::bootstrap::error::AppError;
use crate::composition::adapters::AgentWorkspace;
use crate::composition::core_modules::{map, RuntimeCore};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use wind_adapters::persistence::{
    ModelRequestRepository, ModelToolCallRow, ToolOperationRepository, TurnMessageRow,
};
use wind_agent::{
    command_plan, CodingReport, ModelStreamConsumer as GatewayConsumer, TurnPhase, TurnRunReport,
};
use wind_kernel::{ErrorCode, OperationId, RuntimeError, SessionId, TurnId};
use wind_model::domain::CancelToken;
use wind_protocol::{CommandKind, CommandReceipt};
use wind_tooling::ToolOperationState;

use wind_workspace::ResolvedWorkspaceContext;

/// Runtime facade for agent work: chat, turns and coding tasks.
pub struct AgentFacade {
    core: Arc<RuntimeCore>,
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
                ToolOperationState::Dispatching
                | ToolOperationState::Dispatched
                | ToolOperationState::OutcomeUnknown => Some(format!(
                    "operation {} may have an unresolved external effect ({})",
                    operation.operation_id,
                    operation.state.as_str()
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

/// Cancellation outcome: either signalled to an in-process runner (which owns
/// the terminal persistence) or durably executed as a command.
#[derive(Debug, Clone)]
pub enum CancelTurnOutcome {
    Requested { turn_id: TurnId },
    Durable { receipt: CommandReceipt },
}
