//! P07 session lifecycle evidence: create / start / pause / resume / complete /
//! archive, fork lineage, invalid transitions and durable history — real SQLite,
//! deterministic ids/clock.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{PrincipalRepository, SessionRepository, WorkspaceRepository};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{CorrelationId, PrincipalId, SessionId, Timestamp, WorkspaceId};
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};
use wind_session::{SessionCommand, SessionMode, SessionState};
use wind_session::{SessionError, SessionMutation, SessionService};
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Harness {
    _root: TempDir,
    storage: Arc<Storage>,
    sessions: SessionService,
    principal: PrincipalId,
    workspace: WorkspaceId,
    correlation: CorrelationId,
}

impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
        let storage = Arc::new(
            Storage::open(paths, StorageOptions::default(), OwnerInfo::new("p07-test")).unwrap(),
        );
        let ids = Arc::new(DeterministicIds::new());
        let clock = Arc::new(FakeClock::at_epoch());
        let events = EventStore::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let store: Arc<dyn wind_session::ports::SessionStore> =
            Arc::new(wind_adapters::persistence::SqliteSessionStore);
        let sessions = SessionService::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Arc::new(events) as Arc<dyn wind_session::ports::SessionEventLog>,
            store,
        );
        Self {
            _root: root,
            storage,
            sessions,
            principal: PrincipalId::new("prn_p07").unwrap(),
            workspace: WorkspaceId::new("wsp_p07").unwrap(),
            correlation: CorrelationId::new("corr_p07").unwrap(),
        }
    }

    fn seed_identity(&self) {
        let principal = self.principal.clone();
        let workspace = self.workspace.clone();
        let now = Timestamp::from_unix_seconds(0).unwrap();
        self.storage
            .commit(move |tx| {
                PrincipalRepository.upsert(
                    tx,
                    &PrincipalRow {
                        principal_id: principal.clone(),
                        kind: "local_user".to_string(),
                        display_name: None,
                        created_at: now,
                    },
                )?;
                WorkspaceRepository.insert(
                    tx,
                    &WorkspaceRow {
                        workspace_id: workspace.clone(),
                        principal_id: principal.clone(),
                        canonical_root: "C:/fixture".to_string(),
                        created_at: now,
                        archived_at: None,
                    },
                )
            })
            .unwrap();
    }

    fn create(&self) -> SessionId {
        self.seed_identity();
        let sessions = self.sessions.clone();
        let principal = self.principal.clone();
        let workspace = self.workspace.clone();
        let correlation = self.correlation.clone();
        self.storage
            .commit(move |tx| {
                sessions
                    .create_session(tx, &principal, &workspace, SessionMode::New, &correlation)
                    .map_err(SessionError::into_storage_error)
            })
            .unwrap()
            .session_id
    }

    fn apply(
        &self,
        session_id: &SessionId,
        command: SessionCommand,
    ) -> Result<SessionMutation, StorageError> {
        let sessions = self.sessions.clone();
        let session_id = session_id.clone();
        let correlation = self.correlation.clone();
        self.storage.commit(move |tx| {
            sessions
                .apply_command(tx, &session_id, command, &correlation)
                .map_err(SessionError::into_storage_error)
        })
    }
}

#[test]
fn full_lifecycle_transitions_and_events() {
    let harness = Harness::new();
    let session_id = harness.create();
    assert_eq!(
        harness
            .apply(&session_id, SessionCommand::Start)
            .unwrap()
            .state,
        SessionState::Active
    );
    assert_eq!(
        harness
            .apply(&session_id, SessionCommand::Pause)
            .unwrap()
            .state,
        SessionState::Paused
    );
    assert_eq!(
        harness
            .apply(&session_id, SessionCommand::Resume)
            .unwrap()
            .state,
        SessionState::Active
    );
    assert_eq!(
        harness
            .apply(&session_id, SessionCommand::Complete)
            .unwrap()
            .state,
        SessionState::Completed
    );
    let archived = harness.apply(&session_id, SessionCommand::Archive).unwrap();
    assert_eq!(archived.state, SessionState::Completed);
    assert!(archived.archived_at.is_some());

    let events = harness.sessions.history(&session_id, 0, 100).unwrap();
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "session.created",
            "session.started",
            "session.paused",
            "session.resumed",
            "session.completed",
            "session.archived",
        ]
    );

    let view = harness.sessions.show_session(&session_id).unwrap();
    assert_eq!(view.state, SessionState::Completed);
    assert_eq!(view.revision, 5);
    assert!(view.archived_at.is_some());
    let summaries = harness
        .sessions
        .list_sessions(&harness.principal, true)
        .unwrap();
    assert_eq!(summaries.len(), 1);
}

