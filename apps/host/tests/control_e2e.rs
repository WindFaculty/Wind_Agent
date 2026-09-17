//! WA03-T01/T03 end-to-end evidence over the real host process and named pipe.
//!
//! The test spawns the actual `wind-host` binary, drives it through the shared
//! control client over a Windows named pipe, drops the client (simulating a UI
//! crash), reconnects and verifies the task is still there, then restarts the
//! host and verifies the client detects the new generation while keeping the
//! same task id.
#![cfg(windows)]

use std::process::{Child, Command};
use std::time::{Duration, Instant};
use wind_runtime::control::{Backoff, ControlClient, PipeOptions, PipeTransport};

fn channel(label: &str) -> String {
    format!(
        "e2e-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    )
}

fn spawn_host(workspace: &std::path::Path, channel: &str, max_connections: u64) -> Child {
    Command::new(env!("CARGO_BIN_EXE_wind-host"))
        .arg("--channel")
        .arg(channel)
        .arg("--workspace")
        .arg(workspace)
        .arg("--offline")
        .arg("--max-connections")
        .arg(max_connections.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn wind-host")
}

fn options() -> PipeOptions {
    PipeOptions::default().with_client_timeout(Duration::from_secs(5))
}

fn connect_with_retry(channel: &str) -> PipeTransport {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(channel, options()) {
            Ok(transport) => return transport,
            Err(error) => {
                if Instant::now() >= deadline {
                    panic!("host never became reachable: {error}");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn client(channel: &str) -> ControlClient<PipeTransport> {
    ControlClient::new(connect_with_retry(channel)).with_backoff(Backoff {
        base: Duration::from_millis(20),
        max: Duration::from_millis(200),
        max_attempts: 5,
    })
}

#[test]
fn ui_crash_does_not_end_the_task_and_reopen_sees_the_same_outcome() {
    let workspace = tempfile::tempdir().unwrap();
    let channel = channel("ui-crash");
    let mut host = spawn_host(workspace.path(), &channel, 2);

    let (task_id, started_sequence) = {
        let mut first = client(&channel);
        let task = first
            .create_task("new", None, Some("durable task"), "K-CREATE")
            .expect("create");
        let started = first.start_task(&task.task_id, "K-START").expect("start");
        assert_eq!(started.state, "ACTIVE");
        (task.task_id, started.last_sequence)
    }; // first client dropped: the UI "crashed"

    // Reopen with a brand new connection and observe the same durable task.
    let mut reopened = client(&channel);
    let task = reopened.get_task(&task_id).expect("task survives UI crash");
    assert_eq!(task.task_id, task_id);
    assert_eq!(task.state, "ACTIVE");
    let snapshot = reopened.snapshot(&task_id).expect("snapshot");
    assert_eq!(snapshot.watermark.sequence, started_sequence);
    drop(reopened);

    let status = host.wait().expect("host waits for the second connection");
    assert!(status.success(), "host should exit cleanly after its limit");
}

#[test]
fn host_restart_keeps_the_task_and_changes_the_generation() {
    let workspace = tempfile::tempdir().unwrap();
    let channel = channel("restart");

    let mut first_host = spawn_host(workspace.path(), &channel, 1);
    let (task_id, first_generation) = {
        let mut host_client = client(&channel);
        let task = host_client
            .create_task("new", None, None, "K-CREATE")
            .unwrap();
        let snapshot = host_client.snapshot(&task.task_id).unwrap();
        (task.task_id, snapshot.watermark.generation)
    };
    first_host.wait().expect("first host exits cleanly");

    // A fresh host on the same storage root reconciles the durable task.
    let mut second_host = spawn_host(workspace.path(), &channel, 1);
    let mut host_client = client(&channel);
    let task = host_client.get_task(&task_id).expect("task reconciled");
    assert_eq!(task.task_id, task_id);
    let snapshot = host_client.snapshot(&task_id).unwrap();
    assert_ne!(
        snapshot.watermark.generation, first_generation,
        "a restart must change the host generation"
    );
    drop(host_client);
    second_host.wait().expect("second host exits cleanly");
}
