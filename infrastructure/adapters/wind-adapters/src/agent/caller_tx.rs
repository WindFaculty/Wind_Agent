//! Implementation of the agent's caller-transaction port over a borrowed
//! storage [`WriteTx`]. Used by `turn.submit` / `turn.cancel`, where the
//! command owns the unit of work.

use crate::agent::events::from_event_pointer;
use crate::agent::session_run_state;
use crate::messaging::EventStore;
use crate::persistence::{
    ModelRequestRepository, SessionRepository, TurnMessageRepository, TurnMessageRow,
    TurnRepository,
};
use wind_agent::ports::session_reader::SessionSnapshot;
use wind_agent::ports::turn_repository::{ModelRequestInfo, NewTurn, TurnMessage, TurnTransaction};
use wind_agent::TurnState;
use wind_agent::{EventPointer as AgentEventPointer, EventSpec, TurnSnapshot};
use wind_kernel::{CorrelationId, RuntimeError, SessionId, Timestamp, TurnId};
use wind_platform::database::{crash_if, FaultPoint, StorageError, WriteTx};
use wind_session::domain::rows::TurnRow;

pub struct StorageTurnTx<'a, 'b> {
    tx: &'a WriteTx<'b>,
    events: EventStore,
}

impl<'a, 'b> StorageTurnTx<'a, 'b> {
    pub fn new(tx: &'a WriteTx<'b>, events: EventStore) -> Self {
        Self { tx, events }
    }
}

fn rt(error: StorageError) -> RuntimeError {
    error.to_runtime("corr_agent")
}

impl TurnTransaction for StorageTurnTx<'_, '_> {
    fn session(&mut self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError> {
        let row = SessionRepository
            .get(&self.tx.as_read(), session_id)
            .map_err(rt)?;
        Ok(row.map(|row| SessionSnapshot {
            session_id: row.session_id,
            state: session_run_state(row.state),
        }))
    }

    fn turn(&mut self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
        let row = TurnRepository
            .get(&self.tx.as_read(), turn_id)
            .map_err(rt)?;
        Ok(row.map(|row| TurnSnapshot {
            session_id: row.session_id,
            state: row.state,
            execution_phase: row.execution_phase,
            cancel_requested: row.cancel_requested_at.is_some(),
        }))
    }

    fn max_turn_ordinal(&mut self, session_id: &SessionId) -> Result<u64, RuntimeError> {
        TurnRepository
            .max_ordinal(&self.tx.as_read(), session_id)
            .map_err(rt)
    }

    fn insert_turn(&mut self, turn: NewTurn) -> Result<(), RuntimeError> {
        TurnRepository
            .insert(
                self.tx,
                &TurnRow {
                    turn_id: turn.turn_id,
                    session_id: turn.session_id,
                    ordinal: turn.ordinal,
                    state: turn.state,
                    execution_phase: turn.execution_phase,
                    revision: turn.revision,
                    created_at: turn.created_at,
                    updated_at: turn.updated_at,
                    cancel_requested_at: None,
                    cancel_reason: None,
                },
            )
            .map_err(rt)
    }

    fn insert_message(&mut self, message: TurnMessage) -> Result<(), RuntimeError> {
        TurnMessageRepository
            .insert(
                self.tx,
                &TurnMessageRow {
                    message_id: message.message_id,
                    session_id: message.session_id,
                    turn_id: message.turn_id,
                    ordinal: message.ordinal,
                    role: message.role,
                    blocks_json: message.blocks_json,
                    partial: message.partial,
                    created_at: message.created_at,
                },
            )
            .map_err(rt)
    }

    fn after_mutation_checkpoint(&mut self) {
        crash_if(FaultPoint::AfterMutation);
    }

    fn requests_for_turn(
        &mut self,
        turn_id: &TurnId,
    ) -> Result<Vec<ModelRequestInfo>, RuntimeError> {
        let rows = ModelRequestRepository
            .list_by_turn(&self.tx.as_read(), turn_id)
            .map_err(rt)?;
        Ok(rows
            .into_iter()
            .map(|row| ModelRequestInfo {
                request_id: row.request_id,
                session_id: row.session_id,
                turn_id: row.turn_id,
                state: row.state,
            })
            .collect())
    }

    fn finish_turn(
        &mut self,
        turn_id: &TurnId,
        state: TurnState,
        at: Timestamp,
    ) -> Result<bool, RuntimeError> {
        TurnRepository
            .finish_state(self.tx, turn_id, state, at)
            .map_err(rt)
    }

    fn request_turn_cancel(
        &mut self,
        turn_id: &TurnId,
        reason: Option<&str>,
        at: Timestamp,
    ) -> Result<bool, RuntimeError> {
        TurnRepository
            .request_cancel(self.tx, turn_id, reason, at)
            .map_err(rt)
    }

    fn cancel_request(&mut self, request_id: &str, at: Timestamp) -> Result<bool, RuntimeError> {
        ModelRequestRepository
            .cancel(self.tx, request_id, at)
            .map_err(rt)
    }

    fn append_event(
        &mut self,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        spec: EventSpec,
    ) -> Result<AgentEventPointer, RuntimeError> {
        let draft = self
            .events
            .draft(&spec.kind, session_id, correlation_id, spec.payload)
            .map_err(|error| rt(StorageError::Invariant(error.to_string())))?;
        let pointer = self
            .events
            .append(self.tx, draft)
            .map_err(|error| rt(StorageError::Invariant(error.to_string())))?;
        Ok(from_event_pointer(&pointer))
    }
}
