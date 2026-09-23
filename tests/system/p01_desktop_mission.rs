//! P01 — real desktop mission acceptance (Plan_v1).
//!
//! Drives the real [`AppCore`] — the exact code behind the Tauri commands —
//! against a real `wind-host` process over the named pipe. The scenario is the
//! product flow: launch the desktop core, select a workspace, enter a simple
//! coding goal, submit it, observe the returned `operation_id` and observe the
//! worker that claims and executes it.
//!
//! Before P01 this flow ended at a `CREATED` task with no operation: the desktop
//! sent a bare goal to `task_create`, which only records the task. The goal is
//! submitted with no verification plan on purpose — the P01 exit condition is
//! that a *bare* desktop goal reaches the coding loop. (Verification with a
//! process command depends on the Windows sandbox and belongs to later phases.)
//!
//! The scripted provider is the controlled external boundary; the pipe, host
//! process, SQLite state, worker and file tools are the production ones. The
//! test needs a built `wind-host` next to the test executable (the workspace
//! test run builds it).

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use wind_desktop_app::AppCore;
use wind_runtime::control::{Backoff, ControlClient, PipeOptions, PipeTransport};

fn unique_pipe(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "p01d-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

/// A workspace the scripted model can really fix: one broken file, an
/// allow-mutation policy and the scripted provider profile the host reads.
fn fixture_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("bug.txt"), "broken\n").unwrap();
    fs::write(
        dir.path().join("config/policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"config_version = 1
default_instance = "scripted-main"
[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "g04-fix-bug"
"#,
    )
    .unwrap();
    dir
}

/// Stop a host by the pid this test observed from its own spawn.
fn kill_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
}

#[test]
fn desktop_bare_goal_is_accepted_claimed_and_executed() {
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let pipe = unique_pipe("submit");

    let mut core = AppCore::open_with_pipe(
        "stable",
        Some(base.path().to_path_buf()),
        Some(pipe.clone()),
    )
    .unwrap();
    core.set_workspace(workspace.path()).unwrap();

    // Enter a simple coding goal and submit it. No verification command and no
    // hidden execution flag: the mission contract must accept it anyway.
    let acceptance = core
        .accept_mission("Fix the failing check", None)
        .expect("a bare desktop goal must be durably accepted");
    assert!(
        !acceptance.operation_id.is_empty(),
        "the desktop must receive an operation, not a CREATED-only task"
    );
    assert_eq!(
        acceptance.session_id, acceptance.task_id,
        "the task identity is the session identity"
    );
    assert_eq!(acceptance.state, "QUEUED");
    assert_eq!(
        core.operation_for_task(&acceptance.session_id).as_deref(),
        Some(acceptance.operation_id.as_str()),
        "the app journal must point at the accepted operation"
    );

    // Observe the worker claim the accepted operation through the same host.
    let mut observer = ControlClient::new(
        PipeTransport::connect(
            &pipe,
            PipeOptions::default().with_client_timeout(Duration::from_secs(5)),
        )
        .expect("connect a second control client to the running host"),
    )
    .with_backoff(Backoff {
        base: Duration::from_millis(20),
        max: Duration::from_millis(200),
        max_attempts: 5,
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let view = observer
            .get_execution(&acceptance.operation_id)
            .expect("poll the durable execution");
        if view.claim_generation >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no worker claimed the accepted operation: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // The desktop follows the operation to its terminal state.
    let terminal = loop {
        let view = core
            .poll_operation(&acceptance.operation_id)
            .expect("poll the operation from the app core");
        if view.terminal {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "the operation did not terminate: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        matches!(terminal.state.as_str(), "COMPLETED" | "FAILED"),
        "unexpected terminal state: {terminal:?}"
    );
    assert!(
        terminal.deliverable.is_some(),
        "the worker must commit a delivery: {terminal:?}"
    );

    // The coding loop really ran: the fixture file was modified and the task
    // carries the executed turn.
    assert_eq!(
        fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the bare goal must reach the coding loop's file tools"
    );
    let task = observer
        .get_task(&acceptance.session_id)
        .expect("read the durable task");
    assert_eq!(task.state, "ACTIVE", "the mission task is started");
    assert!(
        task.turns >= 1,
        "the mission executed a real turn: {task:?}"
    );

    if let Some(pid) = core.settings().host_pid {
        kill_pid(pid);
    }
}
