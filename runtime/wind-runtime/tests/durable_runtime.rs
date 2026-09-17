//! G02 integration evidence: vertical slice, lifecycle, idempotency, event
//! replay, snapshots, artifacts, recovery and backup/restore — all with real
//! SQLite, a real filesystem and no Python/credentials.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::TempDir;
use wind_adapters::persistence::{CommandIdempotencyRepository, EventRepository};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{ErrorCode, PrincipalId};
use wind_platform::database::{ConnectionSettings, ReadPool, StorageError, StoragePaths};
use wind_runtime::{
    AppError, Clock, CommandKind, IdSource, LoggingMode, ReceiptDisposition, RuntimeOptions,
    SessionId, SessionProjection, WindRuntime,
};

struct Harness {
    workspace: TempDir,
    ids: Arc<DeterministicIds>,
    clock: Arc<FakeClock>,
    principal: PrincipalId,
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
            ids: Arc::new(DeterministicIds::new()),
            clock: Arc::new(FakeClock::at_epoch()),
            principal: PrincipalId::new("prn_g02").unwrap(),
        }
    }

    fn open(&self) -> WindRuntime {
        self.open_with_grace(std::time::Duration::from_secs(300))
    }

    fn open_with_grace(&self, grace: std::time::Duration) -> WindRuntime {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(self.principal.clone());
        options.id_source = Some(Arc::clone(&self.ids) as Arc<dyn IdSource>);
        options.clock = Some(Arc::clone(&self.clock) as Arc<dyn Clock>);
        options.artifact_grace = Some(grace);
        options.logging_mode = LoggingMode::External;
        WindRuntime::open(options).expect("runtime opens")
    }

    fn payload(&self, session_id: &SessionId) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([(
            "session_id".to_string(),
            serde_json::json!(session_id.as_str()),
        )])
    }

    fn create_session(&self, runtime: &WindRuntime, key: &str) -> SessionId {
        let workspace = runtime
            .sessions
            .ensure_workspace(self.workspace.path())
            .unwrap();
        let payload = serde_json::Map::from_iter([
            (
                "workspace_id".to_string(),
                serde_json::json!(workspace.workspace_id.as_str()),
            ),
            ("mode".to_string(), serde_json::json!("new")),
        ]);
        let envelope = runtime
            .build_command(CommandKind::SessionCreate, payload, Some(key))
            .unwrap();
        let receipt = runtime.execute(&envelope).unwrap();
        assert_eq!(receipt.disposition, ReceiptDisposition::Accepted);
        SessionId::new(
            receipt.result.unwrap()["session_id"]
                .as_str()
                .unwrap()
                .to_string(),
        )
        .unwrap()
    }

    fn command(
        &self,
        runtime: &WindRuntime,
        kind: CommandKind,
        session_id: &SessionId,
        key: &str,
    ) -> wind_runtime::CommandReceipt {
        let envelope = runtime
            .build_command(kind, self.payload(session_id), Some(key))
            .unwrap();
        runtime.execute(&envelope).unwrap()
    }

    fn apply(
        &self,
        runtime: &WindRuntime,
        kind: CommandKind,
        session_id: &SessionId,
        key: &str,
    ) -> wind_runtime::CommandReceipt {
        self.command(runtime, kind, session_id, key)
    }
}

