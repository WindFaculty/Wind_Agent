//! WP03 — from a typed goal to a real deliverable (Milestone M1).
//!
//! Gate conditions from `.tasks/wp03_task.md` §4.5:
//!
//! 1. `test_ac01_typed_goal_submission_executes_coding_task` — a goal submitted
//!    on the control plane runs the coding loop in a sandbox and returns a real
//!    patch plus a deterministic verification result (FND-02, AC01);
//! 2. `test_ac02_same_idempotency_key_different_payload_conflicts` — the same
//!    key with a different payload is a typed conflict, and a pure replay is
//!    durable across a new control instance (FND-04, AC02);
//! 3. `test_ac03_multi_client_concurrent_health_and_cancel` — while client A
//!    holds a connection, client B's health/cancel answers within the SLO
//!    (FND-03, AC03);
//! 4. `test_ac07_plugin_launcher_spawn_and_hash_verification` — the concrete
//!    launcher refuses an unverified binary, owns a real PID, detects a crash
//!    and cleans up on stop (FND-06, AC07);
//! 5. `test_fair_worker_and_resource_queue` — the ready queue and the worker
//!    lease table allocate bounded resources fairly.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_agent::scheduler::ReadyQueue;
use wind_agent::{LeaseError, LeaseTable, WorkerId, WorkerRegistry};
use wind_integration_host::{
    PluginError, PluginLaunchSpec, PluginManifest, PluginProcessLauncher, PluginRegistry,
    PluginSpec, PluginState, ResourceLimits,
};
use wind_integration_sdk::{fixtures, PROTOCOL_VERSION};
use wind_kernel::{ErrorCode, PrincipalId, RequestId, TaskAttemptId, TaskId};
use wind_protocol::control::{
    ControlMethod, ControlRequest, ControlResponse, CURRENT_CONTROL_PROTOCOL_VERSION,
};
use wind_protocol::IdempotencyKey;
use wind_runtime::control::{ControlService, RuntimeControl};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Deterministic offline runtime (scripted model, real tool pipeline + SQLite).
// ---------------------------------------------------------------------------

fn scripted_config(scenario: &str) -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 30_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 2_000,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open_runtime(workspace: &Path, scenario: &str) -> Arc<WindRuntime> {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_wp03").unwrap());
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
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
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

fn payload(pairs: &[(&str, serde_json::Value)]) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (key, value) in pairs {
        map.insert((*key).to_string(), value.clone());
    }
    map
}

fn request(
    method: ControlMethod,
    payload: serde_json::Map<String, serde_json::Value>,
    key: Option<&str>,
) -> ControlRequest {
    let counter = REQUEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    ControlRequest {
        request_id: RequestId::new(format!("req-wp03-{}", counter)).unwrap(),
        protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: key.map(|key| IdempotencyKey::new(key).unwrap()),
        method,
        payload,
    }
}

fn ok(response: &ControlResponse) -> serde_json::Value {
    assert!(response.ok, "expected success, got {:?}", response.error);
    response.result.clone().expect("success carries a result")
}

// ---------------------------------------------------------------------------
// AC01 — typed goal submission executes a coding turn with a real patch
// ---------------------------------------------------------------------------

#[test]
fn test_ac01_typed_goal_submission_executes_coding_task() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "g04-fix-bug");
    let control =
        RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 7);

    let request_payload = payload(&[
        ("mode", serde_json::json!("new")),
        ("workspace_root", serde_json::json!(dir.path().display().to_string())),
        ("goal", serde_json::json!("Fix the failing check")),
        (
            "verify",
            serde_json::json!({"command": "cmd", "args": ["/C", "check.cmd"]}),
        ),
    ]);

    let response = control.handle(&request(
        ControlMethod::TaskCreate,
        request_payload,
        Some("K-AC01"),
    ));
    let result = ok(&response);

    // A durable task exists and is no longer merely "CREATED".
    assert!(
        result.get("task_id").and_then(|value| value.as_str()).is_some(),
        "the submission returns its session: {result}"
    );
    let delivery = result
        .get("delivery")
        .expect("a typed goal returns a deliverable");

    assert_eq!(
        delivery["state"], "COMPLETED",
        "the coding turn must complete: {delivery}"
    );
    assert!(
        !delivery["verification"].is_null(),
        "completion requires a deterministic verification result: {delivery}"
    );
    assert!(
        delivery["report"]["verification_runs"].as_u64().unwrap_or(0) >= 1,
        "at least one independent verification executed: {delivery}"
    );

    // The deliverable carries a real patch with the sandbox change.
    let files = delivery["patch"]["files"]
        .as_array()
        .expect("the patch lists files");
    let bug = files
        .iter()
        .find(|file| file["path"] == "bug.txt")
        .unwrap_or_else(|| panic!("bug.txt must appear in the patch: {delivery}"));
    assert_eq!(bug["change"], "modified");
    assert!(
        bug["diff"].as_str().unwrap_or("").contains("+fixed"),
        "the patch shows the fixed content: {bug}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the sandbox was actually modified"
    );

    // Single state, not a fake success: the session is ACTIVE and the command
    // was durable.
    assert_eq!(result["state"], "ACTIVE");

    // Negative case: a blank goal is rejected with a typed client error.
    let blank = control.handle(&request(
        ControlMethod::TaskCreate,
        payload(&[
            ("mode", serde_json::json!("new")),
            ("workspace_root", serde_json::json!(dir.path().display().to_string())),
            ("goal", serde_json::json!("   ")),
        ]),
        Some("K-AC01-BLANK"),
    ));
    assert!(!blank.ok, "a blank goal must be refused");
    assert_eq!(
        blank.error.unwrap().code,
        ErrorCode::ProtocolError,
        "the refusal must be a typed protocol error"
    );
}

