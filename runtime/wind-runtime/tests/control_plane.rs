//! WA03 control-plane integration evidence (T01/T02/T03/T04/T05 semantics).
//!
//! Everything runs over the real wire path (request encode → server decode →
//! `RuntimeControl` → facades → response encode → client decode) with a
//! loopback transport, real SQLite storage and no provider credentials.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{ErrorCode, PrincipalId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlProjection, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{Clock, IdSource, LoggingMode, RuntimeOptions, SessionId, WindRuntime};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

struct Harness {
    workspace: TempDir,
    principal: PrincipalId,
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
            principal: PrincipalId::new("prn_wa03").unwrap(),
        }
    }

    fn runtime(&self) -> Arc<WindRuntime> {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(self.principal.clone());
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::at_epoch());
        options.clock = Some(clock);
        let ids: Arc<dyn IdSource> = Arc::new(DeterministicIds::new());
        options.id_source = Some(ids);
        options.logging_mode = LoggingMode::External;
        Arc::new(WindRuntime::open(options).expect("runtime opens"))
    }

    fn server(&self, runtime: Arc<WindRuntime>) -> Arc<ControlServer<RuntimeControl>> {
        let control = RuntimeControl::new(runtime, self.workspace.path().to_path_buf(), 7);
        Arc::new(ControlServer::new(control))
    }

    fn client(server: Arc<ControlServer<RuntimeControl>>) -> TestClient {
        ControlClient::new(LoopbackTransport::new(server)).with_backoff(Backoff {
            base: Duration::ZERO,
            max: Duration::ZERO,
            max_attempts: 3,
        })
    }
}

fn pipeline(h: &Harness) -> TestClient {
    let server = h.server(h.runtime());
    Harness::client(server)
}

#[test]
fn create_start_pause_resume_cancel_semantics() {
    // WA03-T05: lifecycle state is correct and cancel is not an undo.
    let harness = Harness::new();
    let mut client = pipeline(&harness);

    let created = client
        .create_task("new", None, Some("fix bug"), "C1")
        .unwrap();
    assert_eq!(created.state, "CREATED");

    let started = client.start_task(&created.task_id, "C2").unwrap();
    assert_eq!(started.state, "ACTIVE");

    let paused = client.pause_task(&created.task_id, "C3").unwrap();
    assert_eq!(paused.state, "PAUSED");

    let resumed = client.resume_task(&created.task_id, "C4").unwrap();
    assert_eq!(resumed.state, "ACTIVE");

    let cancelled = client.cancel_task(&created.task_id, "C5").unwrap();
    assert_eq!(cancelled.state, "CANCELLED");

    // Cancel is terminal: resume must be rejected, never treated as undo.
    let error = client.resume_task(&created.task_id, "C6").unwrap_err();
    let message = format!("{error}");
    assert!(
        message.contains("CANCELLED") || message.contains("terminal"),
        "unexpected resume error: {message}"
    );
}

#[test]
fn repeated_create_with_same_key_does_not_create_a_second_task() {
    // WA03.P1.T2: idempotent start.
    let harness = Harness::new();
    let mut client = pipeline(&harness);

    let first = client.create_task("new", None, None, "IDEM-1").unwrap();
    let second = client.create_task("new", None, None, "IDEM-1").unwrap();
    assert_eq!(first.task_id, second.task_id);

    let tasks = client.list_tasks(true).unwrap();
    assert_eq!(tasks.len(), 1, "idempotent replay must not create a task");
}

#[test]
fn snapshot_then_tail_loses_nothing_and_duplicates_nothing() {
    // WA03-T02: an event between snapshot and tail is neither lost nor
    // double-applied.
    let harness = Harness::new();
    let mut client = pipeline(&harness);
    let task = client.create_task("new", None, None, "T1").unwrap();
    let started = client.start_task(&task.task_id, "T2").unwrap();

    let snapshot = client.snapshot(&task.task_id).unwrap();
    assert_eq!(snapshot.watermark.sequence, started.last_sequence);
    let mut projection =
        ControlProjection::from_snapshot(&snapshot.watermark, Some(snapshot.task.clone()));

    // With no new event the tail is empty and the projection is unchanged.
    let empty = client
        .subscribe(&task.task_id, projection.watermark(), Some(50), None)
        .unwrap();
    let applied = projection.apply(&empty).unwrap();
    assert_eq!(applied.accepted, 0);

    // An event is produced *after* the snapshot; the tail must deliver it.
    let paused = client.pause_task(&task.task_id, "T3").unwrap();
    let tail = client
        .subscribe(&task.task_id, projection.watermark(), Some(50), None)
        .unwrap();
    let applied = projection.apply(&tail).unwrap();
    assert!(applied.accepted >= 1, "the pause event must be delivered");
    assert_eq!(projection.watermark(), paused.last_sequence);

    // At-least-once replay of the same batch must not double-apply.
    let replay = projection.apply(&tail).unwrap();
    assert_eq!(replay.accepted, 0);
    assert!(replay.duplicates >= 1);
    assert_eq!(projection.watermark(), paused.last_sequence);
}

