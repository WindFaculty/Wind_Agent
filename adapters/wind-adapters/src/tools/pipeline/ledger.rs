//! Ledger persistence steps: operation creation, policy provenance, atomic
//! CAS transitions and the rejected-call audit, plus process-ownership rows.

use crate::persistence::{
    ProcessRegistryRepository, ProcessRegistryRow, ToolAttemptRepository, ToolOperationRepository,
    ToolOperationRow,
};
use crate::tools::error::ToolError;
use crate::tools::pipeline::events::append_tool_event;
use crate::tools::pipeline::ToolPipeline;
use serde_json::{json, Value};
use std::sync::Arc;
use wind_kernel::Clock;
use wind_kernel::{CorrelationId, OperationId, SessionId};
use wind_platform::database::Storage;
use wind_security::PolicyDecision;
use wind_tooling::domain::{CanonicalToolCall, SideEffectClass, ToolOperation};
use wind_tooling::execution::AttemptBudget;
use wind_tooling::lifecycle::TransitionResult;
use wind_tooling::ToolOperationState;

impl ToolPipeline {
    pub(crate) fn persist_operation_created(
        &self,
        operation: &ToolOperation,
    ) -> Result<(), ToolError> {
        let now = self.clock.now();
        let operation = operation.clone();
        self.storage.commit(move |tx| {
            ToolOperationRepository.insert(
                tx,
                &ToolOperationRow {
                    operation_id: operation.operation_id.clone(),
                    tool_call_id: operation.tool_call_id.clone(),
                    session_id: operation.session_id.clone(),
                    turn_id: operation.turn_id.clone(),
                    task_id: operation.task_id.clone(),
                    tool_id: operation.tool_id.clone(),
                    tool_version: operation.tool_version,
                    principal_id: operation.principal_id.clone(),
                    workspace_id: operation.workspace_id.clone(),
                    arguments_json: wind_platform::database::canonical_json(&operation.arguments),
                    arguments_hash: operation.arguments_hash.clone(),
                    side_effect_class: operation.side_effect_class.as_str().to_string(),
                    state: ToolOperationState::Created,
                    policy_outcome: None,
                    policy_reason: None,
                    policy_version: None,
                    created_at: now,
                    updated_at: now,
                    authorized_at: None,
                    dispatched_at: None,
                    finished_at: None,
                    error_kind: None,
                    error_code: None,
                    error_message_safe: None,
                },
            )?;
            ToolOperationRepository.transition(
                tx,
                &operation.operation_id,
                ToolOperationState::Created,
                ToolOperationState::Validated,
                now,
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub(crate) fn persist_policy(
        &self,
        operation: &ToolOperation,
        decision: &PolicyDecision,
    ) -> Result<(), ToolError> {
        let operation_id = operation.operation_id.clone();
        let outcome = decision.outcome.as_str().to_string();
        let reason = decision.reason.clone();
        let version = decision.policy_version;
        let now = self.clock.now();
        self.storage.commit(move |tx| {
            ToolOperationRepository.set_policy(tx, &operation_id, &outcome, &reason, version, now)
        })?;
        Ok(())
    }

    /// Atomic CAS. The returned [`TransitionResult`] is the only source the
    /// caller may use to decide whether a state-change event is published.
    pub(crate) fn transition(
        &self,
        operation: &ToolOperation,
        from: ToolOperationState,
        to: ToolOperationState,
    ) -> Result<TransitionResult<ToolOperationState>, ToolError> {
        let id = operation.operation_id.clone();
        let now = self.clock.now();
        let changed = self
            .storage
            .commit(move |tx| ToolOperationRepository.transition(tx, &id, from, to, now))?;
        Ok(TransitionResult::new(from, to, changed))
    }

    pub(crate) fn finish_denied(
        &self,
        operation: &ToolOperation,
        decision: &PolicyDecision,
    ) -> Result<(), ToolError> {
        let id = operation.operation_id.clone();
        let reason = decision.reason.clone();
        let now = self.clock.now();
        let session_id = operation.session_id.clone();
        let turn_id = operation.turn_id.clone();
        let events = self.events.clone();
        let pointer = self.storage.commit(move |tx| {
            let transition = TransitionResult::new(
                ToolOperationState::Validated,
                ToolOperationState::Denied,
                ToolOperationRepository.transition(
                    tx,
                    &id,
                    ToolOperationState::Validated,
                    ToolOperationState::Denied,
                    now,
                )?,
            );
            if !transition.changed {
                // Another actor changed the operation state; the event must
                // not claim a denial that did not persist.
                return Err(wind_platform::database::StorageError::Invariant(format!(
                    "tool operation {} was not VALIDATED when denying",
                    id.as_str()
                )));
            }
            append_tool_event(
                &events,
                tx,
                "tool.operation.denied",
                &session_id,
                turn_id.as_ref(),
                json!({"operation_id": id.as_str(), "reason": reason}),
            )
            .map_err(|error| wind_platform::database::StorageError::Invariant(error.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        Ok(())
    }

    pub(crate) fn load_operation(
        &self,
        operation_id: &OperationId,
    ) -> Result<Option<ToolOperation>, ToolError> {
        let row = self.storage.read({
            let id = operation_id.clone();
            move |conn| ToolOperationRepository.get(conn, &id)
        })?;
        row.as_ref().map(operation_from_row).transpose()
    }

    pub(crate) fn next_attempt_id(&self, operation: &ToolOperation) -> Result<String, ToolError> {
        let number = self.next_attempt_number(operation)?;
        Ok(format!(
            "att_{}_{}",
            operation
                .operation_id
                .as_str()
                .trim_start_matches(OperationId::PREFIX),
            number
        ))
    }

    pub(crate) fn next_attempt_number(&self, operation: &ToolOperation) -> Result<u32, ToolError> {
        let id = operation.operation_id.clone();
        let count = self
            .storage
            .read(move |conn| ToolAttemptRepository.list_by_operation(conn, &id))?
            .len() as u32;
        AttemptBudget::new(self.config.max_attempts_per_operation)
            .next_attempt(count)
            .map_err(|_| {
                ToolError::Conflict(format!(
                    "operation {} exhausted its attempt budget",
                    operation.operation_id
                ))
            })
    }

    pub(crate) fn audit_rejected(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        error: &ToolError,
    ) -> Result<(), ToolError> {
        let events = self.events.clone();
        let session = session_id.clone();
        let call_id = call.tool_call_id.as_str().to_string();
        let tool_name = call.tool_name.clone();
        let reason = error.message_safe();
        let correlation = CorrelationId::new("corr_tool_pipeline")
            .map_err(|e| ToolError::Invariant(e.to_string()))?;
        let pointer = self.storage.commit(move |tx| {
            let payload = json!({"call_id": call_id, "tool_name": tool_name, "reason": reason})
                .as_object()
                .cloned()
                .unwrap_or_default();
            let draft = events
                .draft("tool.call.rejected", &session, &correlation, payload)
                .map_err(|e| wind_platform::database::StorageError::Invariant(e.to_string()))?;
            events
                .append(tx, draft)
                .map_err(|e| wind_platform::database::StorageError::Invariant(e.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        Ok(())
    }

    /// Captures process identity for the ledger as soon as a process starts.
    pub(crate) fn process_capture(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
    ) -> ProcessCapture {
        ProcessCapture::new(
            Arc::clone(&self.storage),
            operation.clone(),
            attempt_id.to_string(),
            Arc::clone(&self.clock),
        )
    }
}

/// Captures process identity for the ledger as soon as a process starts.
pub(crate) struct ProcessCapture {
    storage: Arc<Storage>,
    operation: ToolOperation,
    attempt_id: String,
    clock: Arc<dyn Clock>,
}

impl ProcessCapture {
    fn new(
        storage: Arc<Storage>,
        operation: ToolOperation,
        attempt_id: String,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            storage,
            operation,
            attempt_id,
            clock,
        }
    }

    pub(crate) fn record(&self, process_id: &str, pid: u32) {
        let now = self.clock.now();
        let row = ProcessRegistryRow {
            process_id: process_id.to_string(),
            operation_id: self.operation.operation_id.clone(),
            attempt_id: Some(self.attempt_id.clone()),
            session_id: self.operation.session_id.clone(),
            turn_id: self.operation.turn_id.clone(),
            os_pid: pid,
            executable: self.operation.tool_id.clone(),
            state: "RUNNING".to_string(),
            started_at: now,
            ended_at: None,
            exit_code: None,
            runtime_generation: "live".to_string(),
        };
        if let Err(error) = self
            .storage
            .commit(move |tx| ProcessRegistryRepository.insert(tx, &row))
        {
            tracing::error!(
                component = "wind-tools",
                event = "process_ownership_persist_failed",
                error = %error,
                "process ownership could not be persisted"
            );
        }
    }
}

fn operation_from_row(row: &ToolOperationRow) -> Result<ToolOperation, ToolError> {
    let arguments: Value = serde_json::from_str(&row.arguments_json)
        .map_err(|error| ToolError::Invariant(format!("operation arguments: {error}")))?;
    let side_effect_class = SideEffectClass::parse(&row.side_effect_class).ok_or_else(|| {
        ToolError::Invariant(format!("unknown side effect {}", row.side_effect_class))
    })?;
    Ok(ToolOperation {
        operation_id: row.operation_id.clone(),
        tool_call_id: row.tool_call_id.clone(),
        session_id: row.session_id.clone(),
        turn_id: row.turn_id.clone(),
        task_id: row.task_id.clone(),
        tool_id: row.tool_id.clone(),
        tool_version: row.tool_version,
        principal_id: row.principal_id.clone(),
        workspace_id: row.workspace_id.clone(),
        arguments,
        arguments_hash: row.arguments_hash.clone(),
        side_effect_class,
        state: row.state,
        created_at: row.created_at,
    })
}