fn read_pool(workspace: &std::path::Path) -> ReadPool {
    let paths = StoragePaths::from_workspace(workspace, ".wind").unwrap();
    ReadPool::new(
        paths.database_path(),
        ConnectionSettings {
            durability: wind_platform::database::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

fn runtime_paths(workspace: &std::path::Path) -> StoragePaths {
    StoragePaths::from_workspace(workspace, ".wind").unwrap()
}

fn session_count(workspace: &std::path::Path) -> u64 {
    read_pool(workspace)
        .with_connection(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(StorageError::from)
        })
        .unwrap() as u64
}

fn event_count(workspace: &std::path::Path, session: &SessionId) -> u64 {
    let session = session.clone();
    read_pool(workspace)
        .with_connection(move |conn| EventRepository.count(conn, &session))
        .unwrap()
}

#[test]
fn g02_scenario_01_durable_session_survives_restart() {
    let harness = Harness::new();
    let session_id = {
        let runtime = harness.open();
        let session_id = harness.create_session(&runtime, "K-CREATE-1");
        let receipt = harness.apply(
            &runtime,
            CommandKind::SessionStart,
            &session_id,
            "K-START-1",
        );
        assert_eq!(receipt.disposition, ReceiptDisposition::Accepted);
        runtime.shutdown().unwrap();
        session_id
    };

    // Restart (fresh process-level runtime) against the same storage root.
    let runtime = harness.open();
    let view = runtime.sessions.show(&session_id).unwrap();
    assert_eq!(view.state.as_str(), "ACTIVE");
    assert_eq!(view.revision, 1);

    let history = runtime.sessions.history(&session_id, 0, 100).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].kind.as_str(), "session.created");
    assert_eq!(history[0].sequence, Some(1));
    assert_eq!(history[1].kind.as_str(), "session.started");
    assert_eq!(history[1].sequence, Some(2));

    let duplicates = read_pool(harness.workspace.path())
        .with_connection(|conn| EventRepository.count_duplicate_sequences(conn))
        .unwrap();
    assert_eq!(duplicates, 0);
}

#[test]
fn g02_vertical_slice_rejects_unknown_workspace() {
    let harness = Harness::new();
    let runtime = harness.open();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!("wsp_does_not_exist"),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = runtime
        .build_command(CommandKind::SessionCreate, payload, Some("K-BAD-WS"))
        .unwrap();
    let error = runtime.execute(&envelope).unwrap_err();
    match error {
        AppError::Rejected(runtime_error) => {
            assert_eq!(
                runtime_error.code,
                ErrorCode::NotFound,
                "invalid workspace must be rejected"
            );
        }
        other => panic!("expected NotFound rejection, got {other:?}"),
    }
    assert_eq!(session_count(harness.workspace.path()), 0);
}

#[test]
fn g02_session_lifecycle_matrix_and_invalid_transitions() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-2");

    // create -> start
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionStart, &session_id, "K-S2")
            .disposition,
        ReceiptDisposition::Accepted
    );
    // start from ACTIVE is invalid
    let invalid = harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S3");
    assert_eq!(invalid.disposition, ReceiptDisposition::Conflict);
    assert_eq!(invalid.error.unwrap().code, ErrorCode::InvalidTransition);

    // start -> pause -> resume
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionPause, &session_id, "K-P1")
            .disposition,
        ReceiptDisposition::Accepted
    );
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionResume, &session_id, "K-R1")
            .disposition,
        ReceiptDisposition::Accepted
    );
    runtime.shutdown().unwrap();

    // Restart while paused must keep PAUSED.
    let runtime = harness.open();
    harness.apply(&runtime, CommandKind::SessionPause, &session_id, "K-P2");
    runtime.shutdown().unwrap();
    let runtime = harness.open();
    assert_eq!(
        runtime.sessions.show(&session_id).unwrap().state.as_str(),
        "PAUSED"
    );
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionResume, &session_id, "K-R2")
            .disposition,
        ReceiptDisposition::Accepted
    );

    // running -> cancel
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionCancel, &session_id, "K-C1")
            .disposition,
        ReceiptDisposition::Accepted
    );
    // terminal cannot start again
    let terminal = harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S4");
    assert_eq!(terminal.disposition, ReceiptDisposition::Conflict);
    assert_eq!(terminal.error.unwrap().code, ErrorCode::InvalidTransition);
    // terminal cannot complete
    let complete = harness.apply(&runtime, CommandKind::SessionComplete, &session_id, "K-CP1");
    assert_eq!(complete.disposition, ReceiptDisposition::Conflict);

    // archive terminal session, then archive again is a conflict
    assert_eq!(
        harness
            .apply(&runtime, CommandKind::SessionArchive, &session_id, "K-A1")
            .disposition,
        ReceiptDisposition::Accepted
    );
    let archived_again = harness.apply(&runtime, CommandKind::SessionArchive, &session_id, "K-A2");
    assert_eq!(archived_again.disposition, ReceiptDisposition::Conflict);
    // history survives archive
    let history = runtime.sessions.history(&session_id, 0, 100).unwrap();
    assert!(history
        .iter()
        .any(|event| event.kind.as_str() == "session.archived"));
}

