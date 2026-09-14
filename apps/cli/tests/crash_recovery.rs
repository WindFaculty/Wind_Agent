//! G02-13 crash injection suite: transaction groups A1–A4, artifact groups
//! B1–B3 and single-writer contention, executed with real processes.
//!
//! Each crash spawns `wind-crash-helper`, which aborts at a named boundary.
//! The test then reopens the same storage root and asserts the all-or-nothing
//! outcome.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use wind_runtime::{
    AppError, ArtifactOrphanRepository, CommandKind, ConnectionSettings, LoggingMode, ReadPool,
    RuntimeOptions, SessionId, StorageError, StoragePaths, WindRuntime,
};

fn helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind-crash-helper"))
}

fn open_runtime(workspace: &Path, grace_ms: u64) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.env = Some(BTreeMap::new());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(grace_ms));
    WindRuntime::open(options).expect("runtime opens")
}

fn helper_create(workspace: &Path, key: &str, fault: Option<&str>) -> Output {
    let mut command = Command::new(helper());
    command
        .arg("--workspace")
        .arg(workspace)
        .arg("create-session")
        .arg("--idempotency-key")
        .arg(key);
    if let Some(fault) = fault {
        command.arg("--fault").arg(fault);
    }
    command.output().expect("helper runs")
}

fn helper_lifecycle(
    workspace: &Path,
    session: &str,
    verb: &str,
    key: &str,
    fault: Option<&str>,
) -> Output {
    let mut command = Command::new(helper());
    command
        .arg("--workspace")
        .arg(workspace)
        .arg("lifecycle")
        .arg(session)
        .arg(verb)
        .arg("--idempotency-key")
        .arg(key);
    if let Some(fault) = fault {
        command.arg("--fault").arg(fault);
    }
    command.output().expect("helper runs")
}

fn helper_artifact(workspace: &Path, session: &str, fault: &str) -> Output {
    Command::new(helper())
        .arg("--workspace")
        .arg(workspace)
        .arg("artifact")
        .arg(session)
        .arg("--fault")
        .arg(fault)
        .output()
        .expect("helper runs")
}

fn count(workspace: &Path, sql: &str) -> i64 {
    let sql = sql.to_string();
    read_pool(workspace)
        .with_connection(move |conn| {
            conn.raw()
                .query_row(&sql, [], |row| row.get::<_, i64>(0))
                .map_err(StorageError::from)
        })
        .unwrap()
}

fn runtime_paths(root: &Path) -> StoragePaths {
    StoragePaths::from_workspace(root, ".wind").unwrap()
}

