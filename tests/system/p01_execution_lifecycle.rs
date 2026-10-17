//! P01 — durable execution lifecycle acceptance.
//!
//! Crash windows are forced with the repository's deterministic fault points
//! (`WIND_FAULT_POINT`), which are inert unless a test harness sets them. The
//! scripted provider is the controlled external boundary; every process, pipe,
//! SQLite transaction, tool pipeline, verifier and reconciliation path is the
//! production one.
//!
//! Acceptance IDs (plan §5):
//! * A02 duplicate acceptance and payload conflict over the real pipe;
//! * A03 crash before acceptance commit leaves no accepted task;
//! * A04 crash after commit before ACK returns the same execution on retry;
//! * A05 crash after a tool effect before receipt quarantines, no blind replay;
//! * A06 crash after verification resolves from durable evidence, no re-run;
//! * A07 takeover after a crash before any effect; stale generation fenced;
//! * A08 cancel acknowledgement, effect-stop state, single terminal result;
//! * A09 long task with a second client and a reconnecting projector;
//! * A10 verifier failure delivers cause/evidence; session lifecycle separate.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{ErrorCode, PrincipalId, SessionId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlProjection, PipeOptions, PipeTransport,
};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// Harness helpers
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
    options.principal_id = Some(PrincipalId::new("prn_p01").unwrap());
    let clock: Arc<dyn wind_runtime::Clock> = Arc::new(FakeClock::at_epoch());
    options.clock = Some(clock);
    let ids: Arc<dyn wind_runtime::IdSource> = Arc::new(DeterministicIds::new());
    options.id_source = Some(ids);
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}

/// A workspace with the deterministic bug fixture, the tool policy and a
/// scripted provider scenario.
fn write_workspace(root: &Path, scenario: &str) {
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
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = false
"#,
    )
    .unwrap();
    std::fs::write(
        config.join("providers.toml"),
        format!(
            r#"config_version = 1
default_instance = "scripted-main"
[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "{scenario}"
"#
        ),
    )
    .unwrap();
}

fn channel(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "p01-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

fn connect(name: &str) -> ControlClient<PipeTransport> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(
            name,
            PipeOptions::default().with_client_timeout(Duration::from_secs(3)),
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
        // Keep process diagnostics attached to the acceptance log. A crash or
        // timeout must be diagnosable without reproducing it interactively.
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Some(fault) = fault {
        command.env("WIND_FAULT_POINT", fault);
    }
    HostGuard(
        command
            .spawn()
            .expect("spawn production wind-host executable"),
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
            .expect("poll durable execution");
        if wanted.contains(&view.state.as_str()) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "execution never reached {wanted:?}: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_terminal(
    client: &mut ControlClient<PipeTransport>,
    operation_id: &str,
) -> wind_runtime::CodingExecutionView {
    wait_state(
        client,
        operation_id,
        &["COMPLETED", "FAILED", "CANCELLED", "NEEDS_RECONCILIATION"],
    )
}

fn stop_host(host: HostGuard) {
    drop(host);
}

// ---------------------------------------------------------------------------
// P01-A01 — production pipe -> coding tools -> verifier -> durable delivery
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a01_process_coding_delivery_is_durable() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");
    let pipe = channel("a01");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A01-CREATE",
        )
        .expect("create session through the production pipe");
    let accepted = client
        .execute_task(
            &session.session_id,
            "Fix the failing check",
            Some(("git", &["status"][..])),
            "P01-A01-EXECUTE",
        )
        .expect("durably accept coding execution");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    let completed = wait_state(&mut client, &operation_id, &["COMPLETED"]);
    let delivery = completed
        .result
        .as_ref()
        .expect("terminal delivery is durable");
    assert_eq!(delivery["state"], "COMPLETED");
    assert_eq!(delivery["verification"]["state"], "PASSED", "{delivery}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the real tool changed the project"
    );
    drop(client);
    stop_host(host);

    // Reopen the production store rather than trusting the worker response.
    let runtime = open_runtime(workspace.path(), "g04-fix-bug");
    let durable = runtime
        .agents
        .coding_execution(&operation_id)
        .unwrap()
        .expect("delivery can be read back from SQLite after host shutdown");
    assert_eq!(durable.state, "COMPLETED");
    assert_eq!(durable.turn_id, completed.turn_id);
    assert_eq!(durable.result, completed.result);
}