#[test]
fn g02_fork_creates_new_id_and_leaves_source_unchanged() {
    let harness = Harness::new();
    let runtime = harness.open();
    let source = harness.create_session(&runtime, "K-CREATE-3");
    harness.apply(&runtime, CommandKind::SessionStart, &source, "K-S5");
    harness.apply(&runtime, CommandKind::SessionPause, &source, "K-P3");

    let source_before = runtime.sessions.show(&source).unwrap();
    let source_events_before = event_count(harness.workspace.path(), &source);

    let receipt = harness.apply(&runtime, CommandKind::SessionFork, &source, "K-F1");
    assert_eq!(receipt.disposition, ReceiptDisposition::Accepted);
    let fork_id = SessionId::new(
        receipt.result.unwrap()["session_id"]
            .as_str()
            .unwrap()
            .to_string(),
    )
    .unwrap();
    assert_ne!(fork_id, source);

    let fork_view = runtime.sessions.show(&fork_id).unwrap();
    assert_eq!(fork_view.forked_from_session_id, Some(source.clone()));
    assert_eq!(fork_view.state.as_str(), "CREATED");

    let source_after = runtime.sessions.show(&source).unwrap();
    assert_eq!(source_before.revision, source_after.revision);
    assert_eq!(source_before.state, source_after.state);
    assert_eq!(
        event_count(harness.workspace.path(), &source),
        source_events_before
    );

    let fork_history = runtime.sessions.history(&fork_id, 0, 10).unwrap();
    assert_eq!(fork_history.len(), 1);
    assert_eq!(fork_history[0].kind.as_str(), "session.forked");
}

#[test]
fn g02_complete_requires_no_nonterminal_turn() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-4");
    harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S6");
    runtime.sessions.seed_turn_fixture(&session_id).unwrap();

    let complete = harness.apply(&runtime, CommandKind::SessionComplete, &session_id, "K-CP2");
    assert_eq!(complete.disposition, ReceiptDisposition::Conflict);
    assert_eq!(complete.error.unwrap().code, ErrorCode::InvalidTransition);
}