// ---------------------------------------------------------------------------
// AC02 — same key + different payload is a durable conflict
// ---------------------------------------------------------------------------

#[test]
fn test_ac02_same_idempotency_key_different_payload_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "text-basic");
    let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);

    let first_payload = payload(&[("mode", serde_json::json!("new"))]);
    let first = control.handle(&request(
        ControlMethod::TaskCreate,
        first_payload.clone(),
        Some("K-CONFLICT"),
    ));
    let first_result = ok(&first);
    let task_id = first_result["task_id"].as_str().unwrap().to_string();

    // Exact replay: the original outcome is returned, not a second task.
    let replay = control.handle(&request(
        ControlMethod::TaskCreate,
        first_payload.clone(),
        Some("K-CONFLICT"),
    ));
    assert_eq!(ok(&replay)["task_id"], serde_json::json!(task_id));

    // Same key, different payload: a typed conflict, never the cached success.
    let different = control.handle(&request(
        ControlMethod::TaskCreate,
        payload(&[("mode", serde_json::json!("existing"))]),
        Some("K-CONFLICT"),
    ));
    assert!(!different.ok, "a different payload must not replay a success");
    assert_eq!(
        different.error.unwrap().code,
        ErrorCode::IdempotencyPayloadMismatch
    );

    // Durability: a new control instance over the same workspace reloads the
    // record and still classifies replay vs. conflict the same way.
    let reopened = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 2);
    let replay_after_restart = reopened.handle(&request(
        ControlMethod::TaskCreate,
        first_payload,
        Some("K-CONFLICT"),
    ));
    assert_eq!(
        ok(&replay_after_restart)["task_id"],
        serde_json::json!(task_id),
        "the idempotency outcome survives a new control instance"
    );
    let conflict_after_restart = reopened.handle(&request(
        ControlMethod::TaskCreate,
        payload(&[("mode", serde_json::json!("existing"))]),
        Some("K-CONFLICT"),
    ));
    assert!(!conflict_after_restart.ok);
    assert_eq!(
        conflict_after_restart.error.unwrap().code,
        ErrorCode::IdempotencyPayloadMismatch
    );
}

