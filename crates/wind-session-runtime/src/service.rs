//! Session lifecycle orchestration (G02-04/G02-05).
//!
//! Every mutation is executed inside the caller's unit of work together with
//! its durable event. The service decides transitions; repositories persist.

use crate::error::SessionError;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use wind_contracts::EventEnvelope;
use wind_contracts::{Clock, IdKind, IdSource};
use wind_domain::{
    session_transition, AgentId, AgentRunId, AgentState, CorrelationId, PrincipalId,
    SessionCommand, SessionId, SessionMode, SessionState, TaskId, TaskState, Timestamp, TurnId,
    TurnPhase, TurnState, WorkspaceId,
};
use wind_event_runtime::{EventPointer, EventStore};
use wind_storage::{
    AgentRepository, AgentRow, AgentRunRepository, AgentRunRow, SessionRepository, SessionRow,
    Storage, StorageError, TaskRepository, TaskRow, TurnRepository, TurnRow, WriteTx,
};

/// Result of one accepted session mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMutation {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub archived_at: Option<Timestamp>,
    pub event: EventPointer,
}

/// Session summary for `session list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub workspace_id: WorkspaceId,
    pub archived_at: Option<Timestamp>,
    pub last_sequence: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Full session view for `session show`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
    pub session_id: SessionId,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub state: SessionState,
    pub revision: u64,
    pub mode: SessionMode,
    pub forked_from_session_id: Option<SessionId>,
    pub archived_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub last_sequence: u64,
    pub turns: Vec<TurnRow>,
    pub tasks: Vec<TaskRow>,
    pub agents: Vec<AgentRow>,
    pub nonterminal_turns: u64,
    pub artifacts: u64,
}

/// Turn/task/agent fixture created for later phases (G02 does not run work).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFixture {
    pub turn_id: TurnId,
    pub task_id: TaskId,
    pub agent_id: AgentId,
    pub events: Vec<EventPointer>,
}

/// Session lifecycle service.
#[derive(Clone)]
pub struct SessionService {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    events: EventStore,
}