fn read_pool(root: &Path) -> ReadPool {
    ReadPool::new(
        runtime_paths(root).database_path(),
        ConnectionSettings {
            durability: wind_runtime::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

fn session_count(runtime: &WindRuntime) -> usize {
    runtime.sessions.list(true).unwrap().len()
}

fn first_session_id(runtime: &WindRuntime) -> SessionId {
    runtime.sessions.list(false).unwrap()[0].session_id.clone()
}

#[test]
fn a1_crash_before_begin_leaves_no_mutation() {
    let workspace = tempfile::tempdir().unwrap();
    let output = helper_create(workspace.path(), "K-A1", Some("before_begin"));
    assert!(!output.status.success(), "helper must abort");

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(session_count(&runtime), 0, "no session may exist");
    assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM events"), 0);
}

#[test]
fn a2_crash_after_mutation_rolls_back_state_and_event() {
    let workspace = tempfile::tempdir().unwrap();
    let output = helper_create(workspace.path(), "K-A2", Some("after_mutation"));
    assert!(!output.status.success());

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(session_count(&runtime), 0);
    assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM events"), 0);
}

#[test]
fn a3_crash_after_event_rolls_back_both() {
    let workspace = tempfile::tempdir().unwrap();
    let output = helper_create(workspace.path(), "K-A3", Some("after_event"));
    assert!(!output.status.success());

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(session_count(&runtime), 0);
    assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM events"), 0);
}

#[test]
fn a4_crash_after_commit_persists_state_and_retry_is_duplicate() {
    let workspace = tempfile::tempdir().unwrap();
    let output = helper_create(workspace.path(), "K-A4", Some("after_commit"));
    assert!(!output.status.success(), "helper dies before response");

    {
        let runtime = open_runtime(workspace.path(), 0);
        assert_eq!(session_count(&runtime), 1, "committed state must exist");
        assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM events"), 1);
        runtime.shutdown().unwrap();
    }

    // Client retries the same command after the crash: original result,
    // exactly one mutation.
    let retry = helper_create(workspace.path(), "K-A4", None);
    assert!(retry.status.success());
    let receipt: serde_json::Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(receipt["disposition"], "duplicate");
    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(session_count(&runtime), 1);
}

#[test]
fn a4_lifecycle_crash_after_commit_keeps_last_committed_state() {
    let workspace = tempfile::tempdir().unwrap();
    assert!(helper_create(workspace.path(), "K-L1", None)
        .status
        .success());
    let session = {
        let runtime = open_runtime(workspace.path(), 0);
        let session = first_session_id(&runtime);
        runtime.shutdown().unwrap();
        session
    };

    let output = helper_lifecycle(
        workspace.path(),
        session.as_str(),
        "start",
        "K-L2",
        Some("after_commit"),
    );
    assert!(!output.status.success());
    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(
        runtime.sessions.show(&session).unwrap().state.as_str(),
        "ACTIVE"
    );
    assert_eq!(runtime.sessions.history(&session, 0, 10).unwrap().len(), 2);

    let output = helper_lifecycle(
        workspace.path(),
        session.as_str(),
        "pause",
        "K-L3",
        Some("after_mutation"),
    );
    assert!(!output.status.success());
    runtime.shutdown().unwrap();
    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(
        runtime.sessions.show(&session).unwrap().state.as_str(),
        "ACTIVE",
        "uncommitted pause must roll back"
    );
    assert_eq!(runtime.sessions.history(&session, 0, 10).unwrap().len(), 2);
}

#[test]
fn b1_crash_after_temp_create_is_reconciled_safely() {
    let workspace = tempfile::tempdir().unwrap();
    let (session_id, runtime) = create_session_for_artifact_tests(workspace.path());
    drop(runtime);

    let output = helper_artifact(workspace.path(), session_id.as_str(), "after_artifact_temp");
    assert!(!output.status.success());

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(runtime.recovery().temp_removed, 1);
    assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM artifacts"), 0);
    let tmp_files = std::fs::read_dir(runtime_paths(workspace.path()).tmp_dir())
        .unwrap()
        .flatten()
        .count();
    assert_eq!(tmp_files, 0, "temp + inflight marker cleaned");
}

#[test]
fn b2_crash_before_rename_leaves_no_finalized_metadata() {
    let workspace = tempfile::tempdir().unwrap();
    let (session_id, runtime) = create_session_for_artifact_tests(workspace.path());
    drop(runtime);

    let output = helper_artifact(
        workspace.path(),
        session_id.as_str(),
        "after_artifact_write",
    );
    assert!(!output.status.success());

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(runtime.recovery().temp_removed, 1);
    assert_eq!(count(workspace.path(), "SELECT COUNT(*) FROM artifacts"), 0);
}

#[test]
fn b3_crash_after_rename_quarantines_without_losing_bytes() {
    let workspace = tempfile::tempdir().unwrap();
    let (session_id, runtime) = create_session_for_artifact_tests(workspace.path());
    drop(runtime);

    let output = helper_artifact(
        workspace.path(),
        session_id.as_str(),
        "after_artifact_rename",
    );
    assert!(!output.status.success());

    let runtime = open_runtime(workspace.path(), 0);
    assert_eq!(
        count(workspace.path(), "SELECT COUNT(*) FROM artifacts"),
        0,
        "no metadata may claim the file"
    );
    assert_eq!(runtime.recovery().quarantined, 1, "file is quarantined");
    let quarantine_files = walk_files(&runtime_paths(workspace.path()).quarantine_dir()).len();
    assert_eq!(quarantine_files, 1, "bytes are preserved, not deleted");
    let ledger = read_pool(workspace.path())
        .with_connection(|conn| ArtifactOrphanRepository.list(conn))
        .unwrap();
    assert!(ledger.iter().any(|row| row.resolved_at.is_some()));
}

#[test]
fn second_process_is_busy_while_writer_owns_root() {
    let workspace = tempfile::tempdir().unwrap();
    let signal = workspace.path().join("locked.signal");
    let mut child = Command::new(helper())
        .arg("--workspace")
        .arg(workspace.path())
        .arg("hold-lock")
        .arg("--ms")
        .arg("2000")
        .arg("--signal")
        .arg(&signal)
        .spawn()
        .expect("helper spawns");

    // Wait until the helper actually owns the writer before contending.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !signal.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "helper never acquired ownership"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let mut options = RuntimeOptions::new(workspace.path());
    options.env = Some(BTreeMap::new());
    options.logging_mode = LoggingMode::External;
    let error = WindRuntime::open(options).unwrap_err();
    assert!(
        matches!(error, AppError::Storage(StorageError::Busy(_))),
        "second writer must observe Busy, got {error:?}"
    );

    let _ = child.wait();
    let runtime = open_runtime(workspace.path(), 0);
    runtime.shutdown().unwrap();
}

fn create_session_for_artifact_tests(workspace: &Path) -> (SessionId, WindRuntime) {
    let runtime = open_runtime(workspace, 0);
    let resolved = runtime.sessions.ensure_workspace(workspace).unwrap();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(resolved.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = runtime
        .build_command(CommandKind::SessionCreate, payload, Some("K-ARTIFACT"))
        .unwrap();
    let receipt = runtime.execute(&envelope).unwrap();
    let session_id = SessionId::new(
        receipt.result.unwrap()["session_id"]
            .as_str()
            .unwrap()
            .to_string(),
    )
    .unwrap();
    (session_id, runtime)
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walk_files(&path));
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}