// ---------------------------------------------------------------------------
// AC03 — bounded multi-client servicing (real host process + named pipe)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn test_ac03_multi_client_concurrent_health_and_cancel() {
    use std::process::{Child, Command};
    use wind_runtime::control::{Backoff, ControlClient, PipeOptions, PipeTransport};

    fn channel(label: &str) -> String {
        format!(
            "wp03-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        )
    }

    fn pipe_options() -> PipeOptions {
        PipeOptions::default().with_client_timeout(Duration::from_secs(2))
    }

    fn connect_with_retry(name: &str) -> PipeTransport {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match PipeTransport::connect(name, pipe_options()) {
                Ok(transport) => return transport,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "host never became reachable: {error}"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    fn client(name: &str) -> ControlClient<PipeTransport> {
        ControlClient::new(connect_with_retry(name)).with_backoff(Backoff {
            base: Duration::from_millis(20),
            max: Duration::from_millis(200),
            max_attempts: 5,
        })
    }

    let workspace = tempfile::tempdir().unwrap();
    let name = channel("concurrent");
    let mut host: Child = Command::new(env!("CARGO_BIN_EXE_wind-host"))
        .arg("--channel")
        .arg(&name)
        .arg("--workspace")
        .arg(workspace.path())
        .arg("--offline")
        .arg("--max-clients")
        .arg("4")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn wind-host");

    // Client A connects and holds its connection open with a live task.
    let mut client_a = client(&name);
    let task = client_a
        .create_task("new", None, None, "K-AC03-A")
        .expect("A creates a task");
    let task_id = task.task_id.clone();
    client_a
        .start_task(&task_id, "K-AC03-A-START")
        .expect("A starts the task and keeps the connection");

    // Client B must be served while A holds the pipe: health and cancel answer
    // within the SLO instead of waiting for A to disconnect.
    let mut client_b = client(&name);
    let started = Instant::now();
    let health = client_b.health().expect("B health must not be blocked by A");
    assert!(health.pid > 0);
    let cancelled = client_b
        .cancel_task(&task_id, "K-AC03-B")
        .expect("B cancels A's task without blocking");
    assert_eq!(cancelled.state, "CANCELLED");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "client B answered in {elapsed:?}, outside the SLO"
    );

    drop(client_a);
    drop(client_b);
    let _ = host.kill();
    let _ = host.wait();
}

// ---------------------------------------------------------------------------
// AC07 — concrete plugin launcher: spawn, hash, handshake, liveness, cleanup
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn plugin_spec(
    executable: std::path::PathBuf,
    working_directory: Option<std::path::PathBuf>,
    digest: String,
    arguments: Vec<String>,
) -> PluginLaunchSpec {
    PluginLaunchSpec {
        plugin_id: "browser".to_string(),
        executable,
        arguments,
        working_directory,
        expected_sha256: digest,
        expected_version: "1.0.0".to_string(),
        expected_protocol_version: PROTOCOL_VERSION,
        identity: "ins_browser".to_string(),
        handshake_deadline: Duration::from_secs(5),
    }
}

#[cfg(windows)]
fn cmd_executable() -> std::path::PathBuf {
    std::env::var("COMSPEC")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"))
}

#[cfg(windows)]
fn browser_registry() -> PluginRegistry {
    let manifest = PluginManifest {
        plugin_id: "browser".to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec!["browser".to_string()],
        max_frame_bytes: 4096,
        max_queue_depth: 8,
        deadline_ms: 5_000,
        resource_limits: ResourceLimits::default(),
        identity: "ins_browser".to_string(),
    };
    let mut registry = PluginRegistry::new();
    registry
        .register(PluginSpec {
            manifest,
            handshake: fixtures::healthy_handshake("browser", &["browser.observe"]),
        })
        .unwrap();
    registry
}

#[cfg(windows)]
#[test]
fn test_ac07_plugin_launcher_spawn_and_hash_verification() {
    let executable = cmd_executable();
    let digest = PluginProcessLauncher::verify_binary(&executable).unwrap();
    let handshake_line =
        r#"{"version":"1.0.0","protocol_version":1,"capabilities":["browser"],"identity":"ins_browser"}"#;
    let dir = tempfile::tempdir().unwrap();
    let keep_alive = dir.path().join("keepalive.cmd");
    std::fs::write(
        &keep_alive,
        format!("@echo off\r\necho {handshake_line}\r\nping -n 30 127.0.0.1 >NUL\r\n"),
    )
    .unwrap();
    let spec = plugin_spec(
        executable.clone(),
        Some(dir.path().to_path_buf()),
        digest.clone(),
        vec!["/C".to_string(), "keepalive.cmd".to_string()],
    );
    let mut launcher = PluginProcessLauncher::new();

    // Real spawn: a live PID and a valid handshake.
    let mut process = launcher.launch(&spec).expect("verified plugin launches");
    assert!(process.pid > 0, "the child owns a real PID");
    assert_eq!(process.handshake.version, "1.0.0");
    assert!(process.is_alive(), "the launched process is running");

    // Registry integration: Running is backed by a live process, not a flag.
    let mut registry = browser_registry();
    registry
        .set_launch_spec("browser", spec.clone())
        .expect("launch spec pinned");
    let state = registry
        .ensure_running_process("browser", &mut launcher)
        .expect("registry launches the process");
    assert_eq!(state, PluginState::Running);
    assert!(registry.running_pid("browser").is_some(), "a PID is tracked");
    registry.stop("browser").expect("stop cleans up");
    assert_eq!(registry.state_of("browser"), Some(PluginState::Stopped));
    assert!(
        registry.running_pid("browser").is_none(),
        "stop releases the child"
    );

    // Binary hash mismatch is refused before any process is spawned.
    let mut wrong = spec.clone();
    wrong.expected_sha256 = "0".repeat(64);
    let error = launcher.launch(&wrong).expect_err("unverified bytes");
    assert!(
        matches!(error, PluginError::BinaryMismatch { .. }),
        "{error}"
    );
    let mut registry = browser_registry();
    registry.set_launch_spec("browser", wrong).unwrap();
    assert!(matches!(
        registry.ensure_running_process("browser", &mut launcher),
        Err(PluginError::BinaryMismatch { .. })
    ));
    assert_ne!(
        registry.state_of("browser"),
        Some(PluginState::Running),
        "a refused binary never reports Running"
    );

    // Crash isolation: a process that exits after handshaking is detected and
    // the host/registry survives; the registry can relaunch lazily.
    let crash = dir.path().join("crash.cmd");
    std::fs::write(
        &crash,
        format!("@echo off\r\necho {handshake_line}\r\nexit /b 0\r\n"),
    )
    .unwrap();
    let crash_spec = plugin_spec(
        executable,
        Some(dir.path().to_path_buf()),
        digest,
        vec!["/C".to_string(), "crash.cmd".to_string()],
    );
    let mut registry = browser_registry();
    registry.set_launch_spec("browser", crash_spec).unwrap();
    registry
        .ensure_running_process("browser", &mut launcher)
        .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        registry.check_liveness("browser").unwrap(),
        PluginState::Crashed,
        "an exited plugin is reported crashed, not silently Running"
    );
}

