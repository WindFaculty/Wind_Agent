#[path = "../src/probe.rs"]
mod probe;

use probe::{EventSink, RuntimeProbe};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;
use windagent_protocol::{
    ApprovalDecision, Profile, RuntimeEvent, StartTaskRequest, SubmitApprovalRequest, TaskState,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        for _ in 0..15 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn runtime_host_exe() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let target_dir = exe.parent().unwrap().parent().unwrap();
    let candidate = target_dir.join("windagent-runtime-host.exe");
    if candidate.exists() {
        return candidate;
    }
    let status = Command::new("cargo")
        .args(["build", "--offline", "-p", "windagent-runtime-host"])
        .status()
        .unwrap();
    assert!(status.success(), "failed to build windagent-runtime-host");
    assert!(
        candidate.exists(),
        "runtime host binary missing after build"
    );
    candidate
}

fn launch_args(root: &Path) -> Vec<String> {
    let cfg = root.join("config");
    let data = root.join("data");
    let logs = root.join("logs");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&logs).unwrap();
    vec![
        "--profile".into(),
        "dev".into(),
        "--config-dir".into(),
        cfg.to_string_lossy().into_owned(),
        "--data-dir".into(),
        data.to_string_lossy().into_owned(),
        "--log-dir".into(),
        logs.to_string_lossy().into_owned(),
    ]
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &raw mut exit_code) };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && exit_code == STILL_ACTIVE as u32
}

#[cfg(not(windows))]
fn is_process_alive(_pid: u32) -> bool {
    false
}

#[tokio::test]
async fn tc_g1_004_ten_cycle_job_object_zero_orphan_processes() {
    let host_exe = runtime_host_exe();
    let mut observed_pids = Vec::with_capacity(10);

    for cycle in 0..10 {
        let temp = TempDirGuard::new("windagent-cycle");
        let probe = RuntimeProbe::new_v2(
            host_exe.clone(),
            Duration::from_secs(3),
            launch_args(temp.path()),
            None,
        );
        let health = probe.health().await;
        assert_eq!(health.error_code, None, "cycle {cycle} health failed");
        let pid = probe.current_pid().expect("expected live sidecar PID");
        observed_pids.push(pid);

        if cycle % 2 == 0 {
            probe.stop().await;
        } else {
            // Drop without graceful stop to verify Job Object KILL_ON_JOB_CLOSE cleans up immediately.
            drop(probe);
        }

        let mut exited = false;
        for _ in 0..40 {
            if !is_process_alive(pid) {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(exited, "cycle {cycle} left orphan sidecar PID {pid}");
    }

    assert_eq!(observed_pids.len(), 10);
}

#[tokio::test]
async fn tc_g1_001_bridge_v2_end_to_end_task_and_approval_events() {
    let host_exe = runtime_host_exe();
    let temp = TempDirGuard::new("windagent-bridge-v2");
    let events: Arc<Mutex<Vec<RuntimeEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |evt| {
            events.lock().unwrap().push(evt);
        })
    };

    let probe = RuntimeProbe::new_v2(
        host_exe,
        Duration::from_secs(3),
        launch_args(temp.path()),
        Some(sink),
    );
    let health = probe.health().await;
    assert_eq!(health.error_code, None);

    let handle = probe
        .start_task(StartTaskRequest {
            session_id: "sess-bridge".into(),
            goal_prompt: "[tool:write bridge-note.txt|hello from g2 bridge]".into(),
            workspace_id: "default".into(),
            client_request_id: "req-bridge-1".into(),
        })
        .await
        .unwrap();
    assert_eq!(handle.state, TaskState::Queued);

    let mut approval_id = None;
    for _ in 0..80 {
        {
            let guard = events.lock().unwrap();
            for evt in guard.iter() {
                if let RuntimeEvent::ApprovalRequested {
                    approval_id: aid,
                    task_id,
                    ..
                } = evt
                    && task_id == &handle.task_id
                {
                    approval_id = Some(aid.clone());
                }
            }
        }
        if approval_id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let approval_id = approval_id.expect("expected EVT-TOOL-001 from bridge");

    let approval_res = probe
        .submit_approval(SubmitApprovalRequest {
            approval_id,
            decision: ApprovalDecision::AllowOnce,
        })
        .await
        .unwrap();
    assert!(approval_res.accepted);

    let mut completed = false;
    for _ in 0..80 {
        {
            let guard = events.lock().unwrap();
            for evt in guard.iter() {
                if let RuntimeEvent::TaskStateChanged {
                    task_id,
                    next_state: TaskState::Completed,
                    ..
                } = evt
                    && task_id == &handle.task_id
                {
                    completed = true;
                }
            }
        }
        if completed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(completed, "task did not transition to Completed");

    let note_file = temp
        .path()
        .join("data")
        .join("workspaces")
        .join("default")
        .join("bridge-note.txt");
    assert_eq!(
        fs::read_to_string(note_file).unwrap(),
        "hello from g2 bridge"
    );
    assert_ne!(
        Profile::Dev.app_identifier(),
        Profile::Production.app_identifier()
    );

    probe.stop().await;
}