// ---------------------------------------------------------------------------
// P01-A02 — duplicate acceptance and payload conflict over the real pipe
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a02_process_duplicate_acceptance_and_payload_conflict() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");
    let pipe = channel("a02");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client_a = connect(&pipe);
    let mut client_b = connect(&pipe);

    let session = client_a
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A02-CREATE",
        )
        .expect("create session");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    let first = client_a
        .execute_task(&session.session_id, goal, verify, "P01-A02-KEY")
        .expect("first acceptance");
    let replay = client_b
        .execute_task(&session.session_id, goal, verify, "P01-A02-KEY")
        .expect("concurrent same-key acceptance");
    assert_eq!(first["operation_id"], replay["operation_id"]);
    assert_eq!(first["turn_id"], replay["turn_id"]);

    let conflict = client_b.execute_task(
        &session.session_id,
        "A different goal with the same key",
        verify,
        "P01-A02-KEY",
    );
    match conflict {
        Err(wind_runtime::control::ControlClientError::Rejected(error)) => {
            assert_eq!(error.code, ErrorCode::IdempotencyPayloadMismatch);
        }
        other => panic!("expected a typed payload conflict, got {other:?}"),
    }

    let operation_id = first["operation_id"].as_str().unwrap().to_string();
    let terminal = wait_terminal(&mut client_a, &operation_id);
    assert_eq!(terminal.state, "COMPLETED", "{terminal:?}");
    assert_eq!(
        client_b.get_task(&session.session_id).unwrap().turns,
        1,
        "one logical submission creates one turn"
    );

    drop(client_a);
    drop(client_b);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A03 — crash before acceptance commit leaves no accepted task
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a03_crash_before_acceptance_commit_leaves_no_accepted_task() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a03-1");
    let host = spawn_host(&pipe, workspace.path(), Some("before_accept_commit"));
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A03-CREATE",
        )
        .expect("create session before the crash window");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    let crashed = client.execute_task(&session.session_id, goal, verify, "P01-A03-KEY");
    assert!(
        crashed.is_err(),
        "the host aborts before acceptance commits: {crashed:?}"
    );
    drop(client);
    stop_host(host);

    let pipe = channel("a03-2");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let recovered = client
        .get_task(&session.session_id)
        .expect("the pre-crash session is durable");
    assert_eq!(
        recovered.turns, 0,
        "no turn or accepted execution may exist before the commit"
    );

    // A retry with the same key is safe and runs exactly once.
    let accepted = client
        .execute_task(&session.session_id, goal, verify, "P01-A03-KEY")
        .expect("safe retry after the aborted window");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    let terminal = wait_terminal(&mut client, &operation_id);
    assert_eq!(terminal.state, "COMPLETED", "{terminal:?}");
    assert_eq!(terminal.claim_generation, 1);
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    drop(client);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A04 — crash after commit before ACK returns the same execution
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a04_crash_after_acceptance_commit_returns_same_execution() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a04-1");
    let host = spawn_host(&pipe, workspace.path(), Some("after_accept_commit"));
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A04-CREATE",
        )
        .expect("create session");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    let crashed = client.execute_task(&session.session_id, goal, verify, "P01-A04-KEY");
    assert!(
        crashed.is_err(),
        "the host aborts after the commit but before the ACK: {crashed:?}"
    );
    drop(client);
    stop_host(host);

    let pipe = channel("a04-2");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let retry = client
        .execute_task(&session.session_id, goal, verify, "P01-A04-KEY")
        .expect("idempotent retry returns the committed acceptance");
    let operation_id = retry["operation_id"].as_str().unwrap().to_string();
    let turn_id = retry["turn_id"].as_str().unwrap().to_string();
    let terminal = wait_terminal(&mut client, &operation_id);
    assert_eq!(terminal.state, "COMPLETED", "{terminal:?}");
    assert_eq!(terminal.turn_id, turn_id);
    assert_eq!(
        terminal.claim_generation, 1,
        "exactly one recovery worker claimed the committed execution"
    );
    assert_eq!(
        client.get_task(&session.session_id).unwrap().turns,
        1,
        "no second turn was created"
    );

    drop(client);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A05 — crash after a tool effect before receipt: no blind replay
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a05_crash_after_tool_effect_quarantines_without_replay() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a05-1");
    let mut host = spawn_host(&pipe, workspace.path(), Some("after_tool_effect"));
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A05-CREATE",
        )
        .expect("create session");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    let accepted = client
        .execute_task(&session.session_id, goal, verify, "P01-A05-KEY")
        .expect("acceptance ACK precedes the asynchronous worker crash");
    assert_eq!(accepted["execution_state"], "QUEUED");
    host.wait_for_exit(Duration::from_secs(30));
    drop(client);
    stop_host(host);
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the external effect happened before the crash"
    );

    let pipe = channel("a05-2");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let retry = client
        .execute_task(&session.session_id, goal, verify, "P01-A05-KEY")
        .expect("retry returns the accepted identity");
    let operation_id = retry["operation_id"].as_str().unwrap().to_string();
    let quarantined = wait_state(&mut client, &operation_id, &["NEEDS_RECONCILIATION"]);
    assert_eq!(quarantined.claim_generation, 1);
    let events = client
        .subscribe(&session.session_id, 0, Some(100), None)
        .expect("read recovery events");
    assert!(
        events
            .events
            .iter()
            .any(|event| event.event.kind.as_str() == "control.execution.recovery_quarantined"),
        "recovery must leave a durable quarantine event"
    );

    let decision = client
        .reconcile_execution(&operation_id, "P01-A05-RECONCILE")
        .expect("reconcile the quarantined execution");
    assert_eq!(
        decision.decision, "needs_attention",
        "an unresolved effect keeps the execution for a human: {decision:?}"
    );
    assert_eq!(decision.state, "NEEDS_RECONCILIATION");
    assert!(
        decision
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("unresolved external effect"),
        "unexpected reason: {decision:?}"
    );

    // No worker replays the ambiguous effect.
    std::thread::sleep(Duration::from_millis(500));
    let after = client.get_execution(&operation_id).unwrap();
    assert_eq!(after.state, "NEEDS_RECONCILIATION");
    assert_eq!(after.claim_generation, 1, "no second claim was made");
    assert_eq!(
        client.get_task(&session.session_id).unwrap().turns,
        1,
        "no new turn was created"
    );

    drop(client);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A06 — crash after verification resolves from evidence, verifier not re-run
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a06_crash_after_verifier_resolves_from_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a06-1");
    let mut host = spawn_host(
        &pipe,
        workspace.path(),
        Some("after_verify_before_terminal"),
    );
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A06-CREATE",
        )
        .expect("create session");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    client
        .execute_task(&session.session_id, goal, verify, "P01-A06-KEY")
        .expect("acceptance ACK precedes the asynchronous worker crash");
    host.wait_for_exit(Duration::from_secs(30));
    drop(client);
    stop_host(host);

    let pipe = channel("a06-2");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let retry = client
        .execute_task(&session.session_id, goal, verify, "P01-A06-KEY")
        .expect("retry returns the accepted identity");
    let operation_id = retry["operation_id"].as_str().unwrap().to_string();
    let quarantined = wait_state(&mut client, &operation_id, &["NEEDS_RECONCILIATION"]);
    assert_eq!(
        quarantined.claim_generation, 1,
        "the crashed worker's generation is unchanged"
    );

    let decision = client
        .reconcile_execution(&operation_id, "P01-A06-RECONCILE")
        .expect("reconcile from durable evidence");
    assert_eq!(decision.decision, "resolved", "{decision:?}");
    assert_eq!(decision.state, "COMPLETED");
    let delivery = decision
        .execution
        .result
        .as_ref()
        .expect("resolved execution carries a reconstructed delivery");
    assert_eq!(delivery["reconstructed"], true);
    assert_eq!(delivery["verification_evidence"], true);
    assert_eq!(delivery["verification"]["state"], "PASSED", "{delivery}");
    assert_eq!(
        decision.execution.claim_generation, 1,
        "reconciliation never claims or re-runs the verifier"
    );
    assert_eq!(
        client.get_task(&session.session_id).unwrap().turns,
        1,
        "the same turn is projected, not re-executed"
    );

    drop(client);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A07 — takeover after a crash before any effect; stale generation fenced
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a07_takeover_requeues_and_fences_the_stale_generation() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a07-1");
    let mut host = spawn_host(&pipe, workspace.path(), Some("after_model_request"));
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A07-CREATE",
        )
        .expect("create session");
    let goal = "Fix the failing check";
    let verify = Some(("git", &["status"][..]));
    client
        .execute_task(&session.session_id, goal, verify, "P01-A07-KEY")
        .expect("acceptance ACK precedes the asynchronous worker crash");
    host.wait_for_exit(Duration::from_secs(30));
    drop(client);
    stop_host(host);

    let pipe = channel("a07-2");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let retry = client
        .execute_task(&session.session_id, goal, verify, "P01-A07-KEY")
        .expect("retry returns the accepted identity");
    let operation_id = retry["operation_id"].as_str().unwrap().to_string();
    let quarantined = wait_state(&mut client, &operation_id, &["NEEDS_RECONCILIATION"]);
    assert_eq!(quarantined.claim_generation, 1);

    let decision = client
        .reconcile_execution(&operation_id, "P01-A07-RECONCILE")
        .expect("reconcile the quarantined execution");
    assert_eq!(
        decision.decision, "requeued",
        "a crash before any effect queues the same turn for a new worker: {decision:?}"
    );

    let terminal = wait_terminal(&mut client, &operation_id);
    assert_eq!(terminal.state, "COMPLETED", "{terminal:?}");
    assert_eq!(
        terminal.claim_generation, 2,
        "the takeover claimed a new generation"
    );
    assert_eq!(terminal.turn_id, quarantined.turn_id);
    assert_eq!(
        client.get_task(&session.session_id).unwrap().turns,
        1,
        "the takeover resumed the accepted turn, it did not create one"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    drop(client);
    stop_host(host);

    // The late generation-1 terminal write is refused on the real database.
    let runtime = open_runtime(workspace.path(), "g04-fix-bug");
    let stale = runtime
        .agents
        .finish_coding_execution(
            &operation_id,
            1,
            "FAILED",
            None,
            Some("stale worker returned".to_string()),
        )
        .expect("fenced write is a normal outcome, not an error");
    assert!(
        !stale,
        "a stale generation must never overwrite the newer result"
    );
    let durable = runtime
        .agents
        .coding_execution(&operation_id)
        .unwrap()
        .expect("execution row survives");
    assert_eq!(durable.state, "COMPLETED");
    assert_eq!(durable.claim_generation, 2);
}