#[test]
fn invalid_transition_is_rejected_and_nothing_persists() {
    let harness = Harness::new();
    let session_id = harness.create();
    harness.apply(&session_id, SessionCommand::Start).unwrap();

    let error = harness
        .apply(&session_id, SessionCommand::Start)
        .expect_err("ACTIVE + start is invalid");
    assert!(matches!(error, StorageError::CommandRejected(_)), "{error}");

    let events = harness.sessions.history(&session_id, 0, 100).unwrap();
    assert_eq!(events.len(), 2);
}

#[test]
fn fork_creates_new_session_and_never_mutates_the_source() {
    let harness = Harness::new();
    let source_id = harness.create();
    harness.apply(&source_id, SessionCommand::Start).unwrap();

    let sessions = harness.sessions.clone();
    let principal = harness.principal.clone();
    let correlation = harness.correlation.clone();
    let source = source_id.clone();
    let forked = harness
        .storage
        .commit(move |tx| {
            sessions
                .fork_session(tx, &source, &principal, &correlation)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap();
    assert_ne!(forked.session_id, source_id);
    assert_eq!(forked.state, SessionState::Created);

    let source = harness.sessions.show_session(&source_id).unwrap();
    assert_eq!(source.state, SessionState::Active);
    assert_eq!(source.revision, 1);

    let forked_view = harness.sessions.show_session(&forked.session_id).unwrap();
    assert_eq!(forked_view.forked_from_session_id, Some(source_id));
    assert_eq!(forked_view.workspace_id, harness.workspace);
}

#[test]
fn complete_is_rejected_while_a_nonterminal_turn_exists() {
    let harness = Harness::new();
    let session_id = harness.create();
    harness.apply(&session_id, SessionCommand::Start).unwrap();
    let sessions = harness.sessions.clone();
    let session = session_id.clone();
    let correlation = harness.correlation.clone();
    harness
        .storage
        .commit(move |tx| {
            sessions
                .seed_turn_fixture(tx, &session, &correlation)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap();

    let error = harness
        .apply(&session_id, SessionCommand::Complete)
        .expect_err("non-terminal turn blocks completion");
    assert!(matches!(error, StorageError::CommandRejected(_)), "{error}");

    let view = harness.sessions.show_session(&session_id).unwrap();
    assert_eq!(view.nonterminal_turns, 1);
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.tasks.len(), 1);
    assert_eq!(view.agents.len(), 1);
}

#[test]
fn history_of_unknown_session_is_not_found() {
    let harness = Harness::new();
    let unknown = SessionId::new("ses_missing").unwrap();
    let error = harness
        .sessions
        .history(&unknown, 0, 10)
        .expect_err("unknown session");
    assert!(matches!(
        error,
        SessionError::Storage(StorageError::NotFound { .. })
    ));
}

#[test]
fn load_inside_transaction_matches_persisted_row() {
    let harness = Harness::new();
    let session_id = harness.create();
    let row = harness
        .storage
        .read(|conn| SessionRepository.get(conn, &session_id))
        .unwrap()
        .expect("session persisted");
    assert_eq!(row.state, SessionState::Created);
    assert_eq!(row.principal_id, harness.principal);
    assert_eq!(row.workspace_id, harness.workspace);
}
