//! G03 acceptance scenarios at the application level (scripted provider).
//!
//! Covers: basic chat + restart history, cancellation, timeout, durable
//! cancel, tool-call normalization (no execution), secret isolation, usage
//! persistence and startup reconciliation of interrupted model requests.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use wind_agent::TurnState;
use wind_kernel::{PrincipalId, Timestamp};
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_platform::database::StoragePaths;
use wind_runtime::{
    AgentSettings, CancelToken, CancelTurnOutcome, CommandKind, ConsumeOutcome,
    CostRoutingSettings, GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, SessionId, WindRuntime,
};

#[derive(Default)]
struct Collect {
    events: Vec<ModelStreamEvent>,
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        self.events.push(event.clone());
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str, model: &str) -> ProviderConfig {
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
            max_request_duration_ms: 1_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 500,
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

fn open(workspace: &Path, providers: ProviderConfig, env: BTreeMap<String, String>) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(providers);
    options.env = Some(env);
    options.principal_id = Some(PrincipalId::new("prn_g03").unwrap());
    WindRuntime::open(options).expect("runtime opens")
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
    assert!(
        matches!(
            receipt.disposition,
            wind_runtime::ReceiptDisposition::Accepted
        ),
        "command {kind:?} rejected: {:?}",
        receipt.error
    );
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

#[test]
fn g03_basic_chat_persists_history_usage_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .chat(&session, "hello", None, &mut consumer, &cancel)
        .expect("chat runs");
    assert_eq!(consumer.text, "Hello from WindAgent");
    assert!(matches!(
        outcome.report.outcome,
        wind_runtime::TurnOutcome::Completed { ref finish_reason, .. } if finish_reason == "stop"
    ));

    // Durable messages: user + assistant.
    let messages = runtime.agents.session_messages(&session, 100).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[1].role, "assistant");
    assert!(messages[1].blocks_json.contains("Hello from WindAgent"));

    // Usage is durable.
    let totals = runtime.models.usage_totals(Some(&session)).unwrap();
    assert_eq!(totals.requests, 1);

    // Events: turn lifecycle + model request lifecycle.
    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    let kinds: Vec<String> = events.iter().map(|event| event.kind.to_string()).collect();
    for expected in [
        "turn.created",
        "model.request.started",
        "model.request.dispatched",
        "model.response.completed",
        "turn.completed",
    ] {
        assert!(
            kinds.iter().any(|kind| kind == expected),
            "missing {expected}"
        );
    }

    runtime.shutdown().unwrap();

    // Restart: same history is visible and no request is left in flight.
    let reopened = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    assert_eq!(reopened.interrupted_requests(), 0);
    let messages = reopened.agents.session_messages(&session, 100).unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages[1].blocks_json.contains("Hello from WindAgent"));
    reopened.shutdown().unwrap();
}

#[test]
fn g03_cancellation_stops_the_stream_and_leaves_a_usable_session() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("slow", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());

    let cancel = CancelToken::new();
    let token = cancel.clone();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        token.cancel();
    });
    let mut consumer = Collect::default();
    let started = std::time::Instant::now();
    let outcome = runtime
        .agents
        .chat(&session, "slow please", None, &mut consumer, &cancel)
        .expect("chat returns a report");
    timer.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(matches!(
        outcome.report.outcome,
        wind_runtime::TurnOutcome::Cancelled { .. }
    ));

    // Turn and request are durably CANCELLED; no assistant message is written.
    let view = runtime.sessions.show(&session).unwrap();
    assert!(view
        .turns
        .iter()
        .any(|turn| turn.state == TurnState::Cancelled));
    let messages = runtime.agents.session_messages(&session, 100).unwrap();
    assert_eq!(
        messages.len(),
        1,
        "partial answers are not persisted as full answers"
    );

    // WindRuntime still accepts commands after cancellation.
    let view = runtime.sessions.show(&session).unwrap();
    assert_eq!(view.state.as_str(), "ACTIVE");
    runtime.shutdown().unwrap();
}