// ---------------------------------------------------------------------------
// Fair worker pool + resource lease queue
// ---------------------------------------------------------------------------

#[test]
fn test_fair_worker_and_resource_queue() {
    // A bounded ready queue dispatches every ready task once before any task is
    // dispatched twice (round-robin fairness, no starvation).
    let mut queue = ReadyQueue::new(3);
    let ids = ["tsk_1", "tsk_2", "tsk_3"];
    for id in ids {
        queue.push(TaskId::new(id).unwrap()).unwrap();
    }
    assert!(queue.push(TaskId::new("tsk_4").unwrap()).is_err(), "bounded");
    let first_pass: Vec<String> = (0..3)
        .map(|_| queue.pop().unwrap().as_str().to_string())
        .collect();
    assert_eq!(first_pass, vec!["tsk_1", "tsk_2", "tsk_3"]);
    for id in &first_pass {
        queue.push(TaskId::new(id).unwrap()).unwrap();
    }
    assert_eq!(
        queue.pop().unwrap().as_str(),
        "tsk_1",
        "the second pass is FIFO, so no task is starved"
    );

    // The worker pool is bounded and an unconfirmed dead worker keeps its slot.
    let mut workers = WorkerRegistry::with_workers(
        [WorkerId::new("w1"), WorkerId::new("w2")],
        2,
    );
    workers.occupy(&WorkerId::new("w1"), TaskId::new("tsk_1").unwrap()).unwrap();
    workers.occupy(&WorkerId::new("w2"), TaskId::new("tsk_2").unwrap()).unwrap();
    assert!(!workers.has_capacity(), "two slots are occupied");
    workers.mark_unconfirmed_dead(&WorkerId::new("w1")).unwrap();
    assert!(
        !workers.has_capacity(),
        "an unconfirmed dead worker must not free a fake slot"
    );
    workers.confirm_stopped(&WorkerId::new("w1")).unwrap();
    assert!(workers.has_capacity());

    // Resource leases are exclusive within a live lease and fenced by
    // generation after expiry.
    let mut leases = LeaseTable::new();
    let task = TaskId::new("tsk_lease").unwrap();
    let lease = leases
        .acquire(
            &task,
            TaskAttemptId::new("tatt_1").unwrap(),
            WorkerId::new("w1"),
            0,
            100,
        )
        .unwrap();
    assert!(
        matches!(
            leases.acquire(
                &task,
                TaskAttemptId::new("tatt_2").unwrap(),
                WorkerId::new("w2"),
                50,
                100,
            ),
            Err(LeaseError::Occupied { .. })
        ),
        "a live lease cannot be stolen"
    );
    assert_eq!(leases.expire_due(150), vec![task.clone()]);
    let replacement = leases
        .acquire(
            &task,
            TaskAttemptId::new("tatt_3").unwrap(),
            WorkerId::new("w2"),
            150,
            100,
        )
        .unwrap();
    assert!(replacement.generation > lease.generation);
    assert!(
        matches!(
            leases.complete(&task, lease.generation, 160),
            Err(LeaseError::StaleGeneration { .. })
        ),
        "a late result from an expired lease is fenced"
    );
    assert!(leases.complete(&task, replacement.generation, 160).is_ok());
}
