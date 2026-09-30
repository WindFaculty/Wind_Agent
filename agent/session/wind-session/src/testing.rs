//! In-crate test doubles for the session ports.
//!
//! The real `SessionStore` lives in `wind-adapters` (SQLite). These fakes keep
//! rows in memory so a capability test can drive `SessionService` without a
//! database, while still going through a genuine `WriteTx` — the transaction
//! handle is the only thing `wind-platform` owns, and it is real here.
//!
//! Every fake records per-method call counts, so a test can assert on *how
//! many* round trips a code path makes, not only on its result.

use crate::domain::rows::{AgentRow, AgentRunRow, SessionRow, SnapshotRow, TaskRow, TurnRow};
use crate::domain::state::{SessionMode, SessionState};
use crate::error::SessionError;
use crate::lifecycle::SessionService;
use crate::ports::{SessionEventLog, SessionStore};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wind_agent::{TurnPhase, TurnState};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{
    Clock, CorrelationId, IdSource, PrincipalId, SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_platform::database::{OwnerInfo, ReadConn, Storage, StorageError, WriteTx};
use wind_platform::messaging::EventPointer;
use wind_protocol::{EventDraft, EventEnvelope, EventKind};

/// Shared, mutable state behind both fakes.
#[derive(Default)]
struct FakeState {
    sessions: BTreeMap<String, SessionRow>,
    turns: Vec<TurnRow>,
    tasks: Vec<TaskRow>,
    agents: Vec<AgentRow>,
    agent_runs: Vec<AgentRunRow>,
    snapshots: Vec<SnapshotRow>,
    /// Highest allocated event sequence per session.
    sequences: BTreeMap<String, u64>,
    /// How much `update_session_lifecycle` bumps `revision`. The SQL adapter
    /// uses `revision = revision + 1`; tests override it to simulate a writer
    /// whose bookkeeping differs from the caller's assumption.
    revision_step: u64,
    /// Per-port-method call counts, keyed by method name.
    calls: BTreeMap<&'static str, usize>,
    /// When false, `last_event_sequences` falls back to the trait's default
    /// body, which is what a store that has not overridden it does.
    batch_override: bool,
}

impl FakeState {
    /// Default to the adapter's behaviour: one revision per accepted write.
    fn normalized() -> Self {
        Self {
            revision_step: 1,
            batch_override: true,
            ..Self::default()
        }
    }

    fn count(&mut self, method: &'static str) {
        *self.calls.entry(method).or_insert(0) += 1;
    }

    fn turns_of(&self, session_id: &SessionId) -> Vec<TurnRow> {
        self.turns
            .iter()
            .filter(|turn| turn.session_id == *session_id)
            .cloned()
            .collect()
    }
}

/// In-memory [`SessionStore`] that counts every call.
pub struct FakeSessionStore {
    state: Mutex<FakeState>,
}

impl Default for FakeSessionStore {
    fn default() -> Self {
        Self {
            state: Mutex::new(FakeState::normalized()),
        }
    }
}

impl FakeSessionStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().expect("fake session store poisoned")
    }

    /// Number of times the capability called `method` on this port.
    pub fn calls(&self, method: &str) -> usize {
        self.lock().calls.get(method).copied().unwrap_or(0)
    }

    /// Make `update_session_lifecycle` bump `revision` by `step` instead of 1.
    pub fn set_revision_step(&self, step: u64) {
        self.lock().revision_step = step;
    }

    /// Turn the `last_event_sequences` override on or off, so a test can drive
    /// both the batched path and the trait's default loop.
    pub fn set_batch_override(&self, enabled: bool) {
        self.lock().batch_override = enabled;
    }

    /// Read a row back, bypassing the capability (test assertion).
    pub fn session(&self, session_id: &SessionId) -> Option<SessionRow> {
        self.lock().sessions.get(&session_id.to_string()).cloned()
    }

    /// Number of sessions currently stored (proves whether a fork happened).
    pub fn session_count(&self) -> usize {
        self.lock().sessions.len()
    }

    /// Insert a turn row directly (test setup).
    pub fn seed_turn(&self, row: TurnRow) {
        self.lock().turns.push(row);
    }

    /// Rewrite a row's state WITHOUT the matching event.
    ///
    /// Test-only escape hatch used to simulate the one thing recovery cannot
    /// otherwise produce: a row and an event log that disagree. Nothing in the
    /// capability can write state without its event, which is the invariant
    /// these tests would otherwise be unable to violate.
    pub fn force_state(&self, session_id: &SessionId, state: SessionState) {
        let mut guard = self.lock();
        guard.count("force_state");
        guard
            .sessions
            .get_mut(&session_id.to_string())
            .expect("seeded session")
            .state = state;
    }
}