#[test]
fn g02_command_idempotency_same_key_same_payload() {
    let harness = Harness::new();
    let runtime = harness.open();
    let workspace = runtime
        .sessions
        .ensure_workspace(harness.workspace.path())
        .unwrap();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(workspace.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = runtime
        .build_command(CommandKind::SessionCreate, payload, Some("K-IDEM-1"))
        .unwrap();

    let first = runtime.execute(&envelope).unwrap();
    let second = runtime.execute(&envelope).unwrap();
    assert_eq!(first.disposition, ReceiptDisposition::Accepted);
    assert_eq!(second.disposition, ReceiptDisposition::Duplicate);
    assert_eq!(first.result, second.result);
    assert_eq!(
        session_count(harness.workspace.path()),
        1,
        "retry must not create a session"
    );
    let created = SessionId::new(
        first.result.as_ref().unwrap()["session_id"]
            .as_str()
            .unwrap()
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        event_count(harness.workspace.path(), &created),
        1,
        "retry must not create events"
    );
    runtime.shutdown().unwrap();

    // Retry after restart still returns the stored receipt.
    let runtime = harness.open();
    let third = runtime.execute(&envelope).unwrap();
    assert_eq!(third.disposition, ReceiptDisposition::Duplicate);
    assert_eq!(session_count(harness.workspace.path()), 1);
}

#[test]
fn g02_command_idempotency_same_key_different_payload_conflicts() {
    let harness = Harness::new();
    let runtime = harness.open();
    let workspace = runtime
        .sessions
        .ensure_workspace(harness.workspace.path())
        .unwrap();
    let payload_a = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(workspace.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let mut payload_b = payload_a.clone();
    payload_b.insert("mode".to_string(), serde_json::json!("existing"));

    let envelope_a = runtime
        .build_command(CommandKind::SessionCreate, payload_a, Some("K-IDEM-2"))
        .unwrap();
    let mut envelope_b = runtime
        .build_command(CommandKind::SessionCreate, payload_b, Some("K-IDEM-2"))
        .unwrap();
    // Same scope + key regardless of the generated command id.
    envelope_b.command_id = envelope_a.command_id.clone();

    assert_eq!(
        runtime.execute(&envelope_a).unwrap().disposition,
        ReceiptDisposition::Accepted
    );
    let conflict = runtime.execute(&envelope_b).unwrap();
    assert_eq!(conflict.disposition, ReceiptDisposition::Conflict);
    assert_eq!(
        conflict.error.unwrap().code,
        ErrorCode::IdempotencyPayloadMismatch
    );
    assert_eq!(
        session_count(harness.workspace.path()),
        1,
        "conflict must not mutate"
    );
}

#[test]
fn g02_concurrent_duplicate_commands_create_one_mutation() {
    let harness = Harness::new();
    let runtime = Arc::new(harness.open());
    let workspace = runtime
        .sessions
        .ensure_workspace(harness.workspace.path())
        .unwrap();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(workspace.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = Arc::new(
        runtime
            .build_command(CommandKind::SessionCreate, payload, Some("K-IDEM-3"))
            .unwrap(),
    );

    let mut handles = Vec::new();
    for _ in 0..4 {
        let runtime = Arc::clone(&runtime);
        let envelope = Arc::clone(&envelope);
        handles.push(std::thread::spawn(move || {
            runtime.execute(&envelope).unwrap().disposition
        }));
    }
    let dispositions: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let accepted = dispositions
        .iter()
        .filter(|d| **d == ReceiptDisposition::Accepted)
        .count();
    assert_eq!(accepted, 1, "exactly one mutation under concurrency");
    assert_eq!(session_count(harness.workspace.path()), 1);
}

#[test]
fn g02_event_cursor_replay_and_dedup() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-5");
    harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S7");
    harness.apply(&runtime, CommandKind::SessionPause, &session_id, "K-P4");

    let all = runtime.sessions.history(&session_id, 0, 100).unwrap();
    assert_eq!(all.len(), 3);
    let replayed = runtime.sessions.history(&session_id, 1, 100).unwrap();
    assert_eq!(replayed.len(), 2);
    assert_eq!(replayed[0].sequence, Some(2));

    // Consumer dedup: applying the same event twice must be a no-op.
    let mut projection =
        SessionProjection::new(session_id.clone(), wind_session::SessionState::Created, 0);
    assert!(projection.apply(&all[1]));
    assert!(!projection.apply(&all[1]), "duplicate delivery is a no-op");
    assert_eq!(projection.events_applied, 1);
    assert_eq!(projection.last_sequence, 2);
}

#[test]
fn g02_snapshot_accelerates_and_survives_corruption() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-6");
    harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S8");
    harness.apply(&runtime, CommandKind::SessionPause, &session_id, "K-P5");

    let report = runtime.sessions.snapshot_create(&session_id).unwrap();
    let projection = runtime.sessions.projection(&session_id).unwrap();
    assert!(projection.snapshot_used.is_some());
    assert_eq!(projection.events_replayed, 0);
    assert_eq!(projection.projection.state.as_str(), "PAUSED");

    // Corrupt the snapshot file; authority state must remain untouched.
    let snapshot_path = runtime_paths(harness.workspace.path())
        .runtime_root()
        .join(&report.rel_path);
    std::fs::write(&snapshot_path, b"{ corrupted").unwrap();
    runtime.shutdown().unwrap();

    let runtime = harness.open();
    assert!(
        runtime.recovery().snapshots_rejected >= 1,
        "recovery must reject the corrupted snapshot"
    );
    let projection = runtime.sessions.projection(&session_id).unwrap();
    assert!(projection.snapshot_used.is_none());
    assert!(projection.rebuilt_from_authority);
    assert_eq!(projection.projection.state.as_str(), "PAUSED");
    let history = runtime.sessions.history(&session_id, 0, 100).unwrap();
    assert_eq!(history.len(), 3, "history remains available");
}

#[test]
fn g02_artifact_integrity_and_orphan_reconciliation() {
    let harness = Harness::new();
    let runtime = harness.open_with_grace(std::time::Duration::ZERO);
    let session_id = harness.create_session(&runtime, "K-CREATE-7");
    let view = runtime
        .artifacts
        .put(
            &session_id,
            None,
            "test",
            Some("text/plain"),
            None,
            b"artifact bytes".to_vec(),
        )
        .unwrap();
    assert!(runtime
        .artifacts
        .inspect(&view.artifact_id)
        .unwrap()
        .is_healthy());

    // Missing file for existing metadata is an integrity error.
    let full = runtime_paths(harness.workspace.path())
        .runtime_root()
        .join(&view.storage_key);
    std::fs::remove_file(&full).unwrap();
    assert!(!runtime
        .artifacts
        .inspect(&view.artifact_id)
        .unwrap()
        .is_healthy());
    let scan = runtime.artifacts.scan_orphans().unwrap();
    assert!(scan.metadata_unresolved.contains(&view.storage_key));

    // Temp orphan from a dead owner is removed.
    let tmp = runtime_paths(harness.workspace.path())
        .tmp_dir()
        .join("evt_dead.tmp");
    std::fs::write(&tmp, b"partial").unwrap();
    std::fs::write(
        runtime_paths(harness.workspace.path())
            .tmp_dir()
            .join("evt_dead.tmp.inflight"),
        b"pid=999999 started=1",
    )
    .unwrap();
    let scan = runtime.artifacts.scan_orphans().unwrap();
    assert!(scan
        .temp_removed
        .iter()
        .any(|path| path.ends_with("evt_dead.tmp")));
    assert!(!tmp.exists());

    // Finalized file without metadata is quarantined, never silently lost.
    let orphan_key = "artifacts/zz/art_quarantine/artifact.bin";
    let orphan_path = runtime_paths(harness.workspace.path())
        .runtime_root()
        .join(orphan_key);
    std::fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
    std::fs::write(&orphan_path, b"orphan").unwrap();
    let scan = runtime.artifacts.scan_orphans().unwrap();
    assert!(
        scan.final_quarantined
            .iter()
            .any(|path| path.ends_with(orphan_key)),
        "orphan final file must be quarantined: {scan:?}"
    );
    assert!(!orphan_path.exists());
}

#[test]
fn g02_backup_restore_roundtrip() {
    let harness = Harness::new();
    let backup_dir;
    let session_id;
    {
        let runtime = harness.open();
        session_id = harness.create_session(&runtime, "K-CREATE-8");
        harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S9");
        let artifact = runtime
            .artifacts
            .put(&session_id, None, "test", None, None, b"backup me".to_vec())
            .unwrap();
        let backup = runtime.artifacts.backup_create().unwrap();
        backup_dir = backup.path.clone();
        assert_eq!(backup.artifact_count, 1);
        let inspection = runtime.artifacts.backup_inspect(&backup_dir).unwrap();
        assert!(inspection.is_intact());
        assert_eq!(artifact.size, 9);
        runtime.shutdown().unwrap();
    }

    // Restore into a separate storage root and reopen it.
    let restored = tempfile::tempdir().unwrap();
    let target = restored.path().join(".wind");
    let report = wind_runtime::restore_backup(&backup_dir, &target, false).unwrap();
    assert_eq!(report.sessions, 1);
    // session.created, session.started, artifact.created
    assert_eq!(report.events, 3);

    let mut options = RuntimeOptions::new(restored.path());
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(harness.principal.clone());
    options.id_source = Some(Arc::clone(&harness.ids) as Arc<dyn IdSource>);
    options.clock = Some(Arc::clone(&harness.clock) as Arc<dyn Clock>);
    options.logging_mode = LoggingMode::External;
    let runtime = WindRuntime::open(options).unwrap();
    assert_eq!(
        runtime.sessions.show(&session_id).unwrap().state.as_str(),
        "ACTIVE"
    );
    assert_eq!(
        runtime.sessions.history(&session_id, 0, 100).unwrap().len(),
        3
    );
}

#[test]
fn g02_recovery_marks_nonterminal_work_and_preserves_state() {
    let harness = Harness::new();
    let session_id = {
        let runtime = harness.open();
        let session_id = harness.create_session(&runtime, "K-CREATE-9");
        harness.apply(&runtime, CommandKind::SessionStart, &session_id, "K-S10");
        harness.apply(&runtime, CommandKind::SessionPause, &session_id, "K-P6");
        runtime.shutdown().unwrap();
        session_id
    };
    // Pause is durable across restart.
    let runtime = harness.open();
    assert_eq!(
        runtime.sessions.show(&session_id).unwrap().state.as_str(),
        "PAUSED"
    );
    assert_eq!(runtime.recovery().sessions_with_hold, 0);

    // Insert a non-terminal turn via the fixture, then restart.
    harness.apply(&runtime, CommandKind::SessionResume, &session_id, "K-R3");
    runtime.sessions.seed_turn_fixture(&session_id).unwrap();
    runtime.shutdown().unwrap();

    let runtime = harness.open();
    assert_eq!(runtime.recovery().sessions_with_hold, 1);
    assert_eq!(runtime.recovery().recovery_events, 1);
    let history = runtime.sessions.history(&session_id, 0, 100).unwrap();
    assert!(
        history
            .iter()
            .any(|event| event.kind.as_str() == "recovery.started"),
        "recovery event must be durable"
    );
    assert_eq!(
        runtime.sessions.show(&session_id).unwrap().state.as_str(),
        "ACTIVE",
        "recovery must not invent terminal state"
    );
    // created, started, paused, resumed, turn.created, task.created,
    // agent.created, recovery.started
    assert_eq!(event_count(harness.workspace.path(), &session_id), 8);
}

#[test]
fn g02_expected_version_conflict_is_reported() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-10");
    let mut envelope = runtime
        .build_command(
            CommandKind::SessionStart,
            harness.payload(&session_id),
            Some("K-VER"),
        )
        .unwrap();
    envelope.expected_version = Some(wind_protocol::ResourceVersion::new(99));
    let receipt = runtime.execute(&envelope).unwrap();
    assert_eq!(receipt.disposition, ReceiptDisposition::Conflict);
    assert_eq!(receipt.error.unwrap().code, ErrorCode::VersionConflict);
}

