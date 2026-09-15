//! G02-12 CLI evidence: the lifecycle/history/artifact/backup surface runs
//! through the application facade and survives process restarts.

use std::path::{Path, PathBuf};
use std::process::Command;

fn wind() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind"))
}

fn run(workspace: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(wind());
    command.arg("--workspace").arg(workspace);
    command.args(args);
    command.output().expect("wind runs")
}

fn run_json(workspace: &Path, args: &[&str]) -> serde_json::Value {
    let output = run(workspace, args);
    assert!(
        output.status.success(),
        "wind {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("json output")
}

#[test]
fn cli_lifecycle_history_and_restart() {
    let workspace = tempfile::tempdir().unwrap();
    let created = run_json(workspace.path(), &["--json", "session", "create"]);
    assert_eq!(created["disposition"], "accepted");
    let session_id = created["result"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    assert!(run(
        workspace.path(),
        &[
            "session",
            "start",
            &session_id,
            "--idempotency-key",
            "K-CLI-START"
        ]
    )
    .status
    .success());
    // Duplicate retry with the same key is not an error and does not mutate.
    let duplicate = run(
        workspace.path(),
        &[
            "session",
            "start",
            &session_id,
            "--idempotency-key",
            "K-CLI-START",
        ],
    );
    assert!(duplicate.status.success());
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).contains("[dup]"),
        "retry must report the duplicate disposition"
    );

    let paused = run(workspace.path(), &["session", "pause", &session_id]);
    assert!(paused.status.success());

    // New process, same storage: state is durable.
    let shown = run_json(
        workspace.path(),
        &["--json", "session", "show", &session_id],
    );
    assert_eq!(shown["state"], "PAUSED");
    assert_eq!(shown["last_sequence"], 3);

    let history = run_json(
        workspace.path(),
        &["--json", "session", "history", &session_id],
    );
    let kinds: Vec<&str> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["session.created", "session.started", "session.paused"]
    );

    // Invalid transition is a conflict exit code (14).
    let invalid = run(workspace.path(), &["session", "start", &session_id]);
    assert_eq!(invalid.status.code(), Some(14));

    // Fork records lineage and leaves the source untouched.
    let fork = run_json(
        workspace.path(),
        &["--json", "session", "fork", &session_id],
    );
    assert_eq!(
        fork["result"]["forked_from_session_id"],
        session_id.as_str()
    );
    let listed = run_json(workspace.path(), &["--json", "session", "list"]);
    assert_eq!(listed.as_array().unwrap().len(), 2);
}

#[test]
fn cli_artifact_and_backup_roundtrip() {
    let workspace = tempfile::tempdir().unwrap();
    let created = run_json(workspace.path(), &["--json", "session", "create"]);
    let session_id = created["result"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    let payload = workspace.path().join("payload.bin");
    std::fs::write(&payload, b"cli artifact bytes").unwrap();
    let artifact = run_json(
        workspace.path(),
        &[
            "--json",
            "artifact",
            "put",
            "--session",
            &session_id,
            "--file",
            payload.to_str().unwrap(),
            "--kind",
            "test",
        ],
    );
    let artifact_id = artifact["artifact_id"].as_str().unwrap().to_string();

    let inspect = run(workspace.path(), &["artifact", "inspect", &artifact_id]);
    assert!(inspect.status.success());
    assert!(String::from_utf8_lossy(&inspect.stdout).contains("HEALTHY"));

    let backup = run_json(workspace.path(), &["--json", "backup", "create"]);
    let backup_dir = backup["path"].as_str().unwrap().to_string();
    let backup_inspect = run_json(workspace.path(), &["--json", "backup", "inspect"]);
    assert_eq!(backup_inspect["intact"], true);

    // Restore into a fresh workspace and read the session back.
    let restored = tempfile::tempdir().unwrap();
    let restore = run(
        restored.path(),
        &[
            "backup",
            "restore",
            "--dir",
            &backup_dir,
            "--target",
            restored.path().join(".wind").to_str().unwrap(),
        ],
    );
    assert!(restore.status.success());
    let listed = run_json(restored.path(), &["--json", "session", "list"]);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let restored_show = run_json(restored.path(), &["--json", "session", "show", &session_id]);
    assert_eq!(restored_show["state"], "CREATED");
}

#[test]
fn doctor_reports_storage_state() {
    let workspace = tempfile::tempdir().unwrap();
    support::configured_workspace(workspace.path());
    // Before initialization: pass with "not initialized".
    let before = run_json(workspace.path(), &["--json", "doctor"]);
    assert_eq!(before["checks"]["storage"], "pass");
    assert!(before["details"]["storage"]
        .as_str()
        .unwrap()
        .contains("not initialized"));

    // After a mutation the storage check reports the schema/PRAGMA state.
    assert!(run(workspace.path(), &["session", "create"])
        .status
        .success());
    let after = run_json(workspace.path(), &["--json", "doctor"]);
    assert_eq!(after["checks"]["storage"], "pass");
    let detail = after["details"]["storage"].as_str().unwrap();
    assert!(detail.contains("journal_mode=wal"), "{detail}");
    assert!(detail.contains("foreign_keys=true"), "{detail}");
}

mod support;
