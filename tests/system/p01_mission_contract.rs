//! P01 — Desktop Mission Contract (Plan_v1).
//!
//! The desktop submits a mission through `mission_submit` only: the host creates
//! the task and durably accepts its execution as one operation. `task_create` is
//! lifecycle only, `task_execute` runs an existing task, and the hidden
//! `execute: true` flag no longer exists.
//!
//! Unit level (in-process loopback over a real durable runtime):
//! * `create_is_lifecycle_only_and_execute_requires_a_task` — a create opens no
//!   turn and accepts no work; executing an unknown task is rejected and creates
//!   nothing;
//! * `mission_submit_creates_the_task_and_accepts_its_execution` — the
//!   acceptance carries the started task and a durable queued operation, and a
//!   retried key returns the same operation.
//!
//! Integration (the real `wind-host` process over the Windows named pipe):
//! * `bare_goal_reaches_the_execution_queue_over_the_real_pipe` — a bare goal
//!   with no verification plan is accepted, claimed by a worker and executed by
//!   the coding loop (real file tools, real durable queue).
//!
//! The scripted provider is the controlled external boundary; every process,
//! pipe, SQLite transaction, tool pipeline and worker path is the production
//! one. Verification with a process command is *not* part of P01: on hosts
//! without the Windows sandbox it is denied, which is the P02/P03 subject.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_kernel::ErrorCode;
use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, ControlServer, LoopbackTransport, PipeOptions,
    PipeTransport, RuntimeControl,
};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// Fixtures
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
            model_route: "router".to_string(),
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
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}

/// The G04 fixture: `bug.txt` is broken, the scripted model fixes it with the
/// real file tools.
fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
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

/// The scripted provider profile the real host reads from the workspace.
fn write_scripted_profile(root: &Path) {
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(
        root.join("config/providers.toml"),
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
}

fn loopback_client(
    runtime: &Arc<WindRuntime>,
    workspace: &Path,
    generation: u64,
) -> (
    Arc<ControlServer<RuntimeControl>>,
    ControlClient<LoopbackTransport<RuntimeControl>>,
) {
    let control = RuntimeControl::new(Arc::clone(runtime), workspace.to_path_buf(), generation);
    let server = Arc::new(ControlServer::new(control));
    let client = ControlClient::new(LoopbackTransport::new(Arc::clone(&server)));
    (server, client)
}

// ---------------------------------------------------------------------------
// Real host process over the named pipe
// ---------------------------------------------------------------------------

fn unique_pipe(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "p01m-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

struct HostGuard(Child);

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_host(pipe: &str, workspace: &Path) -> HostGuard {
    let child = Command::new(env!("CARGO_BIN_EXE_wind-host"))
        .arg("--channel")
        .arg(pipe)
        .arg("--workspace")
        .arg(workspace)
        .arg("--offline")
        .arg("--max-clients")
        .arg("4")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the production wind-host binary");
    HostGuard(child)
}

fn connect(pipe: &str) -> ControlClient<PipeTransport> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(
            pipe,
            PipeOptions::default().with_client_timeout(Duration::from_secs(5)),
        ) {
            Ok(transport) => {
                return ControlClient::new(transport).with_backoff(Backoff {
                    base: Duration::from_millis(20),
                    max: Duration::from_millis(200),
                    max_attempts: 5,
                })
            }
            Err(error) => {
                assert!(Instant::now() < deadline, "host readiness timeout: {error}");
                std::thread::yield_now();
            }
        }
    }
}

fn is_terminal(state: &str) -> bool {
    matches!(
        state,
        "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
    )
}

// ---------------------------------------------------------------------------
// Unit: create != execute, execute requires task, mission_submit does both
// ---------------------------------------------------------------------------

#[test]
fn create_is_lifecycle_only_and_execute_requires_a_task() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "g04-fix-bug");
    let (_server, mut client) = loopback_client(&runtime, dir.path(), 1);
    let workspace = dir.path().display().to_string();

    // `task_create` is lifecycle only: a durable task in CREATED with no turn
    // and therefore no execution queue row.
    let created = client
        .create_task("new", Some(&workspace), "P01-U1-CREATE")
        .expect("a lifecycle create is accepted");
    assert_eq!(created.state, "CREATED");
    assert_eq!(created.turns, 0, "a lifecycle create must not open a turn");
    assert_eq!(created.nonterminal_turns, 0);

    // `task_execute` requires an existing task: an unknown task is rejected and
    // no new task appears.
    let error = client
        .execute_task("ses_p01_missing", "fix it", None, "P01-U1-EXECUTE")
        .expect_err("executing an unknown task must be rejected");
    match error {
        ControlClientError::Rejected(runtime_error) => {
            assert_eq!(runtime_error.code, ErrorCode::NotFound, "{runtime_error:?}")
        }
        other => panic!("expected a typed rejection, got {other}"),
    }
    let tasks = client.list_tasks(true).unwrap();
    assert_eq!(tasks.len(), 1, "a rejected execute creates no task");
}