// ---------------------------------------------------------------------------
// P01-A08 — cancel acknowledgement and a single terminal result
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a08_process_cancel_ack_is_a_request_and_one_terminal_wins() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-cancel-process");

    let pipe = channel("a08");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client_a = connect(&pipe);
    let mut client_b = connect(&pipe);
    let session = client_a
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A08-CREATE",
        )
        .expect("create session");
    let accepted = client_a
        .execute_task(
            &session.session_id,
            "Run the long process",
            None,
            "P01-A08-EXECUTE",
        )
        .expect("accept the long execution");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    wait_state(&mut client_b, &operation_id, &["RUNNING"]);

    let ack = client_b
        .cancel_execution(&operation_id, Some("operator drill"), "P01-A08-CANCEL")
        .expect("durable cancel request");
    assert_eq!(
        ack.state, "CANCEL_REQUESTED",
        "the ACK records a request, not a stop: {ack:?}"
    );
    assert!(ack.cancel_requested);
    assert_eq!(
        ack.effect_state, "STOPPING",
        "the ACK never claims the effect stopped"
    );

    let terminal = wait_terminal(&mut client_b, &operation_id);
    assert_eq!(terminal.state, "CANCELLED", "{terminal:?}");
    assert_eq!(
        terminal.effect_state, "STOPPED",
        "only the worker's terminal write proves the stop"
    );
    assert_eq!(terminal.claim_generation, 1);

    // No contradictory terminal result appears later.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        client_b.get_execution(&operation_id).unwrap().state,
        "CANCELLED"
    );

    // Completion that already won cannot be cancelled afterwards.
    let done_session = client_a
        .create_task(
            "existing",
            Some(&workspace.path().display().to_string()),
            "P01-A08-DONE-CREATE",
        )
        .expect("create completed session");
    let done = client_a
        .execute_task(
            &done_session.session_id,
            "Fix the failing check",
            Some(("git", &["status"][..])),
            "P01-A08-DONE-EXECUTE",
        )
        .expect("accept a normal execution");
    let done_id = done["operation_id"].as_str().unwrap().to_string();
    let completed = wait_state(&mut client_a, &done_id, &["COMPLETED"]);
    let late = client_b
        .cancel_execution(&done_id, Some("too late"), "P01-A08-LATE-CANCEL")
        .expect("cancelling a terminal execution is a read");
    assert_eq!(late.state, completed.state);
    assert!(!late.cancel_requested);
    assert_eq!(
        client_a.get_execution(&done_id).unwrap().state,
        "COMPLETED",
        "a terminal result is immutable"
    );

    drop(client_a);
    drop(client_b);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A08 (contract) — cancel-vs-complete barrier produces one terminal
