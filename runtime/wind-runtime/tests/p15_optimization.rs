//! P15 optimization acceptance: duplicate-call suppression, loop detection,
//! tool-economy digest and cached verification, driven through the real
//! runtime with the deterministic scripted provider.
//!
//! Correctness rules are unchanged: a turn still only completes after the
//! deterministic verification passes, and a loop still ends in FAILED.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use wind_adapters::persistence::{
    ModelToolCallRepository, ToolOperationRepository, TurnRepository, VerificationRunRepository,
    WorkingSetRepository,
};
use wind_agent::TurnState;
use wind_kernel::PrincipalId;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_platform::database::{ConnectionSettings, ReadPool, StoragePaths};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

#[derive(Default)]
struct Collect {
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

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

fn open(workspace: &Path, scenario: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p15").unwrap());
    WindRuntime::open(options).expect("runtime opens")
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

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), "bug.txt".to_string()],
    ))
}

fn verify_fail() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:missing".to_string(), "bug.txt".to_string()],
    ))
}

fn read_pool(root: &Path) -> ReadPool {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    ReadPool::new(
        paths.database_path(),
        ConnectionSettings {
            durability: wind_platform::database::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

fn turn_events(runtime: &WindRuntime, session: &SessionId, kind: &str) -> usize {
    runtime
        .sessions
        .history(session, 0, 1_000)
        .expect("history readable")
        .iter()
        .filter(|event| event.kind.as_str() == kind)
        .count()
}

fn transcript(runtime: &WindRuntime, session: &SessionId) -> String {
    runtime
        .agents
        .session_messages(session, 200)
        .expect("messages readable")
        .iter()
        .map(|message| message.blocks_json.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// P15.1: the identical read-only call is not executed twice; the model gets a
/// structured duplicate result and the turn still completes on verification.
#[test]
fn duplicate_read_is_suppressed_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p15-duplicate-read");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Completed { .. }),
        "turn should complete: {:?}",
        outcome.report.outcome
    );
    assert_eq!(
        outcome.report.duplicate_calls, 1,
        "exactly one read must be suppressed as a duplicate"
    );
    let turn_id = outcome.turn_id.clone();
    let operations = read_pool(dir.path())
        .with_connection(move |conn| ToolOperationRepository.list_by_turn(conn, &turn_id))
        .unwrap();
    let reads = operations
        .iter()
        .filter(|operation| operation.tool_id == "read_file")
        .count();
    assert_eq!(reads, 1, "the duplicate read must not create an operation");
    let turn_id = outcome.turn_id.clone();
    let proposed = read_pool(dir.path())
        .with_connection(move |conn| ModelToolCallRepository.list_by_turn(conn, &turn_id))
        .unwrap();
    assert_eq!(proposed.len(), 3, "two reads and one write were proposed");
    let messages = transcript(&runtime, &session);
    assert!(
        messages.contains("duplicate call suppressed"),
        "the model must see why nothing was re-executed"
    );
    assert!(
        !messages.contains("Runtime tool state"),
        "the P15 tool-economy digest injection is removed at P19"
    );
    // P19.3: the same state is durable working-set state now.
    let turn_id = outcome.turn_id.clone();
    let row = read_pool(dir.path())
        .with_connection(move |conn| WorkingSetRepository.get(conn, &turn_id))
        .unwrap()
        .expect("the working set is persisted for the turn");
    assert!(row.payload.contains("\"path\":\"bug.txt\""));
    assert!(row.payload.contains("written ok"));
    assert!(row.payload.contains("\"hash\":\""));
    assert!(row.effect_revision >= 1);
}

/// P15.2: an identical read repeated forever fails fast with a specific loop
/// reason instead of burning the whole model-call budget.
#[test]
fn repeated_identical_read_fails_fast_as_a_loop() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p15-loop-read");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => assert!(
            reason.contains("loop detected"),
            "expected a loop reason, got: {reason}"
        ),
        other => panic!("a repeating read must fail as a loop: {other:?}"),
    }
    assert!(
        outcome.report.model_calls <= 4,
        "the loop must be detected long before the model budget: {} calls",
        outcome.report.model_calls
    );
    assert!(
        outcome.report.loop_signals >= 2,
        "nudge and final detection are both observed"
    );
    assert_eq!(
        turn_events(&runtime, &session, "turn.completed"),
        0,
        "a looped turn must never emit turn.completed"
    );
}

/// P15.2: the first detection nudges the model; a model that changes strategy
/// still completes the task with deterministic verification.
#[test]
fn loop_nudge_lets_the_model_recover() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p15-loop-recovered");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Completed { .. }),
        "nudged turn should complete: {:?}",
        outcome.report.outcome
    );
    assert!(outcome.report.loop_signals >= 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
    assert!(
        transcript(&runtime, &session).contains("Loop detected"),
        "the nudge must be visible to the model"
    );
}

/// P15.2: read -> failing command -> read -> failing command is a cycle even
/// though no step repeats twice in a row.
#[test]
fn alternating_cycle_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p15-alternating-loop");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => assert!(
            reason.contains("loop detected"),
            "expected a loop reason, got: {reason}"
        ),
        other => panic!("an alternating cycle must fail as a loop: {other:?}"),
    }
    assert!(
        outcome.report.model_calls <= 6,
        "cycle detection must fire before the budget: {} calls",
        outcome.report.model_calls
    );
    assert!(
        outcome.report.tool_calls >= 4,
        "all proposed calls are counted even when suppressed: {}",
        outcome.report.tool_calls
    );
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(dir.path())
        .with_connection(move |conn| TurnRepository.get(conn, &turn_id))
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Failed);
}

/// P15.3: a repeated failing verification with no effectful action in between
/// reuses the cached verdict; the same deterministic checks are not re-run.
#[test]
fn repeated_verification_failure_is_not_re_executed() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p15-duplicate-read");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_fail(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => assert!(
            reason.contains("verification failed"),
            "expected a verification failure reason, got: {reason}"
        ),
        other => panic!("a failing verification must not complete: {other:?}"),
    }
    let turn_id = outcome.turn_id.clone();
    let runs = read_pool(dir.path())
        .with_connection(move |conn| VerificationRunRepository.list_by_turn(conn, &turn_id))
        .unwrap();
    assert_eq!(
        runs.len(),
        1,
        "the unchanged failing verdict must be reused, not re-executed"
    );
}
