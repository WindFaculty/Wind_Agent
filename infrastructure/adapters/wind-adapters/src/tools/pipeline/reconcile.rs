//! Crash recovery: operations that may have dispatched become
//! `OUTCOME_UNKNOWN`; nothing is replayed automatically.

use crate::persistence::{
    ProcessRegistryRepository, ToolAttemptRepository, ToolOperationRepository,
};
use crate::tools::error::ToolError;
use crate::tools::pipeline::events::append_tool_event;
use crate::tools::pipeline::ToolPipeline;
use serde_json::json;
use wind_tooling::lifecycle::TransitionResult;
use wind_tooling::{ToolAttemptState, ToolOperationState};

/// Counters produced by crash reconciliation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub unknown_operations: u64,
    pub orphaned_processes: u64,
}

impl ToolPipeline {
    /// Crash recovery: operations that may have dispatched become
    /// `OUTCOME_UNKNOWN`; nothing is replayed automatically.
    pub fn reconcile(&self) -> Result<ReconcileReport, ToolError> {
        let operations = self
            .storage
            .read(|conn| ToolOperationRepository.list_may_have_side_effects(conn))?;
        let mut report = ReconcileReport::default();
        for operation in operations {
            if operation.state == ToolOperationState::OutcomeUnknown {
                continue;
            }
            let now = self.clock.now();
            let id = operation.operation_id.clone();
            let attempt_id = self
                .storage
                .read({
                    let id = id.clone();
                    move |conn| ToolAttemptRepository.latest_for_operation(conn, &id)
                })?
                .map(|attempt| attempt.attempt_id);
            let session_id = operation.session_id.clone();
            let turn_id = operation.turn_id.clone();
            let events = self.events.clone();
            let pointer = self.storage.commit(move |tx| {
                let from_dispatching = TransitionResult::new(
                    ToolOperationState::Dispatching,
                    ToolOperationState::OutcomeUnknown,
                    ToolOperationRepository.transition(
                        tx,
                        &id,
                        ToolOperationState::Dispatching,
                        ToolOperationState::OutcomeUnknown,
                        now,
                    )?,
                );
                let from_dispatched = TransitionResult::new(
                    ToolOperationState::Dispatched,
                    ToolOperationState::OutcomeUnknown,
                    ToolOperationRepository.transition(
                        tx,
                        &id,
                        ToolOperationState::Dispatched,
                        ToolOperationState::OutcomeUnknown,
                        now,
                    )?,
                );
                if !from_dispatching.changed && !from_dispatched.changed {
                    // The operation moved on (or was resolved) between the
                    // read and the commit; never emit a stale event.
                    return Err(wind_platform::database::StorageError::Invariant(format!(
                        "tool operation {} was not in flight during recovery",
                        id.as_str()
                    )));
                }
                if let Some(attempt_id) = &attempt_id {
                    ToolAttemptRepository.finish(
                        tx,
                        attempt_id,
                        ToolAttemptState::OutcomeUnknown,
                        None,
                        None,
                        None,
                        None,
                        Some("\"outcome unknown after restart\""),
                        now,
                    )?;
                }
                append_tool_event(
                    &events,
                    tx,
                    "tool.operation.outcome_unknown",
                    &session_id,
                    turn_id.as_ref(),
                    json!({"operation_id": id.as_str(), "reason": "runtime restarted mid-dispatch"}),
                )
                .map_err(|error| wind_platform::database::StorageError::Invariant(error.to_string()))
            })?;
            self.bus.publish(&[pointer]);
            report.unknown_operations += 1;
        }
        let live_processes = self
            .storage
            .read(|conn| ProcessRegistryRepository.list_live(conn))?;
        for process in live_processes {
            let now = self.clock.now();
            let process_id = process.process_id.clone();
            let changed = self.storage.commit(move |tx| {
                ProcessRegistryRepository.mark_ended(tx, &process_id, "ORPHANED", None, now)
            })?;
            if changed {
                report.orphaned_processes += 1;
            }
        }
        Ok(report)
    }
}