// ---------------------------------------------------------------------------

#[test]
fn p01_a08_contract_cancel_vs_complete_single_terminal() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "text-basic");
    let runtime = open_runtime(dir.path(), "text-basic");
    let receipt = runtime
        .sessions
        .create_for_workspace(dir.path(), "new", Some("P01-A08C-CREATE"))
        .unwrap();
    let session = SessionId::new(
        receipt.result.as_ref().unwrap()["session_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    runtime
        .sessions
        .start(&session, Some("P01-A08C-START"))
        .unwrap();

    let accepted = runtime
        .agents
        .accept_coding_execution(&session, "goal", dir.path(), None, "P01-A08C-EXEC")
        .unwrap();
    let claim = runtime
        .agents
        .claim_coding_execution(&accepted.operation_id, "worker-a", 60)
        .unwrap()
        .expect("one worker claims");

    let ack = runtime
        .agents
        .cancel_coding_execution(&accepted.operation_id, Some("barrier"))
        .unwrap();
    assert!(ack.signal_required);
    assert_eq!(ack.execution.state, "CANCEL_REQUESTED");
    assert_eq!(ack.execution.effect_state, "STOPPING");

    // The worker wins the terminal race with the completion it already
    // achieved; the cancel request cannot rewrite a terminal result.
    assert!(runtime
        .agents
        .finish_coding_execution(
            &accepted.operation_id,
            claim.generation,
            "COMPLETED",
            Some(serde_json::json!({"state": "COMPLETED"})),
            None,
        )
        .unwrap());
    assert!(
        !runtime
            .agents
            .finish_coding_execution(
                &accepted.operation_id,
                claim.generation,
                "CANCELLED",
                None,
                None,
            )
            .unwrap(),
        "a second terminal write must be refused"
    );
    let view = runtime
        .agents
        .coding_execution(&accepted.operation_id)
        .unwrap()
        .unwrap();
    assert_eq!(view.state, "COMPLETED");
    assert_eq!(view.effect_state, "COMPLETED");
}

// ---------------------------------------------------------------------------
// P01-A09 — long task, second client, reconnecting projector
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a09_long_task_multiclient_snapshot_and_tail() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-cancel-process");

    let pipe = channel("a09");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client_a = connect(&pipe);
    let mut client_b = connect(&pipe);
    let mut client_c = connect(&pipe);

    let session = client_a
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A09-CREATE",
        )
        .expect("create session");
    let accepted = client_a
        .execute_task(
            &session.session_id,
            "Run the long process",
            None,
            "P01-A09-EXECUTE",
        )
        .expect("accept the long execution");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    wait_state(&mut client_b, &operation_id, &["RUNNING"]);

    // Client C snapshots before the competing cancellation transition.
    let snapshot = client_c.snapshot(&session.session_id).unwrap();
    let mut projection =
        ControlProjection::from_snapshot(&snapshot.watermark, Some(snapshot.task.clone()));

    // Cancel immediately so the deliberately long process cannot win while
    // extra read probes run. The ACK itself proves client B stays responsive.
    let started = Instant::now();
    client_b
        .cancel_execution(&operation_id, Some("stop the long task"), "P01-A09-CANCEL")
        .expect("cancel the long task");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "second client answered outside the SLO"
    );
    let health = client_b
        .health()
        .expect("health while cancellation is in flight");
    assert!(health.pid > 0);
    let terminal = wait_state(&mut client_b, &operation_id, &["CANCELLED"]);
    assert_eq!(terminal.effect_state, "STOPPED");

    // Client C reconnects from its pre-cancel watermark and applies the tail.
    let tail = client_c
        .subscribe(&session.session_id, projection.watermark(), Some(100), None)
        .unwrap();
    let applied = projection
        .apply(&tail)
        .expect("reconnect applies the tail without loss or duplication");
    assert!(
        applied.accepted >= 2,
        "cancel request and terminal result are durable events: {applied:?}"
    );
    let kinds: Vec<&str> = tail
        .events
        .iter()
        .map(|event| event.event.kind.as_str())
        .collect();
    assert!(
        kinds.contains(&"control.execution.cancel_requested"),
        "{kinds:?}"
    );
    assert!(kinds.contains(&"control.execution.finished"), "{kinds:?}");
    let durable = client_c.get_execution(&operation_id).unwrap();
    assert_eq!(durable.state, terminal.state);
    assert_eq!(durable.turn_id, terminal.turn_id);

    drop(client_a);
    drop(client_b);
    drop(client_c);
    stop_host(host);
}