#[test]
fn expired_cursor_requires_resnapshot_instead_of_pretending_to_replay() {
    let harness = Harness::new();
    let mut client = pipeline(&harness);
    let task = client.create_task("new", None, None, "R1").unwrap();
    client.start_task(&task.task_id, "R2").unwrap();
    client.pause_task(&task.task_id, "R3").unwrap();
    client.resume_task(&task.task_id, "R4").unwrap();

    // Retention of 1 keeps only the newest event; a cursor at 0 is expired.
    let tail = client
        .subscribe(&task.task_id, 0, Some(50), Some(1))
        .unwrap();
    assert!(tail.cursor_expired, "an old cursor must expire");

    let snapshot = client.snapshot(&task.task_id).unwrap();
    let mut projection =
        ControlProjection::from_snapshot(&snapshot.watermark, Some(snapshot.task.clone()));
    assert!(
        projection.apply(&tail).is_err(),
        "expired cursor must fail closed"
    );
}

#[test]
fn reconnect_backoff_recovers_and_distinguishes_host_down_from_task_failure() {
    let harness = Harness::new();
    let runtime = harness.runtime();
    let server = harness.server(runtime);

    // Two simulated outages, then recovery: the read succeeds after retries.
    let transport = LoopbackTransport::new(Arc::clone(&server)).with_outages(2);
    let mut client = ControlClient::new(transport).with_backoff(Backoff {
        base: Duration::ZERO,
        max: Duration::ZERO,
        max_attempts: 3,
    });
    assert!(client.health().is_ok(), "client must reconnect and recover");

    // A host that never answers is reported as host-unavailable, not as a task
    // failure.
    let down = LoopbackTransport::new(Arc::clone(&server)).with_outages(100);
    let mut offline = ControlClient::new(down).with_backoff(Backoff {
        base: Duration::ZERO,
        max: Duration::ZERO,
        max_attempts: 1,
    });
    let error = offline.health().unwrap_err();
    assert!(
        matches!(
            error,
            wind_runtime::control::ControlClientError::HostUnavailable(_)
        ),
        "expected host-unavailable, got {error}"
    );

    // A task-level failure is a typed rejection, not a transport outage.
    let mut client = Harness::client(server);
    let error = client.get_task("ses_missing_task").unwrap_err();
    match error {
        wind_runtime::control::ControlClientError::Rejected(runtime_error) => {
            assert_eq!(runtime_error.code, ErrorCode::NotFound);
        }
        other => panic!("expected a typed rejection, got {other}"),
    }
}

#[test]
fn malformed_protocol_fails_closed_and_host_keeps_serving() {
    // WA03-T04: invalid protocol fails before dispatch; the host survives.
    let harness = Harness::new();
    let server = harness.server(harness.runtime());

    let malformed = server.respond(b"not json at all");
    let response = wind_protocol::control::ControlResponse::from_json_str(
        std::str::from_utf8(&malformed).unwrap(),
    )
    .expect("malformed request still gets a well-formed error response");
    assert!(!response.ok);
    assert_eq!(
        response.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ProtocolError)
    );

    // The very next valid request still works.
    let mut client = Harness::client(Arc::clone(&server));
    assert!(client.health().is_ok(), "host must survive a bad frame");
}

#[test]
fn emergency_stop_halts_mutating_dispatch_and_keeps_reads_available() {
    let harness = Harness::new();
    let mut client = pipeline(&harness);
    let task = client.create_task("new", None, None, "E1").unwrap();
    client.start_task(&task.task_id, "E2").unwrap();

    let stopped = client.emergency_stop(Some("drill"), "E3").unwrap();
    assert_eq!(stopped["emergency_stopped"], serde_json::json!(true));

    let error = client
        .create_task("new", None, None, "E4")
        .expect_err("mutating dispatch must stop");
    match error {
        wind_runtime::control::ControlClientError::Rejected(runtime_error) => {
            assert_eq!(runtime_error.code, ErrorCode::Cancelled);
        }
        other => panic!("expected CANCELLED, got {other}"),
    }

    // Reads still work and the health view reports the stopped state.
    let health = client.health().unwrap();
    assert!(health.emergency_stopped);
    assert_eq!(health.task_count, 1);
}

