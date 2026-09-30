//! Durable turn/task/agent fixture creation (state model preparation).

use super::{payload, SessionService};
use crate::domain::rows::{AgentRow, AgentRunRow, TaskRow, TurnRow};
use crate::domain::{SessionState, TurnFixture};
use crate::error::SessionError;
use serde_json::json;
use wind_agent::{AgentState, TaskState, TurnPhase, TurnState};
use wind_kernel::IdKind;
use wind_kernel::{AgentId, AgentRunId, CorrelationId, SessionId, TaskId, TurnId};
use wind_platform::database::{crash_if, FaultPoint, StorageError, WriteTx};

impl SessionService {
    /// Create a durable turn/task/agent fixture (state model preparation).
    pub fn seed_turn_fixture(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
    ) -> Result<TurnFixture, SessionError> {
        let session = self.load(tx, session_id)?;
        if session.state != SessionState::Active {
            return Err(wind_kernel::DomainError::Conflict {
                reason: format!(
                    "session {session_id} is {}; turns require ACTIVE (TURN_ALREADY_ACTIVE guard)",
                    session.state
                ),
            }
            .into());
        }
        let ordinal = self.store.max_turn_ordinal(&tx.as_read(), session_id)? + 1;
        let now = self.clock.now();
        let turn_id = TurnId::new(self.ids.next_id(IdKind::Turn))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let task_id = TaskId::new(self.ids.next_id(IdKind::Task))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let agent_id = AgentId::new(self.ids.next_id(IdKind::Agent))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let run_id = AgentRunId::new(self.ids.next_id(IdKind::AgentRun))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;

        self.store.insert_turn(
            tx,
            &TurnRow {
                turn_id: turn_id.clone(),
                session_id: session_id.clone(),
                ordinal,
                state: TurnState::Created,
                execution_phase: Some(TurnPhase::WaitingModel),
                revision: 0,
                created_at: now,
                updated_at: now,
                cancel_requested_at: None,
                cancel_reason: None,
            },
        )?;
        self.store.insert_task(
            tx,
            &TaskRow {
                task_id: task_id.clone(),
                session_id: session_id.clone(),
                turn_id: Some(turn_id.clone()),
                state: TaskState::Pending,
                revision: 0,
                created_at: now,
                updated_at: now,
            },
        )?;
        self.store.insert_agent(
            tx,
            &AgentRow {
                agent_id: agent_id.clone(),
                session_id: session_id.clone(),
                state: AgentState::Created,
                revision: 0,
                created_at: now,
                updated_at: now,
            },
        )?;
        self.store.insert_agent_run(
            tx,
            &AgentRunRow {
                run_id,
                agent_id: agent_id.clone(),
                turn_id: Some(turn_id.clone()),
                state: AgentState::Created,
                created_at: now,
                updated_at: now,
            },
        )?;
        crash_if(FaultPoint::AfterMutation);

        let events = vec![
            self.events.append(
                tx,
                self.events.draft(
                    "turn.created",
                    session_id,
                    correlation_id,
                    payload([
                        ("turn_id", json!(turn_id.as_str())),
                        ("ordinal", json!(ordinal)),
                    ]),
                )?,
            )?,
            self.events.append(
                tx,
                self.events.draft(
                    "task.created",
                    session_id,
                    correlation_id,
                    payload([
                        ("task_id", json!(task_id.as_str())),
                        ("turn_id", json!(turn_id.as_str())),
                    ]),
                )?,
            )?,
            self.events.append(
                tx,
                self.events.draft(
                    "agent.created",
                    session_id,
                    correlation_id,
                    payload([
                        ("agent_id", json!(agent_id.as_str())),
                        ("turn_id", json!(turn_id.as_str())),
                    ]),
                )?,
            )?,
        ];
        Ok(TurnFixture {
            turn_id,
            task_id,
            agent_id,
            events,
        })
    }
}