#[test]
fn g02_shutdown_releases_ownership_for_next_runtime() {
    let harness = Harness::new();
    let runtime = harness.open();
    let _ = harness.create_session(&runtime, "K-CREATE-11");
    runtime.shutdown().unwrap();
    let runtime = harness.open();
    assert_eq!(runtime.sessions.list(false).unwrap().len(), 1);
}

#[test]
fn g02_rejected_commands_do_not_persist_idempotency_records() {
    let harness = Harness::new();
    let runtime = harness.open();
    let session_id = harness.create_session(&runtime, "K-CREATE-12");
    // Invalid transition (pause from CREATED) must not persist a receipt.
    let receipt = harness.apply(&runtime, CommandKind::SessionPause, &session_id, "K-FAIL");
    assert_eq!(receipt.disposition, ReceiptDisposition::Conflict);
    let count = read_pool(harness.workspace.path())
        .with_connection(|conn| CommandIdempotencyRepository.count(conn))
        .unwrap();
    assert_eq!(count, 1, "only the successful create is persisted");
}

#[test]
fn g02_second_runtime_for_same_root_is_busy() {
    let harness = Harness::new();
    let first = harness.open();

    let mut options = RuntimeOptions::new(harness.workspace.path());
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(harness.principal.clone());
    options.logging_mode = LoggingMode::External;
    let error = WindRuntime::open(options).unwrap_err();
    assert!(
        matches!(error, AppError::Storage(StorageError::Busy(_))),
        "second writer must be rejected: {error:?}"
    );
    runtime_is_alive(&first);
    first.shutdown().unwrap();
}

