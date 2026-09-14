//! G04 stabilization regression tests (post-pilot root causes).
//!
//! Covers completion semantics (empty/reasoning-only/length), invalid tool
//! call rejection, terminal-state resurrection guards, turn.completed
//! event semantics and actionable verification failure feedback.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use wind_domain::{PrincipalId, TurnState};
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, GatewayConsumer,
    GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings, Runtime,
    RuntimeOptions, SessionId,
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
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        loaded_files: Vec::new(),
    }
}

fn open(workspace: &Path, scenario: &str) -> Runtime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_g04s").unwrap());
    Runtime::open(options).expect("runtime opens")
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
    runtime: &Runtime,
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

fn active_session(runtime: &Runtime, workspace: &Path) -> SessionId {
    let resolved = runtime.ensure_workspace(workspace).expect("workspace");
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
        "cmd".to_string(),
        vec!["/C".to_string(), "check.cmd".to_string()],
    ))
}

fn turn_events(runtime: &Runtime, session: &SessionId, kind: &str) -> usize {
    runtime
        .session_history(session, 0, 1_000)
        .expect("history readable")
        .iter()
        .filter(|event| event.kind.as_str() == kind)
        .count()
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
    let turn = runtime
        .storage()
        .read({
            let turn_id = outcome.turn_id.clone();
            move |conn| wind_storage::TurnRepository.get(conn, &turn_id)
        })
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
    let calls = runtime
        .storage()
        .read({
            let turn_id = outcome.turn_id.clone();
            move |conn| wind_storage::ModelToolCallRepository.list_by_turn(conn, &turn_id)
        })
        .unwrap();
    assert_eq!(calls.len(), 1, "the scripted response proposed one call");
    assert_eq!(calls[0].status, "invalid");
    let operations = runtime
        .storage()
        .read({
            let turn_id = outcome.turn_id.clone();
            move |conn| wind_storage::ToolOperationRepository.list_by_turn(conn, &turn_id)
        })
        .unwrap();
    assert!(
        operations
            .iter()
            .all(|operation| operation.tool_id != "edit_file"),
        "an invalid tool call must not create an operation: {operations:?}"
    );
    let messages = runtime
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
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            Some((
                "cmd".to_string(),
                vec![
                    "/C".to_string(),
                    "echo assertion failed: expected 42 & exit /b 1".to_string(),
                ],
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
        feedback
            .blocks_json
            .contains("assertion failed: expected 42"),
        "feedback must include stdout: {}",
        feedback.blocks_json
    );
    assert!(
        feedback.blocks_json.contains("exited"),
        "feedback must include the exit code: {}",
        feedback.blocks_json
    );
}

/// A terminal turn can never be resurrected to RUNNING.
#[test]
fn terminal_turn_cannot_be_resurrected() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "text-basic");
    let session = active_session(&runtime, dir.path());
    let fixture = runtime.seed_turn_fixture(&session).expect("fixture seed");

    let storage = Arc::clone(runtime.storage());
    let turn_id = fixture.turn_id.clone();
    let started = storage
        .commit({
            let turn_id = turn_id.clone();
            move |tx| {
                wind_storage::TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn_id,
                    Some(wind_domain::TurnPhase::WaitingModel),
                    wind_domain::Timestamp::now_utc(),
                )
            }
        })
        .unwrap();
    assert!(started, "a created turn can start running");

    let cancelled = storage
        .commit({
            let turn_id = turn_id.clone();
            move |tx| {
                wind_storage::TurnRepository.finish_state(
                    tx,
                    &turn_id,
                    TurnState::Cancelled,
                    wind_domain::Timestamp::now_utc(),
                )
            }
        })
        .unwrap();
    assert!(cancelled);

    let resurrected = storage
        .commit({
            let turn_id = turn_id.clone();
            move |tx| {
                wind_storage::TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn_id,
                    Some(wind_domain::TurnPhase::WaitingModel),
                    wind_domain::Timestamp::now_utc(),
                )
            }
        })
        .unwrap();
    assert!(
        !resurrected,
        "a terminal (cancelled) turn must never return to RUNNING"
    );
    let turn = storage
        .read({
            let turn_id = turn_id.clone();
            move |conn| wind_storage::TurnRepository.get(conn, &turn_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Cancelled);
}

/// P00.3 cancel-vs-completion race: once cancellation wins, a stale completion
/// must not resurrect either the turn or its model request to COMPLETED.
///
/// ```text
/// model request RUNNING
///       ┌──── cancel       (wins)
/// race ─┤
///       └──── completion   (stale, must lose)
/// ```
#[test]
fn cancelled_request_cannot_complete() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "text-basic");
    let session = active_session(&runtime, dir.path());
    let fixture = runtime.seed_turn_fixture(&session).expect("fixture seed");
    let storage = Arc::clone(runtime.storage());
    let turn_id = fixture.turn_id.clone();

    // Arm A: a RUNNING turn with one in-flight model request.
    let request_id = "mreq_cancel_race".to_string();
    storage
        .commit({
            let turn_id = turn_id.clone();
            let session = session.clone();
            let request_id = request_id.clone();
            move |tx| {
                wind_storage::TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn_id,
                    Some(wind_domain::TurnPhase::WaitingModel),
                    wind_domain::Timestamp::now_utc(),
                )?;
                wind_storage::ModelRequestRepository.insert(
                    tx,
                    &wind_storage::ModelRequestRow {
                        request_id,
                        session_id: session,
                        turn_id: turn_id.clone(),
                        provider_instance: "scripted-main".to_string(),
                        provider: "scripted".to_string(),
                        model_id: "scripted/main".to_string(),
                        provider_model_id: "scripted/main".to_string(),
                        strategy: "direct".to_string(),
                        state: "STREAMING".to_string(),
                        attempt: 1,
                        correlation_id: wind_domain::CorrelationId::new("corr_cancel_race")
                            .unwrap(),
                        committed: false,
                        committed_at: None,
                        requested_at: wind_domain::Timestamp::now_utc(),
                        dispatched_at: Some(wind_domain::Timestamp::now_utc()),
                        first_token_at: Some(wind_domain::Timestamp::now_utc()),
                        finished_at: None,
                        finish_reason: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                        response_json: None,
                    },
                )
            }
        })
        .unwrap();

    // Arm B: cancel wins through the real durable `turn.cancel` path.
    match runtime.cancel_turn(&turn_id, Some("race_cancel")).unwrap() {
        wind_runtime::CancelTurnOutcome::Durable { receipt } => assert!(matches!(
            receipt.disposition,
            wind_runtime::ReceiptDisposition::Accepted
        )),
        other => panic!("no in-process runner owns this turn: {other:?}"),
    }

    let turn = storage
        .read({
            let turn_id = turn_id.clone();
            move |conn| wind_storage::TurnRepository.get(conn, &turn_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Cancelled);
    let request = storage
        .read({
            let request_id = request_id.clone();
            move |conn| wind_storage::ModelRequestRepository.get(conn, &request_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(request.state, "CANCELLED");

    // A stale completion arrives from the pre-cancel state; both the turn and
    // the request compare-and-sets must refuse it.
    let completed_turn = storage
        .commit({
            let turn_id = turn_id.clone();
            move |tx| {
                wind_storage::TurnRepository.finish_state(
                    tx,
                    &turn_id,
                    TurnState::Completed,
                    wind_domain::Timestamp::now_utc(),
                )
            }
        })
        .unwrap();
    assert!(
        !completed_turn,
        "CANCELLED -> COMPLETED must be impossible for a turn"
    );
    let completed_request = storage
        .commit({
            let request_id = request_id.clone();
            move |tx| {
                wind_storage::ModelRequestRepository.complete(
                    tx,
                    &request_id,
                    "stop",
                    "{}",
                    wind_domain::Timestamp::now_utc(),
                )
            }
        })
        .unwrap();
    assert!(
        !completed_request,
        "CANCELLED -> COMPLETED must be impossible for a model request"
    );

    // No terminal success events may have been published.
    assert_eq!(turn_events(&runtime, &session, "turn.completed"), 0);
    assert_eq!(
        turn_events(&runtime, &session, "model.request.completed"),
        0
    );
    assert!(turn_events(&runtime, &session, "turn.cancelled") >= 1);
}
