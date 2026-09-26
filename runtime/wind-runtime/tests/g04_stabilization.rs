//! G04 stabilization regression tests (post-pilot root causes).
//!
//! Covers completion semantics (empty/reasoning-only/length), invalid tool
//! call rejection, terminal-state resurrection guards, turn.completed
//! event semantics and actionable verification failure feedback.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use wind_adapters::persistence::{
    ModelToolCallRepository, ToolOperationRepository, TurnRepository,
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
    options.principal_id = Some(PrincipalId::new("prn_g04s").unwrap());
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

fn turn_events(runtime: &WindRuntime, session: &SessionId, kind: &str) -> usize {
    runtime
        .sessions
        .history(session, 0, 1_000)
        .expect("history readable")
        .iter()
        .filter(|event| event.kind.as_str() == kind)
        .count()
}

/// Read-only view of the durable state (tests assert persisted rows without
/// touching the runtime's private writer).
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

/// An empty completion (stop, no text/reasoning/tool call) is not an answer:
/// the turn must FAIL with a specific reason instead of completing silently.
#[test]
fn empty_completion_never_silently_completes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-empty-completion");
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
        CodingOutcome::Failed { reason } => {
            assert!(
                reason.contains("no usable output"),
                "expected a specific unusable-output reason, got: {reason}"
            );
        }
        other => panic!("empty completion must not complete: {other:?}"),
    }
    assert!(
        outcome.report.model_calls >= 2,
        "the runtime must nudge before failing"
    );
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(dir.path())
        .with_connection(move |conn| TurnRepository.get(conn, &turn_id))
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Failed);
    assert_eq!(
        turn_events(&runtime, &session, "turn.completed"),
        0,
        "a failed turn must never emit turn.completed"
    );
}

/// An empty round is recoverable: the nudge reaches the model and the turn
/// can still complete with real work.
#[test]
fn empty_completion_is_recovered_by_a_nudge() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-empty-then-fix");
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
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
}

/// `finish_reason=length` with no usable output is not a final answer.
#[test]
fn truncated_completion_is_not_treated_as_final_answer() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-length-then-fix");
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
        "truncated round should be recoverable: {:?}",
        outcome.report.outcome
    );
}

/// A tool call with malformed arguments is never dispatched; the model gets a
/// structured error and the ledger has no operation for it.
#[test]
fn invalid_tool_call_is_never_dispatched() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-invalid-args");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            Some((
                "cmd".to_string(),
                vec!["/C".to_string(), "exit 0".to_string()],
            )),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed { .. } | CodingOutcome::Failed { .. }
        ),
        "turn should reach a terminal outcome: {:?}",
        outcome.report.outcome
    );
    let turn_id = outcome.turn_id.clone();
    let calls = read_pool(dir.path())
        .with_connection(move |conn| ModelToolCallRepository.list_by_turn(conn, &turn_id))
        .unwrap();
    assert_eq!(calls.len(), 1, "the scripted response proposed one call");
    assert_eq!(calls[0].status, "invalid");
    let turn_id = outcome.turn_id.clone();
    let operations = read_pool(dir.path())
        .with_connection(move |conn| ToolOperationRepository.list_by_turn(conn, &turn_id))
        .unwrap();
    assert!(
        operations
            .iter()
            .all(|operation| operation.tool_id != "edit_file"),
        "an invalid tool call must not create an operation: {operations:?}"
    );
    let messages = runtime
        .agents
        .session_messages(&session, 100)
        .expect("messages readable");
    assert!(
        messages
            .iter()
            .any(|message| message.blocks_json.contains("INVALID_TOOL_ARGUMENTS")),
        "the model must receive an actionable invalid-argument error"
    );
}

/// In coding mode `turn.completed` is emitted exactly once, and only after
/// deterministic verification passed.
#[test]
fn coding_turn_emits_turn_completed_once_after_verification() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-fix-bug");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the failing check",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Completed { .. }),
        "expected COMPLETED: {:?}",
        outcome.report.outcome
    );
    assert_eq!(
        turn_events(&runtime, &session, "turn.completed"),
        1,
        "a coding turn must emit exactly one durable turn.completed"
    );
}