// ---------------------------------------------------------------------------
// P01-A10 — verifier failure delivers cause/evidence; session stays ACTIVE
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p01_a10_verifier_failure_delivers_cause_and_session_survives() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-fix-bug");

    let pipe = channel("a10");
    let host = spawn_host(&pipe, workspace.path(), None);
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "P01-A10-CREATE",
        )
        .expect("create session");
    let accepted = client
        .execute_task(
            &session.session_id,
            "Fix the file but require a failing verifier",
            Some(("cargo", &["test"][..])),
            "P01-A10-FAIL-VERIFY",
        )
        .expect("accept the failing-verifier execution");
    let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
    let failed = wait_state(&mut client, &operation_id, &["FAILED"]);
    let delivery = failed
        .result
        .as_ref()
        .expect("a failed execution still carries its cause");
    assert_eq!(delivery["state"], "FAILED");
    assert!(
        !delivery["failure"].as_str().unwrap_or("").is_empty(),
        "the failure reason is durable: {delivery}"
    );
    let verification = &delivery["verification"];
    assert!(
        !verification.is_null(),
        "the verifier evidence is durable: {delivery}"
    );
    assert_eq!(verification["state"], "FAILED", "{verification}");
    let checks = verification["checks"].as_array().expect("bounded checks");
    assert!(!checks.is_empty());
    assert_eq!(checks[0]["executed"], true);
    assert_eq!(checks[0]["passed"], false);

    // The session lifecycle is independent: it stays ACTIVE and accepts a new
    // execution that verifies.
    let task = client.get_task(&session.session_id).unwrap();
    assert_eq!(task.session_state, "ACTIVE");
    let next = client
        .execute_task(
            &session.session_id,
            "Fix the failing check",
            Some(("git", &["status"][..])),
            "P01-A10-NEXT",
        )
        .expect("the session accepts a new turn");
    let next_id = next["operation_id"].as_str().unwrap().to_string();
    let completed = wait_state(&mut client, &next_id, &["COMPLETED"]);
    assert_eq!(completed.state, "COMPLETED");

    drop(client);
    stop_host(host);
}
