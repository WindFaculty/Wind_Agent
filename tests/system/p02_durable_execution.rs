//! P02 — durable execution correctness (Plan_v1 §PHASE 02).
//!
//! The defects fixed here are the P00 audit findings P1-05, P1-06 and P2-02:
//!
//! * a task executed after restart must run in the workspace recorded in
//!   durable state — never the host root (P1-05); a workspace that cannot be
//!   resolved is `WORKSPACE_UNRESOLVED`, with no fallback;
//! * a sandbox/broker denial must surface `executed = false` with the typed
//!   reason (`POLICY_DENIED`), never `exited None state=""` (P1-06);
//! * recovery and terminal-commit failures must be surfaced, not swallowed
//!   (P2-02): after a crash between the verifier and the terminal commit the
//!   execution is reconciled from durable evidence and the same workspace.
//!
//! The scripted provider is the controlled external boundary; every pipe,
//! SQLite transaction, tool pipeline, policy decision, verifier and
//! reconciliation path is the production one.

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
    let _ = std::process::Command::new("git")
        .arg("init")
        .current_dir(root)
        .output();
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        "default_profile = \"workspace-write\"\nrequire_process_isolation = false\nrequire_network_isolation = false\n",
    )
    .unwrap();
}

fn write_policy(root: &Path) {
    write_policy_with(root, "");
}

fn write_policy_with(root: &Path, extra: &str) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        format!(
            r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = false
{extra}
"#
        ),
    )
    .unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        "default_profile = \"workspace-write\"\nrequire_process_isolation = false\nrequire_network_isolation = false\n",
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

// ---------------------------------------------------------------------------
// Real host process over the named pipe
// ---------------------------------------------------------------------------