#[test]
fn g03_timeout_terminates_without_hanging() {
    let dir = tempfile::tempdir().unwrap();
    let mut providers = scripted_config("timeout-before-token", "scripted/main");
    providers.gateway.max_request_duration_ms = 300;
    let runtime = open(dir.path(), providers, BTreeMap::new());
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let started = std::time::Instant::now();
    let outcome = runtime
        .agents
        .chat(
            &session,
            "will time out",
            None,
            &mut consumer,
            &CancelToken::new(),
        )
        .expect("chat returns a report");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    match outcome.report.outcome {
        wind_runtime::TurnOutcome::Failed { ref error_kind, .. } => {
            assert_eq!(error_kind, "TIMEOUT");
        }
        other => panic!("expected FAILED/TIMEOUT, got {other:?}"),
    }
    let view = runtime.sessions.show(&session).unwrap();
    assert!(view
        .turns
        .iter()
        .any(|turn| turn.state == TurnState::Failed));
    runtime.shutdown().unwrap();
}

#[test]
fn g03_budget_rejection_happens_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let mut providers = scripted_config("text-basic", "scripted/text-only");
    // scripted/text-only advertises max_output_tokens = 1024; 2048 is within
    // the context window but above the model output limit, so the gateway
    // must reject before dispatch.
    providers.agent.reserved_output_tokens = 2_048;
    let runtime = open(dir.path(), providers, BTreeMap::new());
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let outcome = runtime
        .agents
        .chat(
            &session,
            "over budget",
            None,
            &mut consumer,
            &CancelToken::new(),
        )
        .expect("chat returns a report");
    match outcome.report.outcome {
        wind_runtime::TurnOutcome::Failed { ref error_kind, .. } => {
            assert_eq!(error_kind, "INVALID_REQUEST");
        }
        other => panic!("expected pre-dispatch rejection, got {other:?}"),
    }
    // No text was ever streamed and no model request reached COMPLETED.
    assert!(consumer.text.is_empty());
    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    assert!(!events
        .iter()
        .any(|event| event.kind.as_str() == "model.response.completed"));
    runtime.shutdown().unwrap();
}

#[test]
fn g03_tool_calls_are_normalized_persisted_and_not_executed() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("tool-call", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let outcome = runtime
        .agents
        .chat(
            &session,
            "read README",
            None,
            &mut consumer,
            &CancelToken::new(),
        )
        .expect("chat runs");
    let turn_id = outcome.report.turn_id.clone();
    let calls = runtime.agents.turn_tool_calls(&turn_id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_name, "read_file");
    assert_eq!(calls[0].status, "validated");

    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    assert!(events
        .iter()
        .any(|event| event.kind.as_str() == "tool.call.normalized"));
    // G03 has no executor: the consumer only sees a normalized event.
    assert!(consumer
        .events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::ToolCallCompleted { .. })));
    runtime.shutdown().unwrap();
}

#[test]
fn g03_durable_turn_cancel_records_a_request_and_leaves_the_state_alone() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());

    // Create a turn without running it.
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session.as_str()));
    payload.insert(
        "input",
        serde_json::json!({"kind": "text", "text": "never runs"}),
    );
    let created = command(&runtime, CommandKind::TurnSubmit, payload);
    let turn_id = wind_runtime::TurnId::new(created["turn_id"].as_str().unwrap()).unwrap();

    match runtime
        .agents
        .cancel_turn(&turn_id, Some("user_cancel"))
        .unwrap()
    {
        CancelTurnOutcome::Durable { receipt } => {
            assert!(matches!(
                receipt.disposition,
                wind_runtime::ReceiptDisposition::Accepted
            ));
        }
        other => panic!("expected durable cancel, got {other:?}"),
    }
    let view = runtime.sessions.show(&session).unwrap();
    let turn = view
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("turn is in the session view");
    // P2.1a: the cancel is recorded, the turn is not finished. Writing
    // `CANCELLED` here from a process that does not run the turn is what left
    // a streaming turn declared-finished; only the turn's own runner may write
    // a terminal state.
    assert_eq!(
        turn.state,
        TurnState::Created,
        "a cancel from another process must not finish the turn"
    );
    assert!(
        turn.cancel_requested_at.is_some(),
        "the cancel request is recorded on the turn"
    );
    assert_eq!(turn.cancel_reason.as_deref(), Some("user_cancel"));
    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    assert!(events
        .iter()
        .any(|event| event.kind.as_str() == "turn.cancel_requested"));
    assert!(
        !events
            .iter()
            .any(|event| event.kind.as_str() == "turn.cancelled"),
        "`turn.cancelled` is the runner's own terminal event, not a request"
    );
    runtime.shutdown().unwrap();
}

