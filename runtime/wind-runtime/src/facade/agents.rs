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
use wind_agent_runtime::{CodingReport, GatewayConsumer, TurnRunReport};
use wind_domain::{OperationId, SessionId, TurnId};
use wind_model::domain::CancelToken;
use wind_protocol::{CommandKind, CommandReceipt};
use wind_storage::{ModelToolCallRow, TurnMessageRow};
use wind_workspace::ResolvedWorkspaceContext;

/// Runtime facade for agent work: chat, turns and coding tasks.
pub struct AgentFacade {
    core: Arc<RuntimeCore>,
}

impl AgentFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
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
            .session_messages(session_id, limit)?)
    }

    pub fn turn_tool_calls(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCallRow>, AppError> {
        Ok(self.core.model.agent().tool_calls_for_turn(turn_id)?)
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
        let plan = verify_command.map(|(executable, args)| {
            wind_agent_runtime::command_plan(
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
            wind_agent_runtime::command_plan(
                format!("ver_{}", turn_id.as_str()),
                session_id.clone(),
                turn_id.clone(),
                (&executable, args.iter().map(String::as_str).collect()),
            )
        });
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