/// Verification failure feedback must carry the command and its output, not
/// just a terse "verification failed".
#[test]
fn verification_failure_feedback_includes_command_output() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-failed-verification");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            Some((
                "findstr".to_string(),
                vec!["/C:missing".to_string(), "bug.txt".to_string()],
            )),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Failed { .. }),
        "verification failure must fail the turn: {:?}",
        outcome.report.outcome
    );
    let messages = runtime
        .agents
        .session_messages(&session, 100)
        .expect("messages readable");
    let feedback = messages
        .iter()
        .find(|message| message.blocks_json.contains("Verification failed"));
    let feedback = feedback.unwrap_or_else(|| {
        panic!(
            "no verification feedback message: {:?}",
            messages
                .iter()
                .map(|message| (&message.role, &message.blocks_json))
                .collect::<Vec<_>>()
        )
    });
    assert!(
        feedback.blocks_json.contains("findstr"),
        "feedback must include the verifier command: {}",
        feedback.blocks_json
    );
    assert!(
        feedback.blocks_json.contains("exited"),
        "feedback must include the exit code: {}",
        feedback.blocks_json
    );
}

// --------------------------------------------------------------------------
// Phase A liveness, through the real storage: a provider error that killed the
// request before it committed anything must no longer finalize the turn.
// (`agent/wind-agent/tests/request_liveness.rs` proves the same split against a
// fake `ModelPort`; these prove the durable `StorageTurnRepository` honors it.)

/// A request that dies before producing anything is survivable. The turn must
/// not finalize, the loop must retry, and the recovery nudge must be in the
/// transcript the next request sees.
#[test]
fn an_uncommitted_provider_failure_leaves_the_turn_running_and_nudges() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    // `fail-before-token` is a connection reset before the first event, and it
    // repeats: every model call dies, which is what exercises the bound.
    let runtime = open(dir.path(), "fail-before-token");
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

    let reason = match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => reason.clone(),
        other => panic!(
            "a provider that never answers cannot complete: {other:?}; {:?}",
            outcome.report.outcome
        ),
    };
    assert!(
        reason.contains("max_request_timeouts"),
        "the bound must name itself so the operator can act: {reason}"
    );
    assert!(
        outcome.report.model_calls > 1,
        "the loop must have retried the dead request: {} calls",
        outcome.report.model_calls
    );

    // The turn ended FAILED because the *bound* was reached, not because the
    // first request died: `turn.failed` carries the bound, and every earlier
    // request failure only produced a `model.request.failed`.
    let events: Vec<String> = runtime
        .sessions
        .history(&session, 0, 1_000)
        .expect("history readable")
        .iter()
        .map(|event| event.kind.as_str().to_string())
        .collect();
    assert_eq!(
        events.iter().filter(|kind| *kind == "turn.failed").count(),
        1,
        "only the bounded stop may emit turn.failed: {events:?}"
    );
    assert!(
        events.contains(&"model.request.failed".to_string()),
        "each dead request must still be recorded: {events:?}"
    );

    let messages = runtime
        .agents
        .session_messages(&session, 100)
        .expect("messages readable");
    let nudge = messages
        .iter()
        .find(|message| {
            message
                .blocks_json
                .contains("The previous request did not complete")
        })
        .unwrap_or_else(|| {
            panic!(
                "the recovery nudge must reach the transcript: {:?}",
                messages
                    .iter()
                    .map(|message| (&message.role, &message.blocks_json))
                    .collect::<Vec<_>>()
            )
        });
    assert!(
        nudge.blocks_json.contains("failed request"),
        "the nudge must be bounded and self-describing: {}",
        nudge.blocks_json
    );
}

/// The gate that must not move: a failure after content was streamed to the
/// user cannot be hidden, so the turn still ends FAILED.
#[test]
fn a_committed_provider_failure_still_fails_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    // `interrupt-after-text` streams "Partial" and then fails: committed.
    let runtime = open(dir.path(), "interrupt-after-text");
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
        matches!(outcome.report.outcome, CodingOutcome::Failed { .. }),
        "visible content cannot be hidden: {:?}",
        outcome.report.outcome
    );
    assert_eq!(
        outcome.report.model_calls, 1,
        "a committed failure must not be retried"
    );
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(dir.path())
        .with_connection(move |conn| TurnRepository.get(conn, &turn_id))
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Failed);
    assert_eq!(
        turn_events(&runtime, &session, "turn.failed"),
        1,
        "the committed failure emits exactly one turn.failed"
    );
}