#[test]
fn host_restart_changes_generation_and_forces_resnapshot() {
    // WA03-T03: restart detection via the snapshot generation.
    let harness = Harness::new();
    let (task_id, snapshot) = {
        let runtime = harness.runtime();
        let server = harness.server(Arc::clone(&runtime));
        let mut first = Harness::client(server);
        let task = first.create_task("new", None, None, "G1").unwrap();
        let snapshot = first.snapshot(&task.task_id).unwrap();
        drop(first);
        let runtime =
            Arc::try_unwrap(runtime).expect("the first host runtime must be uniquely owned");
        runtime
            .shutdown()
            .expect("clean shutdown releases ownership");
        (task.task_id, snapshot)
    };

    // Re-open the same storage root with a new host generation.
    let second_control =
        RuntimeControl::new(harness.runtime(), harness.workspace.path().to_path_buf(), 8);
    let second_server = Arc::new(ControlServer::new(second_control));
    let mut second = Harness::client(second_server);
    let restarted = second.snapshot(&task_id).unwrap();
    assert_eq!(restarted.task.task_id, task_id);
    assert_ne!(
        snapshot.watermark.generation,
        restarted.watermark.generation
    );

    let tail = second
        .subscribe(&task_id, snapshot.watermark.sequence, Some(10), None)
        .unwrap();
    let mut projection =
        ControlProjection::from_snapshot(&snapshot.watermark, Some(snapshot.task.clone()));
    assert!(
        projection.apply(&tail).is_err(),
        "a generation change must force a resnapshot"
    );
}

#[test]
fn settings_and_grants_are_redacted_owner_views() {
    let harness = Harness::new();
    let mut client = pipeline(&harness);
    let settings = client.settings().unwrap();
    assert!(settings.get("effective").is_some());
    assert!(settings.get("tool_policy").is_some());

    let grants = client.grants().unwrap();
    assert!(grants.get("pending_approvals").is_some());

    // A non-existent task is a typed NOT_FOUND, never an internal error.
    let error = client.get_task("ses_does_not_exist").unwrap_err();
    assert!(matches!(
        error,
        wind_runtime::control::ControlClientError::Rejected(_)
    ));
    let _: SessionId = client
        .create_task("new", None, None, "S1")
        .map(|task| SessionId::new(task.task_id).unwrap())
        .unwrap();
}

#[test]
fn cancel_vs_complete_terminal_invariants() {
    // FX01: a terminal task is immutable — neither undoing a completion by
    // cancelling nor undoing a cancellation by completing is allowed.
    let harness = Harness::new();
    let mut client = pipeline(&harness);

    // Path 1: COMPLETED is terminal.
    let task = client
        .create_task("new", None, Some("finish the task"), "TC-1")
        .unwrap();
    let started = client.start_task(&task.task_id, "TC-2").unwrap();
    assert_eq!(started.state, "ACTIVE");

    let completed = client.complete_task(&task.task_id, "CMP-1").unwrap();
    assert_eq!(completed.state, "COMPLETED");

    assert!(
        client.cancel_task(&task.task_id, "CNC-1").is_err(),
        "a COMPLETED task must never be cancellable"
    );
    assert!(
        client.resume_task(&task.task_id, "RSM-1").is_err(),
        "a COMPLETED task must never be resumable"
    );
    assert_eq!(
        client.get_task(&task.task_id).unwrap().state,
        "COMPLETED",
        "failed cancel/resume attempts must not mutate the task"
    );

    // Path 2: CANCELLED is terminal.
    let task2 = client
        .create_task("new", None, Some("abandon the task"), "TC-3")
        .unwrap();
    let started2 = client.start_task(&task2.task_id, "TC-4").unwrap();
    assert_eq!(started2.state, "ACTIVE");

    let cancelled = client.cancel_task(&task2.task_id, "CNC-2").unwrap();
    assert_eq!(cancelled.state, "CANCELLED");

    assert!(
        client.complete_task(&task2.task_id, "CMP-2").is_err(),
        "a CANCELLED task must never be completable"
    );
    assert!(
        client.resume_task(&task2.task_id, "RSM-2").is_err(),
        "a CANCELLED task must never be resumable"
    );
    assert_eq!(
        client.get_task(&task2.task_id).unwrap().state,
        "CANCELLED",
        "failed complete/resume attempts must not mutate the task"
    );
}

#[test]
fn close_vs_submit_rejects_subsequent_executions() {
    // FX01: once a task is closed via complete_task, no later mutation may
    // reopen it or drive new executions against it.
    let harness = Harness::new();
    let mut client = pipeline(&harness);

    let task = client
        .create_task("new", None, Some("close the task"), "CV-1")
        .unwrap();
    client.start_task(&task.task_id, "CV-2").unwrap();
    let closed = client.complete_task(&task.task_id, "C-CLOSE-1").unwrap();
    assert_eq!(closed.state, "COMPLETED");

    let execute_error = client
        .execute_task(&task.task_id, "new goal", None, "EXEC-1")
        .expect_err("execute on a closed task must be rejected");
    assert!(
        matches!(
            execute_error,
            wind_runtime::control::ControlClientError::Rejected(_)
        ),
        "expected a typed rejection, got {execute_error}"
    );

    let start_error = client
        .start_task(&task.task_id, "START-1")
        .expect_err("start on a closed task must be rejected");
    assert!(
        matches!(
            start_error,
            wind_runtime::control::ControlClientError::Rejected(_)
        ),
        "expected a typed rejection, got {start_error}"
    );

    assert_eq!(
        client.get_task(&task.task_id).unwrap().state,
        "COMPLETED",
        "rejected submissions must not reopen or mutate the closed task"
    );
}