#[test]
fn g03_a_turn_cancelled_before_it_runs_stops_at_its_first_model_step() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());

    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session.as_str()));
    payload.insert(
        "input",
        serde_json::json!({"kind": "text", "text": "answer me"}),
    );
    let created = command(&runtime, CommandKind::TurnSubmit, payload);
    let turn_id = wind_runtime::TurnId::new(created["turn_id"].as_str().unwrap()).unwrap();

    // The cross-process case: the turn is requested to stop before anyone runs
    // it. This is what `wind cancel` does against a turn another process owns.
    runtime
        .agents
        .cancel_turn(&turn_id, Some("user_cancel"))
        .unwrap();

    let mut consumer = Collect::default();
    let cancel = wind_model::domain::CancelToken::new();
    let report = runtime
        .agents
        .run_turn(&turn_id, &mut consumer, &cancel)
        .expect("the loop still returns a report, not an error");

    assert!(
        matches!(report.outcome, wind_runtime::TurnOutcome::Cancelled { .. }),
        "a requested cancel stops the turn, got {:?}",
        report.outcome
    );
    // The turn is finished by the process that was actually running it, and by
    // the same `finalize` path every other terminal state takes.
    let view = runtime.sessions.show(&session).unwrap();
    let turn = view
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("turn is in the session view");
    assert_eq!(turn.state, TurnState::Cancelled);
    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    assert!(events
        .iter()
        .any(|event| event.kind.as_str() == "turn.cancelled"));
    runtime.shutdown().unwrap();
}

#[test]
fn g03_secret_isolation_no_plaintext_credential_in_db_or_events() {
    const FAKE_KEY: &str = "sk-test-secret-123";
    let dir = tempfile::tempdir().unwrap();
    let mut env = BTreeMap::new();
    env.insert("G03_FAKE_KEY".to_string(), FAKE_KEY.to_string());
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        env,
    );
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    runtime
        .agents
        .chat(&session, "hello", None, &mut consumer, &CancelToken::new())
        .expect("chat runs");

    // Durable events, messages, requests and the database bytes.
    let events = runtime.sessions.history(&session, 0, 1_000).unwrap();
    for event in &events {
        let raw = serde_json::to_string(event).unwrap();
        assert!(
            !raw.contains(FAKE_KEY),
            "secret leaked into event {}",
            event.kind
        );
    }
    for message in runtime.agents.session_messages(&session, 100).unwrap() {
        assert!(!message.blocks_json.contains(FAKE_KEY));
    }
    let db_bytes = std::fs::read(runtime_paths(dir.path()).database_path()).unwrap();
    let db_text = String::from_utf8_lossy(&db_bytes);
    assert!(
        !db_text.contains(FAKE_KEY),
        "secret leaked into the database"
    );

    // Config serialization never includes credential values.
    let config_json = runtime.models.providers_config().to_safe_json().to_string();
    assert!(!config_json.contains(FAKE_KEY));

    runtime.shutdown().unwrap();
}