fn runtime_is_alive(runtime: &WindRuntime) {
    let _ = runtime.recovery().sessions_scanned;
}

/// WA01 B05: provider health has one authority and one writer. In-process the
/// runtime opens the shared SQLite store; router-backed it must not, because
/// the router service owns provider health.
#[test]
fn provider_health_store_follows_the_active_route() {
    let harness = Harness::new();
    let in_process = harness.open();
    let shared = harness
        .workspace
        .path()
        .join(".wind/state/provider_health.db");
    assert!(
        shared.exists(),
        "the in-process gateway keeps the shared runtime health store"
    );
    in_process.shutdown().unwrap();

    // A fresh workspace with a router configured: the runtime builds only a
    // diagnostics gateway and must leave provider health to the service.
    let routed_workspace = tempfile::tempdir().unwrap();
    let mut options = RuntimeOptions::new(routed_workspace.path());
    options.env = Some(BTreeMap::new());
    options.logging_mode = LoggingMode::External;
    options.router_url = Some("http://127.0.0.1:9".to_string());
    let routed = WindRuntime::open(options).expect("router-backed runtime opens");
    assert!(
        !routed_workspace
            .path()
            .join(".wind/state/provider_health.db")
            .exists(),
        "a router-backed runtime must not open a competing health store"
    );
    routed.shutdown().unwrap();
}
