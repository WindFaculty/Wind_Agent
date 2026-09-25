//! P07 session recovery evidence: startup recovery marks in-flight turns
//! `RECOVERY_HOLD` without resetting state, snapshots are validated and a
//! corrupt snapshot is rebuilt from authoritative state.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::agent::repository::StorageTurnRepository;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{PrincipalRepository, TurnRepository, WorkspaceRepository};
use wind_agent::ports::turn_repository::ClearHoldRequest;
use wind_agent::ports::turn_repository::TurnRepository as AgentTurnPort;
use wind_agent::{EventSpec, TurnPhase, TurnState};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{CorrelationId, PrincipalId, SessionId, Timestamp, TurnId, WorkspaceId};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_session::recovery::SessionRecovery;
use wind_session::{SessionCommand, SessionMode, SessionState};
use wind_session::{SessionError, SessionService, SnapshotLoad, SnapshotService};
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Harness {
    _root: TempDir,
    storage: Arc<Storage>,
    sessions: SessionService,
    snapshots: SnapshotService,
    events: EventStore,
    clock: Arc<dyn Clock>,
    principal: PrincipalId,
    workspace: WorkspaceId,
    correlation: CorrelationId,
}

impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
        let storage = Arc::new(
            Storage::open(
                paths,
                StorageOptions::default(),
                OwnerInfo::new("p07-recovery"),
            )
            .unwrap(),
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
        let event_log: Arc<dyn wind_session::ports::SessionEventLog> = Arc::new(events.clone());
        let sessions = SessionService::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Arc::clone(&event_log),
            Arc::clone(&store),
        );
        let snapshots = SnapshotService::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
            event_log,
            store,
        );
        Self {
            _root: root,
            storage,
            sessions,
            snapshots,
            events,
            clock: clock as Arc<dyn Clock>,
            principal: PrincipalId::new("prn_p07").unwrap(),
            workspace: WorkspaceId::new("wsp_p07").unwrap(),
            correlation: CorrelationId::new("corr_p07").unwrap(),
        }
    }

    /// Create a session, start it and seed one non-terminal turn.
    fn active_session_with_turn(&self) -> SessionId {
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
        let sessions = self.sessions.clone();
        let principal = self.principal.clone();
        let workspace = self.workspace.clone();
        let correlation = self.correlation.clone();
        let session_id = self
            .storage
            .commit(move |tx| {
                sessions
                    .create_session(tx, &principal, &workspace, SessionMode::New, &correlation)
                    .map_err(SessionError::into_storage_error)
            })
            .unwrap()
            .session_id;
        let sessions = self.sessions.clone();
        let session = session_id.clone();
        let correlation = self.correlation.clone();
        self.storage
            .commit(move |tx| {
                sessions
                    .apply_command(tx, &session, SessionCommand::Start, &correlation)
                    .map_err(SessionError::into_storage_error)
            })
            .unwrap();
        let sessions = self.sessions.clone();
        let session = session_id.clone();
        let correlation = self.correlation.clone();
        self.storage
            .commit(move |tx| {
                sessions
                    .seed_turn_fixture(tx, &session, &correlation)
                    .map_err(SessionError::into_storage_error)
            })
            .unwrap();
        session_id
    }
}