impl SessionService {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        events: EventStore,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            events,
        }
    }

    /// Insert a session in `CREATED` plus its `session.created` event.
    pub fn create_session(
        &self,
        tx: &WriteTx<'_>,
        principal_id: &PrincipalId,
        workspace_id: &WorkspaceId,
        mode: SessionMode,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let session_id = SessionId::new(self.ids.next_id(IdKind::Session))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let now = self.clock.now();
        let row = SessionRow {
            session_id: session_id.clone(),
            principal_id: principal_id.clone(),
            workspace_id: workspace_id.clone(),
            state: SessionState::Created,
            revision: 0,
            mode,
            forked_from_session_id: None,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        SessionRepository.insert(tx, &row)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let event = self.events.append(
            tx,
            self.events
                .draft(
                    "session.created",
                    &session_id,
                    correlation_id,
                    payload([
                        ("workspace_id", json!(workspace_id.as_str())),
                        ("principal_id", json!(principal_id.as_str())),
                        ("mode", json!(mode.as_str())),
                    ]),
                )
                .map_err(crate::error::SessionError::from)?,
        )?;
        Ok(SessionMutation {
            session_id,
            state: SessionState::Created,
            revision: 0,
            archived_at: None,
            event,
        })
    }

    /// Apply a lifecycle command to an existing session.
    pub fn apply_command(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        command: SessionCommand,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let row = self.load(tx, session_id)?;
        let transition = session_transition(row.state, command)?;
        if transition.archived && row.archived_at.is_some() {
            return Err(wind_domain::DomainError::Conflict {
                reason: format!("session {session_id} is already archived"),
            }
            .into());
        }
        if command == SessionCommand::Complete {
            let turns = TurnRepository.list_by_session(&tx.as_read(), session_id)?;
            let nonterminal = turns
                .iter()
                .filter(|turn| turn.state.is_nonterminal())
                .count();
            if nonterminal > 0 {
                return Err(wind_domain::DomainError::Conflict {
                    reason: format!("session {session_id} has {nonterminal} non-terminal turn(s)"),
                }
                .into());
            }
        }
        let archived_at = if transition.archived {
            Some(self.clock.now())
        } else {
            row.archived_at
        };
        let now = self.clock.now();
        SessionRepository.update_lifecycle(tx, session_id, transition.state, archived_at, now)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let payload = match command {
            SessionCommand::Archive => payload([("state", json!(transition.state.as_str()))]),
            _ => Map::new(),
        };
        let event = self.events.append(
            tx,
            self.events
                .draft(command.event_kind(), session_id, correlation_id, payload)
                .map_err(crate::error::SessionError::from)?,
        )?;
        Ok(SessionMutation {
            session_id: session_id.clone(),
            state: transition.state,
            revision: row.revision + 1,
            archived_at,
            event,
        })
    }

    /// Fork a session into a new `CREATED` session with lineage. The source is
    /// never mutated and no historical side effect is re-executed.
    pub fn fork_session(
        &self,
        tx: &WriteTx<'_>,
        source_id: &SessionId,
        principal_id: &PrincipalId,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let source = self.load(tx, source_id)?;
        if source.principal_id != *principal_id {
            return Err(StorageError::NotFound {
                kind: "session",
                id: source_id.to_string(),
            }
            .into());
        }
        let session_id = SessionId::new(self.ids.next_id(IdKind::Session))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let now = self.clock.now();
        let row = SessionRow {
            session_id: session_id.clone(),
            principal_id: source.principal_id.clone(),
            workspace_id: source.workspace_id.clone(),
            state: SessionState::Created,
            revision: 0,
            mode: SessionMode::New,
            forked_from_session_id: Some(source_id.clone()),
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        SessionRepository.insert(tx, &row)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let event = self.events.append(
            tx,
            self.events
                .draft(
                    "session.forked",
                    &session_id,
                    correlation_id,
                    payload([
                        ("source_session_id", json!(source_id.as_str())),
                        ("workspace_id", json!(source.workspace_id.as_str())),
                    ]),
                )
                .map_err(crate::error::SessionError::from)?,
        )?;
        Ok(SessionMutation {
            session_id,
            state: SessionState::Created,
            revision: 0,
            archived_at: None,
            event,
        })
    }

    /// Create a durable turn/task/agent fixture (state model preparation).
    pub fn seed_turn_fixture(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
    ) -> Result<TurnFixture, SessionError> {
        let session = self.load(tx, session_id)?;
        if session.state != SessionState::Active {
            return Err(wind_domain::DomainError::Conflict {
                reason: format!(
                    "session {session_id} is {}; turns require ACTIVE (TURN_ALREADY_ACTIVE guard)",
                    session.state
                ),
            }
            .into());
        }
        let ordinal = TurnRepository.max_ordinal(&tx.as_read(), session_id)? + 1;
        let now = self.clock.now();
        let turn_id = TurnId::new(self.ids.next_id(IdKind::Turn))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let task_id = TaskId::new(self.ids.next_id(IdKind::Task))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let agent_id = AgentId::new(self.ids.next_id(IdKind::Agent))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let run_id = AgentRunId::new(self.ids.next_id(IdKind::AgentRun))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;

        TurnRepository.insert(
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
            },
        )?;
        TaskRepository.insert(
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
        AgentRepository.insert(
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
        AgentRunRepository.insert(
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
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);

        let events = vec![
            self.events.append(
                tx,
                self.events
                    .draft(
                        "turn.created",
                        session_id,
                        correlation_id,
                        payload([
                            ("turn_id", json!(turn_id.as_str())),
                            ("ordinal", json!(ordinal)),
                        ]),
                    )
                    .map_err(crate::error::SessionError::from)?,
            )?,
            self.events.append(
                tx,
                self.events
                    .draft(
                        "task.created",
                        session_id,
                        correlation_id,
                        payload([
                            ("task_id", json!(task_id.as_str())),
                            ("turn_id", json!(turn_id.as_str())),
                        ]),
                    )
                    .map_err(crate::error::SessionError::from)?,
            )?,
            self.events.append(
                tx,
                self.events
                    .draft(
                        "agent.created",
                        session_id,
                        correlation_id,
                        payload([
                            ("agent_id", json!(agent_id.as_str())),
                            ("turn_id", json!(turn_id.as_str())),
                        ]),
                    )
                    .map_err(crate::error::SessionError::from)?,
            )?,
        ];
        Ok(TurnFixture {
            turn_id,
            task_id,
            agent_id,
            events,
        })
    }

    /// Mark non-terminal turns as `RECOVERY_HOLD` and record a durable
    /// `recovery.started` event. Budgets/attempts are never reset.
    pub fn mark_recovery_hold(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
    ) -> Result<Option<EventPointer>, SessionError> {
        let turns = TurnRepository.list_by_session(&tx.as_read(), session_id)?;
        let mut changed = false;
        for turn in &turns {
            if turn.state.is_nonterminal() && turn.execution_phase != Some(TurnPhase::RecoveryHold)
            {
                TurnRepository.update_state_phase(
                    tx,
                    &turn.turn_id,
                    turn.state,
                    Some(TurnPhase::RecoveryHold),
                    self.clock.now(),
                )?;
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        let pointer = self.events.append(
            tx,
            self.events
                .draft(
                    "recovery.started",
                    session_id,
                    correlation_id,
                    payload([
                        ("reason", json!("startup_recovery")),
                        (
                            "nonterminal_turns",
                            json!(turns.iter().filter(|t| t.state.is_nonterminal()).count()),
                        ),
                    ]),
                )
                .map_err(crate::error::SessionError::from)?,
        )?;
        Ok(Some(pointer))
    }

    /// Load a session inside a transaction or fail with NOT_FOUND.
    pub fn load(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
    ) -> Result<SessionRow, SessionError> {
        SessionRepository
            .get(&tx.as_read(), session_id)?
            .ok_or_else(|| {
                StorageError::NotFound {
                    kind: "session",
                    id: session_id.to_string(),
                }
                .into()
            })
    }

    pub fn show_session(&self, session_id: &SessionId) -> Result<SessionView, SessionError> {
        let session = session_id.clone();
        let view = self.storage.read(move |conn| {
            let row =
                SessionRepository
                    .get(conn, &session)?
                    .ok_or_else(|| StorageError::NotFound {
                        kind: "session",
                        id: session.to_string(),
                    })?;
            let turns = TurnRepository.list_by_session(conn, &session)?;
            let tasks = TaskRepository.list_by_session(conn, &session)?;
            let agents = AgentRepository.list_by_session(conn, &session)?;
            let last_sequence = wind_storage::EventRepository.last_sequence_read(conn, &session)?;
            Ok(SessionView {
                session_id: row.session_id.clone(),
                principal_id: row.principal_id.clone(),
                workspace_id: row.workspace_id.clone(),
                state: row.state,
                revision: row.revision,
                mode: row.mode,
                forked_from_session_id: row.forked_from_session_id.clone(),
                archived_at: row.archived_at,
                created_at: row.created_at,
                updated_at: row.updated_at,
                last_sequence,
                nonterminal_turns: turns
                    .iter()
                    .filter(|turn| turn.state.is_nonterminal())
                    .count() as u64,
                turns,
                tasks,
                agents,
                artifacts: 0,
            })
        })?;
        Ok(view)
    }

    pub fn list_sessions(
        &self,
        principal_id: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionSummary>, SessionError> {
        let principal = principal_id.clone();
        let sessions = self.storage.read(move |conn| {
            let rows = SessionRepository.list_by_principal(conn, &principal, include_archived)?;
            let mut summaries = Vec::with_capacity(rows.len());
            for row in rows {
                let last_sequence =
                    wind_storage::EventRepository.last_sequence_read(conn, &row.session_id)?;
                summaries.push(SessionSummary {
                    session_id: row.session_id,
                    state: row.state,
                    revision: row.revision,
                    workspace_id: row.workspace_id,
                    archived_at: row.archived_at,
                    last_sequence,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                });
            }
            Ok(summaries)
        })?;
        Ok(sessions)
    }

    pub fn history(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, SessionError> {
        // Ensure the session exists so history of an unknown ID is NOT_FOUND.
        let session = session_id.clone();
        let exists = self
            .storage
            .read(move |conn| Ok(SessionRepository.get(conn, &session)?.is_some()))?;
        if !exists {
            return Err(StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            }
            .into());
        }
        Ok(self.events.read_after(session_id, after_sequence, limit)?)
    }

    /// Aggregate counts used by recovery and `doctor`.
    pub fn nonterminal_sessions(&self) -> Result<Vec<SessionRow>, SessionError> {
        self.storage
            .read(|conn| SessionRepository.list_nonterminal(conn))
            .map_err(SessionError::from)
    }
}

fn payload<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