#[test]
fn g03_recovery_interrupts_inflight_model_requests() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session.as_str()));
    payload.insert(
        "input",
        serde_json::json!({"kind": "text", "text": "crashed mid-request"}),
    );
    let created = command(&runtime, CommandKind::TurnSubmit, payload);
    let turn_id = wind_runtime::TurnId::new(created["turn_id"].as_str().unwrap()).unwrap();

    // Simulate a request that was dispatched when the process died.
    let stamp = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
    {
        let conn = rusqlite::Connection::open(runtime_paths(dir.path()).database_path()).unwrap();
        conn.execute(
            "INSERT INTO model_requests(request_id, session_id, turn_id, provider_instance,
                provider, model_id, provider_model_id, strategy, state, attempt, correlation_id,
                committed, committed_at, requested_at, dispatched_at, first_token_at,
                finished_at, finish_reason, error_kind, error_code, error_message_safe,
                response_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                     ?17, ?18, ?19, ?20, ?21, ?22)",
            rusqlite::params![
                "mreq_crash_a",
                session.as_str(),
                turn_id.as_str(),
                "scripted-main",
                "scripted",
                "scripted/main",
                "scripted/v1",
                "DIRECT",
                "DISPATCHED",
                1_i64,
                "corr_crash",
                0_i64,
                None::<String>,
                stamp.to_rfc3339_utc(),
                stamp.to_rfc3339_utc(),
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
            ],
        )
        .unwrap();
    }
    runtime.shutdown().unwrap();

    let reopened = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    assert_eq!(reopened.interrupted_requests(), 1);
    let events = reopened.sessions.history(&session, 0, 1_000).unwrap();
    assert!(events
        .iter()
        .any(|event| event.kind.as_str() == "model.request.interrupted"));
    // No assistant answer is fabricated.
    let messages = reopened.agents.session_messages(&session, 100).unwrap();
    assert_eq!(messages.len(), 1);
    reopened.shutdown().unwrap();
}

#[test]
fn g03_gateway_is_the_only_model_path_and_exposes_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());
    let mut consumer = Collect::default();
    runtime
        .agents
        .chat(&session, "hello", None, &mut consumer, &CancelToken::new())
        .unwrap();
    let metrics = runtime.models.gateway_metrics().snapshot();
    assert_eq!(metrics["model_requests_total"], 1);
    assert_eq!(metrics["model_requests_completed"], 1);
    assert_eq!(metrics["active_model_requests"], 0);
    runtime.shutdown().unwrap();
}

#[test]
fn g03_multiple_turns_share_history_in_context() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(
        dir.path(),
        scripted_config("text-basic", "scripted/main"),
        BTreeMap::new(),
    );
    let session = active_session(&runtime, dir.path());
    for prompt in ["first", "second", "third"] {
        let mut consumer = Collect::default();
        runtime
            .agents
            .chat(&session, prompt, None, &mut consumer, &CancelToken::new())
            .unwrap();
    }
    let messages = runtime.agents.session_messages(&session, 100).unwrap();
    assert_eq!(messages.len(), 6);
    let view = runtime.sessions.show(&session).unwrap();
    assert_eq!(view.turns.len(), 3);
    assert!(view
        .turns
        .iter()
        .all(|turn| turn.state == TurnState::Completed));
    runtime.shutdown().unwrap();
}

#[test]
fn g03_runtime_is_responsive_while_no_requests_are_active() {
    // The runtime holds no SQLite transaction during model execution: a
    // second command/read must succeed while a turn is streaming.
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(open(
        dir.path(),
        scripted_config("slow", "scripted/main"),
        BTreeMap::new(),
    ));
    let session = active_session(&runtime, dir.path());
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let runtime_clone = Arc::clone(&runtime);
    let session_clone = session.clone();
    let handle = std::thread::spawn(move || {
        let mut consumer = Collect::default();
        let _ = runtime_clone
            .agents
            .chat(&session_clone, "slow", None, &mut consumer, &cancel);
    });
    std::thread::sleep(std::time::Duration::from_millis(60));
    // Read while streaming.
    let view = runtime.sessions.show(&session).unwrap();
    assert!(view.nonterminal_turns >= 1);
    let list = runtime.sessions.list(false).unwrap();
    assert!(!list.is_empty());
    token.cancel();
    handle.join().unwrap();
    drop(runtime);
}

fn runtime_paths(root: &Path) -> StoragePaths {
    StoragePaths::from_workspace(root, ".wind").unwrap()
}