#[test]
fn recovery_marks_nonterminal_turns_without_resetting_state() {
    let harness = Harness::new();
    let session_id = harness.active_session_with_turn();

    let report = SessionRecovery::recover(
        &harness.storage,
        &harness.sessions,
        &harness.snapshots,
        &harness.correlation,
    )
    .unwrap();
    assert_eq!(report.sessions_scanned, 1);
    assert_eq!(report.sessions_with_hold, 1);
    assert_eq!(report.recovery_events, 1);
    assert_eq!(report.snapshots_missing, 1);
    assert_eq!(report.projections_rebuilt, 1);

    let turns = harness
        .storage
        .read(|conn| TurnRepository.list_by_session(conn, &session_id))
        .unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].state, TurnState::Created);
    assert_eq!(turns[0].execution_phase, Some(TurnPhase::RecoveryHold));

    // A second recovery pass is a no-op: the hold is already durable.
    let sessions = harness.sessions.clone();
    let session = session_id.clone();
    let correlation = harness.correlation.clone();
    let pointer = harness
        .storage
        .commit(move |tx| {
            sessions
                .mark_recovery_hold(tx, &session, &correlation)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap();
    assert!(pointer.is_none());
}

#[test]
fn valid_snapshot_accelerates_and_corruption_rebuilds_from_authority() {
    let harness = Harness::new();
    let session_id = harness.active_session_with_turn();

    let report = harness.snapshots.create_snapshot(&session_id).unwrap();
    assert!(report.event_cursor >= 2);
    assert!(matches!(
        harness.snapshots.load_latest(&session_id).unwrap(),
        SnapshotLoad::Valid { .. }
    ));
    let projection = harness.snapshots.projection(&session_id).unwrap();
    assert_eq!(projection.snapshot_used, Some(report.snapshot_id.clone()));
    assert!(!projection.rebuilt_from_authority);
    assert_eq!(projection.projection.state, SessionState::Active);

    // Corrupt the file: authority is never replaced, the snapshot is rejected
    // and the projection is rebuilt from durable state + events.
    let path = harness
        .storage
        .paths()
        .runtime_root()
        .join(&report.rel_path);
    std::fs::write(&path, b"{ not a snapshot").unwrap();
    assert!(matches!(
        harness.snapshots.load_latest(&session_id).unwrap(),
        SnapshotLoad::Rejected { .. }
    ));
    let projection = harness.snapshots.projection(&session_id).unwrap();
    assert!(projection.rebuilt_from_authority);
    assert_eq!(projection.snapshot_used, None);
    assert_eq!(projection.projection.state, SessionState::Active);

    let recovery = SessionRecovery::recover(
        &harness.storage,
        &harness.sessions,
        &harness.snapshots,
        &harness.correlation,
    )
    .unwrap();
    assert_eq!(recovery.snapshots_valid, 0);
    assert_eq!(recovery.snapshots_rejected, 1);
    assert_eq!(recovery.sessions_scanned, 1);
    assert_eq!(recovery.sessions_with_hold, 1);
}

/// WA01.P1.T3/T4: a held turn is resumed by an explicit, durable transition;
/// the resume is idempotent and never resets the turn state, budget or
/// attempts.
#[test]
fn recovery_hold_resumes_once_and_keeps_the_turn_state() {
    let harness = Harness::new();
    let session_id = harness.active_session_with_turn();
    SessionRecovery::recover(
        &harness.storage,
        &harness.sessions,
        &harness.snapshots,
        &harness.correlation,
    )
    .unwrap();

    let turns = harness
        .storage
        .read(|conn| TurnRepository.list_by_session(conn, &session_id))
        .unwrap();
    let turn_id = turns[0].turn_id.clone();
    assert_eq!(turns[0].execution_phase, Some(TurnPhase::RecoveryHold));

    let repository = StorageTurnRepository::new(
        Arc::clone(&harness.storage),
        harness.events.clone(),
        Arc::clone(&harness.clock),
    );
    let event = EventSpec::new(
        "turn.resumed",
        serde_json::json!({"turn_id": turn_id.as_str(), "reason": "test_resume"})
            .as_object()
            .cloned()
            .unwrap(),
    );
    let request = |turn_id: &TurnId| ClearHoldRequest {
        turn_id: turn_id.clone(),
        session_id: session_id.clone(),
        correlation_id: harness.correlation.clone(),
        event: event.clone(),
    };

    let first = repository.clear_turn_hold(request(&turn_id)).unwrap();
    assert!(first.cleared, "a held turn must be resumable once");
    assert!(first.event.is_some(), "the resume must be durable");

    let turns = harness
        .storage
        .read(|conn| TurnRepository.list_by_session(conn, &session_id))
        .unwrap();
    assert_eq!(turns[0].state, TurnState::Created, "state must not change");
    assert_eq!(turns[0].execution_phase, None, "the hold must be cleared");

    let second = repository.clear_turn_hold(request(&turn_id)).unwrap();
    assert!(!second.cleared, "a second resume is a no-op");
    assert!(second.event.is_none(), "no duplicate resume event");

    let events = harness
        .storage
        .read(|conn| {
            wind_adapters::persistence::EventRepository.read_after(conn, &session_id, 0, 100)
        })
        .unwrap();
    let resumed = events
        .iter()
        .filter(|event| event.kind == "turn.resumed")
        .count();
    assert_eq!(resumed, 1, "exactly one resume event must be durable");
}