impl SessionStore for FakeSessionStore {
    fn insert_session(&self, _tx: &WriteTx<'_>, row: &SessionRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_session");
        state
            .sessions
            .insert(row.session_id.to_string(), row.clone());
        Ok(())
    }

    fn get_session(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SessionRow>, StorageError> {
        let mut state = self.lock();
        state.count("get_session");
        Ok(state.sessions.get(&session_id.to_string()).cloned())
    }

    fn list_sessions_by_principal(
        &self,
        _conn: &ReadConn<'_>,
        principal_id: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionRow>, StorageError> {
        let mut state = self.lock();
        state.count("list_sessions_by_principal");
        Ok(state
            .sessions
            .values()
            .filter(|row| row.principal_id == *principal_id)
            .filter(|row| include_archived || row.archived_at.is_none())
            .cloned()
            .collect())
    }

    fn list_nonterminal_sessions(
        &self,
        _conn: &ReadConn<'_>,
    ) -> Result<Vec<SessionRow>, StorageError> {
        let mut state = self.lock();
        state.count("list_nonterminal_sessions");
        Ok(state
            .sessions
            .values()
            .filter(|row| !row.state.is_terminal())
            .cloned()
            .collect())
    }

    fn update_session_lifecycle(
        &self,
        _tx: &WriteTx<'_>,
        session_id: &SessionId,
        state_value: SessionState,
        archived_at: Option<Timestamp>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("update_session_lifecycle");
        let step = state.revision_step;
        let key = session_id.to_string();
        let row = state
            .sessions
            .get_mut(&key)
            .ok_or_else(|| StorageError::NotFound {
                kind: "session",
                id: key.clone(),
            })?;
        row.state = state_value;
        row.revision = row.revision.saturating_add(step);
        row.archived_at = archived_at;
        row.updated_at = updated_at;
        Ok(())
    }

    fn list_turns(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRow>, StorageError> {
        let mut state = self.lock();
        state.count("list_turns");
        Ok(state.turns_of(session_id))
    }

    fn max_turn_ordinal(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError> {
        let mut state = self.lock();
        state.count("max_turn_ordinal");
        Ok(state
            .turns_of(session_id)
            .iter()
            .map(|turn| turn.ordinal)
            .max()
            .unwrap_or(0))
    }

    fn insert_turn(&self, _tx: &WriteTx<'_>, row: &TurnRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_turn");
        state.turns.push(row.clone());
        Ok(())
    }

    fn update_turn_state_phase(
        &self,
        _tx: &WriteTx<'_>,
        turn_id: &TurnId,
        state_value: TurnState,
        execution_phase: Option<TurnPhase>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("update_turn_state_phase");
        let row = state
            .turns
            .iter_mut()
            .find(|turn| turn.turn_id == *turn_id)
            .ok_or_else(|| StorageError::NotFound {
                kind: "turn",
                id: turn_id.to_string(),
            })?;
        row.state = state_value;
        row.execution_phase = execution_phase;
        row.updated_at = updated_at;
        Ok(())
    }

    fn list_tasks(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TaskRow>, StorageError> {
        let mut state = self.lock();
        state.count("list_tasks");
        Ok(state
            .tasks
            .iter()
            .filter(|task| task.session_id == *session_id)
            .cloned()
            .collect())
    }

    fn insert_task(&self, _tx: &WriteTx<'_>, row: &TaskRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_task");
        state.tasks.push(row.clone());
        Ok(())
    }

    fn list_agents(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<AgentRow>, StorageError> {
        let mut state = self.lock();
        state.count("list_agents");
        Ok(state
            .agents
            .iter()
            .filter(|agent| agent.session_id == *session_id)
            .cloned()
            .collect())
    }

    fn insert_agent(&self, _tx: &WriteTx<'_>, row: &AgentRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_agent");
        state.agents.push(row.clone());
        Ok(())
    }

    fn insert_agent_run(&self, _tx: &WriteTx<'_>, row: &AgentRunRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_agent_run");
        state.agent_runs.push(row.clone());
        Ok(())
    }

    fn latest_snapshot(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SnapshotRow>, StorageError> {
        let mut state = self.lock();
        state.count("latest_snapshot");
        Ok(state
            .snapshots
            .iter()
            .filter(|row| row.session_id == *session_id)
            .max_by_key(|row| row.created_at)
            .cloned())
    }

    fn insert_snapshot(&self, _tx: &WriteTx<'_>, row: &SnapshotRow) -> Result<(), StorageError> {
        let mut state = self.lock();
        state.count("insert_snapshot");
        state.snapshots.push(row.clone());
        Ok(())
    }

    fn last_event_sequence(
        &self,
        _conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError> {
        let mut state = self.lock();
        state.count("last_event_sequence");
        Ok(state
            .sequences
            .get(&session_id.to_string())
            .copied()
            .unwrap_or(0))
    }

    /// Batched sibling of [`SessionStore::last_event_sequences`].
    ///
    /// With `set_batch_override(false)` this mirrors the trait's default body
    /// (one `last_event_sequence` call per id) so a test can assert the
    /// capability's result does not depend on whether a store overrides it.
    /// It is a copy, not a delegation: delegating to
    /// `<Self as SessionStore>::last_event_sequences` would re-enter this very
    /// method and recurse forever.
    fn last_event_sequences(
        &self,
        conn: &ReadConn<'_>,
        session_ids: &[SessionId],
    ) -> Result<BTreeMap<SessionId, u64>, StorageError> {
        if !self.lock().batch_override {
            let mut sequences = BTreeMap::new();
            for session_id in session_ids {
                sequences.insert(
                    session_id.clone(),
                    self.last_event_sequence(conn, session_id)?,
                );
            }
            return Ok(sequences);
        }
        let mut state = self.lock();
        state.count("last_event_sequences");
        let mut out = BTreeMap::new();
        for session_id in session_ids {
            let sequence = state
                .sequences
                .get(&session_id.to_string())
                .copied()
                .unwrap_or(0);
            out.insert(session_id.clone(), sequence);
        }
        Ok(out)
    }
}

/// In-memory [`SessionEventLog`] sharing the fake store's sequence counter.
pub struct FakeEventLog {
    events: Mutex<Vec<EventEnvelope>>,
    ids: Mutex<Arc<DeterministicIds>>,
}

impl FakeEventLog {
    pub fn new(ids: Arc<DeterministicIds>) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            ids: Mutex::new(ids),
        }
    }

    /// Every envelope appended so far, in append order.
    pub fn envelopes(&self) -> Vec<EventEnvelope> {
        self.events.lock().expect("fake event log poisoned").clone()
    }

    /// Event kinds appended so far, in append order.
    pub fn kinds(&self) -> Vec<String> {
        self.envelopes()
            .into_iter()
            .map(|envelope| envelope.kind.as_str().to_string())
            .collect()
    }
}

impl SessionEventLog for FakeEventLog {
    fn draft(
        &self,
        kind: &str,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        payload: Map<String, Value>,
    ) -> Result<EventDraft, SessionError> {
        let kind = EventKind::new(kind).map_err(|error| SessionError::Event(error.to_string()))?;
        let mut draft = EventDraft::new(kind, session_id.clone(), correlation_id.clone());
        draft.payload = payload;
        Ok(draft)
    }

    fn append(&self, _tx: &WriteTx<'_>, draft: EventDraft) -> Result<EventPointer, SessionError> {
        let mut events = self.events.lock().expect("fake event log poisoned");
        let sequence = events
            .iter()
            .filter(|envelope| envelope.session_id.as_ref() == Some(&draft.session_id))
            .count() as u64
            + 1;
        let event_id = self.ids.lock().expect("fake ids poisoned").event();
        events.push(EventEnvelope {
            event_id: event_id.clone(),
            kind: draft.kind,
            schema_version: wind_protocol::SchemaVersion::CURRENT,
            session_id: Some(draft.session_id.clone()),
            sequence: Some(sequence),
            occurred_at: draft.occurred_at,
            correlation_id: draft.correlation_id,
            causation_id: draft.causation_id,
            durability: None,
            payload: draft.payload,
        });
        Ok(EventPointer {
            event_id,
            session_id: draft.session_id,
            sequence,
        })
    }

    fn read_after(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, SessionError> {
        let events = self.events.lock().expect("fake event log poisoned");
        Ok(events
            .iter()
            .filter(|envelope| envelope.session_id.as_ref() == Some(session_id))
            .filter(|envelope| envelope.sequence.unwrap_or(0) > after_sequence)
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn last_sequence(&self, session_id: &SessionId) -> Result<u64, SessionError> {
        let events = self.events.lock().expect("fake event log poisoned");
        Ok(events
            .iter()
            .filter(|envelope| envelope.session_id.as_ref() == Some(session_id))
            .filter_map(|envelope| envelope.sequence)
            .max()
            .unwrap_or(0))
    }

    fn event_count(&self, session_id: &SessionId) -> Result<u64, SessionError> {
        let events = self.events.lock().expect("fake event log poisoned");
        Ok(events
            .iter()
            .filter(|envelope| envelope.session_id.as_ref() == Some(session_id))
            .count() as u64)
    }
}

/// A capability wired to in-memory ports but a real `WriteTx`.
///
/// The transaction handle is real because `wind-platform` owns it; the rows and
/// events are not, which is exactly the seam a capability test needs.
pub struct Harness {
    /// Held only so the temp root outlives `Storage`; never read.
    #[allow(dead_code)]
    root: tempfile::TempDir,
    pub storage: Arc<Storage>,
    pub service: SessionService,
    pub store: Arc<FakeSessionStore>,
    pub events: Arc<FakeEventLog>,
    pub principal: PrincipalId,
    pub workspace: WorkspaceId,
    pub correlation: CorrelationId,
    pub ids: Arc<DeterministicIds>,
    pub clock: Arc<FakeClock>,
}

impl Harness {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("temp storage root");
        let paths = wind_platform::database::StoragePaths::from_workspace(root.path(), ".wind")
            .expect("storage paths resolve");
        let storage = Arc::new(
            Storage::open(
                paths,
                wind_platform::database::StorageOptions::default(),
                OwnerInfo::new("wind-session-unit"),
            )
            .expect("storage opens"),
        );
        let ids = Arc::new(DeterministicIds::new());
        let clock = Arc::new(FakeClock::at_epoch());
        let store = Arc::new(FakeSessionStore::default());
        let events = Arc::new(FakeEventLog::new(Arc::clone(&ids)));
        let service = SessionService::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Arc::clone(&events) as Arc<dyn SessionEventLog>,
            Arc::clone(&store) as Arc<dyn SessionStore>,
        );
        Self {
            root,
            storage,
            service,
            store,
            events,
            principal: PrincipalId::new("prn_session_unit").expect("principal id"),
            workspace: WorkspaceId::new("wsp_session_unit").expect("workspace id"),
            correlation: CorrelationId::new("corr_session_unit").expect("correlation id"),
            ids,
            clock,
        }
    }

    /// A `SnapshotService` wired to the same ports and the same `WriteTx`.
    pub fn snapshots(&self) -> crate::history::SnapshotService {
        crate::history::SnapshotService::new(
            Arc::clone(&self.storage),
            Arc::clone(&self.ids) as Arc<dyn IdSource>,
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            Arc::clone(&self.events) as Arc<dyn SessionEventLog>,
            Arc::clone(&self.store) as Arc<dyn SessionStore>,
        )
    }

    /// Run one unit of work, mapping a capability error to a rollback marker.
    pub fn commit<T, F>(&self, work: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&SessionService, &WriteTx<'_>) -> Result<T, SessionError> + Send + 'static,
    {
        let service = self.service.clone();
        self.storage
            .commit(move |tx| work(&service, tx).map_err(SessionError::into_storage_error))
    }

    /// Create a session in `CREATED` and return its id.
    pub fn create_session(&self) -> SessionId {
        let principal = self.principal.clone();
        let workspace = self.workspace.clone();
        let correlation = self.correlation.clone();
        self.commit(move |service, tx| {
            service.create_session(tx, &principal, &workspace, SessionMode::New, &correlation)
        })
        .expect("session created")
        .session_id
    }

    /// Apply a lifecycle command in its own unit of work.
    pub fn apply(
        &self,
        session_id: &SessionId,
        command: crate::domain::state::SessionCommand,
    ) -> Result<crate::domain::SessionMutation, StorageError> {
        let session_id = session_id.clone();
        let correlation = self.correlation.clone();
        self.commit(move |service, tx| {
            service.apply_command(tx, &session_id, command, &correlation)
        })
    }

    /// Seed a non-terminal turn so `complete` is refused and recovery holds it.
    pub fn seed_nonterminal_turn(&self, session_id: &SessionId) -> TurnId {
        let turn_id = self.ids.turn();
        let now = self.clock.now();
        self.store.seed_turn(TurnRow {
            turn_id: turn_id.clone(),
            session_id: session_id.clone(),
            ordinal: 1,
            state: TurnState::Running,
            execution_phase: Some(TurnPhase::WaitingModel),
            revision: 0,
            created_at: now,
            updated_at: now,
            cancel_requested_at: None,
            cancel_reason: None,
        });
        turn_id
    }
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}