#[test]
fn mission_submit_creates_the_task_and_accepts_its_execution() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "g04-fix-bug");
    let (_server, mut client) = loopback_client(&runtime, dir.path(), 1);
    let workspace = dir.path().display().to_string();

    let accepted = client
        .mission_submit(
            Some(&workspace),
            "Fix the failing check",
            None,
            "P01-U3-MISSION",
        )
        .expect("mission_submit creates and executes in one operation");
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["state"], "QUEUED");
    assert_eq!(
        accepted["task_id"], accepted["session_id"],
        "the task identity is the session identity"
    );
    let session_id = accepted["session_id"].as_str().unwrap().to_string();
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();

    // The task is started (not merely CREATED) and the operation is durable and
    // belongs to it.
    let task = client.get_task(&session_id).unwrap();
    assert_eq!(task.state, "ACTIVE");
    let execution = client.get_execution(&operation_id).unwrap();
    assert_eq!(execution.session_id, session_id);
    assert!(
        matches!(
            execution.state.as_str(),
            "QUEUED" | "RUNNING" | "COMPLETED" | "FAILED"
        ),
        "unexpected execution state: {execution:?}"
    );

    // A retried submission with the same key returns the same mission and
    // operation instead of creating a second one.
    let replay = client
        .mission_submit(
            Some(&workspace),
            "Fix the failing check",
            None,
            "P01-U3-MISSION",
        )
        .expect("a retry is idempotent");
    assert_eq!(replay["session_id"], accepted["session_id"]);
    assert_eq!(replay["operation_id"], accepted["operation_id"]);
    assert_eq!(client.list_tasks(true).unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// Integration: bare goal -> named pipe -> wind-host -> RuntimeControl -> queue
// ---------------------------------------------------------------------------

#[test]
fn bare_goal_reaches_the_execution_queue_over_the_real_pipe() {
    let workspace = tempfile::tempdir().unwrap();
    write_fixture(workspace.path());
    write_policy(workspace.path());
    write_scripted_profile(workspace.path());
    let pipe = unique_pipe("pipe");
    let _host = spawn_host(&pipe, workspace.path());
    let mut client = connect(&pipe);

    // A bare goal: no verification plan, no execution flag, no workspace
    // override (the host owns the workspace it was started with).
    let accepted = client
        .mission_submit(None, "Fix the failing check", None, "P01-I1-MISSION")
        .expect("a bare goal must be durably accepted");
    let operation_id = accepted["operation_id"]
        .as_str()
        .expect("acceptance carries the operation id")
        .to_string();
    assert_eq!(accepted["state"], "QUEUED");

    // Observe the worker claim the operation and drive it to a terminal
    // delivery.
    let deadline = Instant::now() + Duration::from_secs(60);
    let terminal = loop {
        let view = client
            .get_execution(&operation_id)
            .expect("poll the durable execution");
        if view.claim_generation >= 1 && is_terminal(&view.state) {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "execution did not reach a claimed terminal state: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        terminal.claim_generation >= 1,
        "a worker must have claimed the accepted operation"
    );
    assert!(
        matches!(terminal.state.as_str(), "COMPLETED" | "FAILED"),
        "unexpected terminal state: {terminal:?}"
    );

    // The coding loop ran the real file tools: the fixture was modified and the
    // delivery carries the patch.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the accepted goal must reach the coding loop's file tools"
    );
    let delivery = terminal.result.expect("a terminal delivery is committed");
    let files = delivery["patch"]["files"]
        .as_array()
        .expect("the delivery carries a patch");
    assert!(
        files.iter().any(|file| file["path"] == "bug.txt"),
        "the patch lists the changed file: {delivery}"
    );
    if terminal.state == "FAILED" {
        // Without a verification plan a mutation is FAILED by design (G04-12);
        // the reason must be that decision, not an infrastructure error.
        let failure = terminal.failure.clone().unwrap_or_default();
        assert!(
            failure.contains("verification"),
            "a no-verify mutation fails for the documented reason: {failure}"
        );
    }
}