fn unique_pipe(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "p02-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

struct HostGuard(Child);

impl HostGuard {
    fn wait_for_exit(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.0.try_wait().expect("poll wind-host exit").is_some() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "wind-host did not reach the crash failpoint"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_host(channel: &str, workspace: &Path, fault: Option<&str>) -> HostGuard {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wind-host"));
    command
        .arg("--channel")
        .arg(channel)
        .arg("--workspace")
        .arg(workspace)
        .arg("--offline")
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Some(fault) = fault {
        command.env("WIND_FAULT_POINT", fault);
    }
    HostGuard(
        command
            .spawn()
            .expect("spawn the production wind-host binary"),
    )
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

fn wait_state(
    client: &mut ControlClient<PipeTransport>,
    operation_id: &str,
    wanted: &[&str],
) -> wind_runtime::CodingExecutionView {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let view = client
            .get_execution(operation_id)
            .expect("poll the durable execution");
        if wanted.contains(&view.state.as_str()) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "execution never reached {wanted:?}: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// P02-A01 — task execute after restart uses the durable task workspace
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p02_a01_task_execute_after_restart_uses_the_task_workspace() {
    // The host root and the task workspace are different projects. Before the
    // fix, the in-memory map was empty after a restart and `task_execute` fell
    // back to the host root: the mission would run in the wrong project.
    let host_root = tempfile::tempdir().unwrap();
    write_policy(host_root.path());
    write_scripted_profile(host_root.path());
    let task_root = tempfile::tempdir().unwrap();
    write_fixture(task_root.path());

    let pipe = unique_pipe("a01");
    let host = spawn_host(&pipe, host_root.path(), None);
    let mut client = connect(&pipe);
    let task = client
        .create_task(
            "new",
            Some(&task_root.path().display().to_string()),
            "P02-A01-CREATE",
        )
        .expect("create the task in its own workspace");
    assert_eq!(task.state, "CREATED");
    drop(client);
    drop(host);

    // Restart: only durable state survives.
    let pipe = unique_pipe("a01-restart");
    let host = spawn_host(&pipe, host_root.path(), None);
    let mut client = connect(&pipe);
    let accepted = client
        .execute_task(
            &task.session_id,
            "Fix the failing check",
            None,
            "P02-A01-EXECUTE",
        )
        .expect("execute the durable task");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    let terminal = wait_state(&mut client, &operation_id, &["COMPLETED", "FAILED"]);
    assert!(
        is_terminal(&terminal.state),
        "unexpected terminal state: {terminal:?}"
    );

    // The mission ran the real file tools inside the task workspace.
    assert_eq!(
        std::fs::read_to_string(task_root.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the restart must not lose the task workspace"
    );
    assert!(
        !host_root.path().join("bug.txt").exists(),
        "the host root must never be used as a fallback workspace"
    );
    let delivery = terminal.result.expect("a terminal delivery is committed");
    let files = delivery["patch"]["files"]
        .as_array()
        .expect("the delivery carries a patch");
    assert!(
        files.iter().any(|file| file["path"] == "bug.txt"),
        "the patch names the task workspace file: {delivery}"
    );

    drop(client);
    drop(host);
}

// ---------------------------------------------------------------------------
// P02-A02 — unresolvable workspace is rejected, never falls back
// ---------------------------------------------------------------------------

#[test]
fn p02_a02_unresolved_workspace_is_rejected_not_host_fallback() {
    let host_root = tempfile::tempdir().unwrap();
    write_policy(host_root.path());
    let task_root = tempfile::tempdir().unwrap();
    let task_root_path = task_root.path().to_path_buf();

    let runtime = open_runtime(host_root.path(), "g04-fix-bug");
    let created = {
        let control = RuntimeControl::new(Arc::clone(&runtime), host_root.path().to_path_buf(), 1);
        let server = Arc::new(ControlServer::new(control));
        let mut client = ControlClient::new(LoopbackTransport::new(server));
        client
            .create_task(
                "new",
                Some(&task_root_path.display().to_string()),
                "P02-A02-CREATE",
            )
            .expect("create the task")
    };
    assert_eq!(created.state, "CREATED");

    // Simulate a restart: the task workspace is gone (deleted, renamed, or on a
    // volume that is no longer mounted). Durable state still names it.
    let runtime = Arc::try_unwrap(runtime).expect("no other runtime owner");
    runtime.shutdown().expect("runtime shuts down");
    std::fs::remove_dir_all(&task_root_path).unwrap();
    assert!(!task_root_path.exists());

    let runtime = open_runtime(host_root.path(), "g04-fix-bug");
    let control = RuntimeControl::new(Arc::clone(&runtime), host_root.path().to_path_buf(), 2);
    let server = Arc::new(ControlServer::new(control));
    let mut client = ControlClient::new(LoopbackTransport::new(server));
    let error = client
        .execute_task(
            &created.session_id,
            "Fix the failing check",
            None,
            "P02-A02-EXECUTE",
        )
        .expect_err("an unresolvable workspace must be rejected");
    match error {
        ControlClientError::Rejected(runtime_error) => assert_eq!(
            runtime_error.code,
            ErrorCode::WorkspaceUnresolved,
            "{runtime_error:?}"
        ),
        other => panic!("expected a typed rejection, got {other}"),
    }

    // No work was accepted for the task, and the host root was not touched.
    let task = client.get_task(&created.session_id).unwrap();
    assert_eq!(task.state, "CREATED");
    assert_eq!(task.turns, 0);
    assert_eq!(client.list_tasks(true).unwrap().len(), 1);
    assert!(!host_root.path().join("bug.txt").exists());
}

// ---------------------------------------------------------------------------
// P02-A03 — denied verification is not executed and names POLICY_DENIED
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p02_a03_denied_verification_is_not_executed_and_names_policy_denied() {
    let workspace = tempfile::tempdir().unwrap();
    write_fixture(workspace.path());
    // Deterministic denial independent of the host sandbox: the policy denies
    // the `exec` tool, so the required verification command can never run.
    write_policy_with(
        workspace.path(),
        r#"
[[rules]]
rule_id = "deny.exec.verification"
decision = "DENY"
tool_id = "exec"
reason = "verification commands are denied by the P02 acceptance policy"
"#,
    );
    write_scripted_profile(workspace.path());

    let pipe = unique_pipe("a03");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let accepted = client
        .mission_submit(
            None,
            "Fix the failing check",
            Some(("cmd", &["/C", "check.cmd"][..])),
            "P02-A03-MISSION",
        )
        .expect("accept the mission");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    let terminal = wait_state(&mut client, &operation_id, &["COMPLETED", "FAILED"]);
    assert_eq!(
        terminal.state, "FAILED",
        "a check that never executed cannot verify the task: {terminal:?}"
    );

    // The real mutation happened; the verification was denied, and the denial
    // is reported as a non-executed check with its typed cause.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
    let delivery = terminal
        .result
        .expect("the failed execution still carries evidence");
    let checks = delivery["verification"]["checks"]
        .as_array()
        .expect("bounded verification checks");
    assert!(!checks.is_empty(), "{delivery}");
    let check = &checks[0];
    assert_eq!(
        check["executed"], false,
        "a denied check must not be reported as executed: {check}"
    );
    assert_eq!(check["passed"], false);
    let detail = check["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("POLICY_DENIED"),
        "the typed denial must be preserved: {detail}"
    );
    assert!(
        !detail.contains("exited None"),
        "the empty-exit placeholder must never appear: {detail}"
    );

    drop(client);
    drop(host);
}

// ---------------------------------------------------------------------------
// P02-A04 — crash between verifier and terminal commit resumes in place
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p02_a04_crash_after_verifier_resumes_in_the_same_workspace() {
    let host_root = tempfile::tempdir().unwrap();
    write_policy(host_root.path());
    write_scripted_profile(host_root.path());
    let task_root = tempfile::tempdir().unwrap();
    write_fixture(task_root.path());

    let pipe = unique_pipe("a04");
    let mut host = spawn_host(
        &pipe,
        host_root.path(),
        Some("after_verify_before_terminal"),
    );
    let mut client = connect(&pipe);
    let task = client
        .create_task(
            "new",
            Some(&task_root.path().display().to_string()),
            "P02-A04-CREATE",
        )
        .expect("create the task");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    client
        .execute_task(&task.session_id, goal, verify, "P02-A04-EXECUTE")
        .expect("acceptance ACK precedes the asynchronous worker crash");
    host.wait_for_exit(Duration::from_secs(30));
    drop(client);
    drop(host);
    assert_eq!(
        std::fs::read_to_string(task_root.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the external effect happened before the crash"
    );

    // Restart: the crashed worker's execution is classified, never replayed.
    let pipe = unique_pipe("a04-restart");
    let host = spawn_host(&pipe, host_root.path(), None);
    let mut client = connect(&pipe);
    let retry = client
        .execute_task(&task.session_id, goal, verify, "P02-A04-EXECUTE")
        .expect("retry returns the accepted identity");
    let operation_id = retry["operation_id"].as_str().unwrap().to_string();
    let quarantined = wait_state(&mut client, &operation_id, &["NEEDS_RECONCILIATION"]);
    assert_eq!(
        quarantined.claim_generation, 1,
        "the crashed worker's generation is unchanged"
    );

    let decision = client
        .reconcile_execution(&operation_id, "P02-A04-RECONCILE")
        .expect("reconcile from durable evidence");
    assert_eq!(decision.decision, "resolved", "{decision:?}");
    assert_eq!(decision.state, "COMPLETED", "{decision:?}");
    let delivery = decision
        .execution
        .result
        .as_ref()
        .expect("resolved execution carries a reconstructed delivery");
    assert_eq!(delivery["reconstructed"], true);
    assert_eq!(delivery["verification_evidence"], true);
    assert_eq!(
        decision.execution.claim_generation, 1,
        "reconciliation never claims or re-runs the workspace"
    );

    // The same workspace and the same turn were used; the task ran once and the
    // host root was never touched.
    assert_eq!(
        client.get_task(&task.session_id).unwrap().turns,
        1,
        "the same turn is projected, not re-executed"
    );
    assert_eq!(
        std::fs::read_to_string(task_root.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "no duplicate external effect after the crash"
    );
    assert!(!host_root.path().join("bug.txt").exists());

    drop(client);
    drop(host);
}
