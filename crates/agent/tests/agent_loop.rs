mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::*;
use serde_json::json;
use windagent_agent::{Session, SessionError, SessionLoadParams, SessionParams};
use windagent_gateway::{FinishReason, ModelEvent, Part, Role};
use windagent_protocol::v3::{ContentBlock, SessionUpdate, TurnState};

fn prompt_text(session: &windagent_agent::Session) -> Vec<ContentBlock> {
    let _ = session;
    vec![ContentBlock::Text {
        text: "làm việc".to_string(),
    }]
}

#[tokio::test]
async fn one_turn_reads_searches_patches_runs_commands_and_updates_todos() {
    let fixture = fixture(&[
        ("README.md", "hello\n"),
        ("src/main.rs", "fn main() {}\n"),
        ("src/lib.rs", "pub fn x() {}\n"),
    ]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        ("read_file", json!({"path": "README.md"})),
        ("grep", json!({"pattern": "fn main"})),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Add File: src/added.rs\n+pub fn added() {}\n*** Update File: README.md\n@@\n-hello\n+hello world\n*** End Patch\n"}),
        ),
        ("run_command", json!({"command": "echo ok", "shell": "cmd"})),
        (
            "todo_write",
            json!({"items": [{"text": "xong", "status": "completed"}]}),
        ),
    ]));
    gateway.push(text_reply("Đã xong."));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "end_turn");

    let readme =
        std::fs::read_to_string(fixture.workspace.root().join("README.md")).expect("read README");
    assert_eq!(readme, "hello world\n");
    assert!(fixture.workspace.root().join("src/added.rs").is_file());

    let changesets = fixture.workspace.changesets();
    assert!(
        changesets.iter().any(|stored| stored.changeset.source
            == windagent_protocol::v3::ChangeSource::Agent
            && stored.changeset.ops.len() == 2),
        "expected one agent ChangeSet with two files, got {changesets:?}"
    );

    let updates = sink.updates();
    let mut last = 0u64;
    for update in &updates {
        assert!(
            update.seq.get() > last,
            "seq {} after {last}",
            update.seq.get()
        );
        last = update.seq.get();
    }
    let completed = turn_completed(&sink);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, TurnState::Completed);
    assert_eq!(completed[0].1, "end_turn");
    assert!(
        updates
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::ChangesetApplied { .. }))
    );
    assert!(
        updates
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::TodoUpdated { .. }))
    );

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    let second = request_text(&requests[1]);
    assert!(
        second.contains("<untrusted source=\"tool:read_file\""),
        "{second}"
    );
    assert!(second.contains("hello"), "{second}");
    assert!(
        second.contains("<untrusted source=\"tool:grep\""),
        "{second}"
    );
    assert!(second.contains("fn main"), "{second}");
    assert!(
        second.contains("<untrusted source=\"tool:run_command\""),
        "{second}"
    );
    assert!(second.to_lowercase().contains("ok"), "{second}");
    assert!(
        second.contains("<untrusted source=\"tool:apply_patch\""),
        "edit results are untrusted data too: {second}"
    );

    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    assert!(events.len() > 5);
}

#[tokio::test]
async fn edit_then_read_in_one_step_reads_the_new_content() {
    let fixture = fixture(&[("a.txt", "OLD_MARKER\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        ("read_file", json!({"path": "a.txt"})),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Update File: a.txt\n@@\n-OLD_MARKER\n+NEW_MARKER\n*** End Patch\n"}),
        ),
        ("read_file", json!({"path": "a.txt"})),
    ]));
    gateway.push(text_reply("xong"));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let on_disk =
        std::fs::read_to_string(fixture.workspace.root().join("a.txt")).expect("read a.txt");
    assert!(on_disk.contains("NEW_MARKER"), "{on_disk}");

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    let results: Vec<&String> = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            Part::ToolResult { content, .. } => Some(content),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 3, "{results:?}");
    assert!(
        results[0].contains("<untrusted source=\"tool:read_file\"")
            && results[0].contains("OLD_MARKER"),
        "first result must be the pre-edit read: {}",
        results[0]
    );
    assert!(
        results[1].contains("<untrusted source=\"tool:apply_patch\""),
        "second result must be apply_patch: {}",
        results[1]
    );
    assert!(
        results[2].contains("<untrusted source=\"tool:read_file\"")
            && results[2].contains("NEW_MARKER"),
        "last result must be the post-edit read: {}",
        results[2]
    );
}

#[tokio::test]
async fn rerouted_is_persisted_and_pins_the_new_model_for_the_turn() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    let mut first = tool_calls(&[("read_file", json!({"path": "a.txt"}))]);
    first.insert(
        0,
        ok(ModelEvent::Rerouted {
            from: model_ref("mock-1"),
            to: model_ref("mock-2"),
            cause: windagent_gateway::RerouteCause::Failover,
        }),
    );
    gateway.push(first);
    gateway.push(text_reply("xong"));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model.model_id.as_str(), "mock-1");
    assert_eq!(
        requests[1].model.model_id.as_str(),
        "mock-2",
        "the rerouted model is pinned for the rest of the turn"
    );
    assert!(sink.updates().iter().any(|update| matches!(
        &update.update,
        SessionUpdate::RoutingDecided { chosen, cause, note, .. }
            if chosen.model_id.as_str() == "mock-2"
                && *cause == windagent_protocol::v3::RoutingCause::Failover
                && note.is_some()
    )));

    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "routing_decided"),
        "RoutingDecided must be persisted: {events:?}"
    );
}

#[tokio::test]
async fn auto_model_emits_persisted_routing_decided_and_pins_across_tool_steps() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session
        .set_model(windagent_protocol::v3::ModelRef::auto())
        .await
        .expect("set auto model");

    let gateway = ScriptedGateway::new();
    gateway.push_auto(Ok(windagent_gateway::AutoResolution {
        chosen: model_ref("auto-picked"),
        protocol: windagent_protocol::v3::Protocol::OpenaiChat,
        tier: windagent_protocol::v3::ModelTier::Standard,
        task_type: "edit".to_string(),
        source: windagent_protocol::v3::RoutingSource::DecisionModel,
        classifier: Some(windagent_protocol::v3::ModelRef {
            provider_id: windagent_protocol::v3::ProviderId::from("ollama"),
            model_id: windagent_protocol::v3::ModelId::from("tev1:4b-q4_K_M"),
        }),
        confidence: Some("0.92".to_string()),
        latency_ms: 88,
        note: None,
    }));
    gateway.push(tool_calls(&[("read_file", json!({"path": "a.txt"}))]));
    gateway.push(text_reply("Đã đọc xong."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Sửa tệp a.txt".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Auto model resolves once and pins the chosen model across all tool steps.
    assert_eq!(gateway.auto_call_count(), 1);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model.model_id.as_str(), "auto-picked");
    assert_eq!(requests[1].model.model_id.as_str(), "auto-picked");

    // RoutingDecided arrives before the first ModelCallStarted.
    let updates = sink.updates();
    let routing_pos = updates
        .iter()
        .position(|update| {
            matches!(
                &update.update,
                SessionUpdate::RoutingDecided {
                    chosen,
                    cause: windagent_protocol::v3::RoutingCause::Auto,
                    tier: Some(windagent_protocol::v3::ModelTier::Standard),
                    task_type: Some(task),
                    source: windagent_protocol::v3::RoutingSource::DecisionModel,
                    ..
                } if chosen.model_id.as_str() == "auto-picked" && task == "edit"
            )
        })
        .expect("RoutingDecided update");
    let call_started_pos = updates
        .iter()
        .position(|update| matches!(update.update, SessionUpdate::ModelCallStarted { .. }))
        .expect("ModelCallStarted update");
    assert!(
        routing_pos < call_started_pos,
        "RoutingDecided must precede ModelCallStarted"
    );

    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    let persisted = events
        .iter()
        .find(|event| event["type"] == "routing_decided")
        .expect("persisted routing_decided");
    assert_eq!(persisted["payload"]["cause"], "auto");
    assert_eq!(persisted["payload"]["source"], "decision_model");
    assert_eq!(persisted["payload"]["tier"], "standard");
    assert_eq!(persisted["payload"]["task_type"], "edit");
    assert_eq!(persisted["payload"]["chosen"]["model_id"], "auto-picked");
}

#[tokio::test]
async fn budget_exhausted_ends_the_turn_with_the_documented_stop_reason() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(vec![Err(windagent_gateway::GatewayError::BudgetExhausted)]);
    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "budget_exhausted");
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|error| error.contains("ngân sách")),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn prompt_is_rejected_while_another_turn_runs() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let first = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("first prompt");
    match session.prompt(prompt_text(&session), None).await {
        Err(SessionError::Busy(turn)) => assert_eq!(turn, first),
        other => panic!("expected workspace_busy, got {other:?}"),
    }
    let error = SessionError::Busy(first.clone());
    assert_eq!(
        error.code(),
        windagent_protocol::v3::ErrorCode::WorkspaceBusy {
            turn_id: first.clone()
        }
    );
    session
        .finish_turn(&first, TurnState::Interrupted, "interrupted", None)
        .await
        .expect("close turn");
    let second = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("second prompt");
    assert_ne!(second, first);
    session
        .finish_turn(&second, TurnState::Interrupted, "interrupted", None)
        .await
        .expect("close second turn");
}

#[tokio::test]
async fn set_model_mid_turn_applies_to_the_next_call() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gate = Arc::new(GateTool::new());
    session
        .register_tool(gate.clone())
        .expect("register gate tool");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("gate", json!({}))]));
    gateway.push(text_reply("xong"));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });

    gate.started.notified().await;
    session
        .set_model(model_ref("mock-2"))
        .await
        .expect("set model");
    gate.release.notify_one();
    let outcome = handle.await.expect("join").expect("run");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests[0].model.model_id.as_str(), "mock-1");
    assert_eq!(requests[1].model.model_id.as_str(), "mock-2");
    assert!(sink.updates().iter().any(|update| matches!(
        &update.update,
        SessionUpdate::ModelChanged { model_ref, .. } if model_ref.model_id.as_str() == "mock-2"
    )));
}

#[tokio::test]
async fn cancel_during_model_stream_stops_within_one_second() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.stall();
    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(2), || gateway.call_count() == 1).await,
        "model call did not start"
    );
    let started = std::time::Instant::now();
    session.cancel(Some(&turn)).await.expect("cancel");
    let outcome = handle.await.expect("join").expect("run");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(gateway.cancel_seen(), "mock did not see cancellation");
}

#[tokio::test]
async fn tool_parameters_schema_denies_unknown_fields() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let tool = session
        .tool("read_file")
        .expect("lookup")
        .expect("read_file");
    let schema = &tool.manifest().parameters;
    assert_eq!(schema["additionalProperties"], false);
}

#[tokio::test]
async fn custom_tool_registration_is_visible_to_the_model() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gate = Arc::new(GateTool::new());
    session.register_tool(gate).expect("register");
    let specs = session.tool_specs().expect("specs");
    assert!(specs.iter().any(|spec| spec.name == "gate"));
}

struct ProbeTool {
    manifest: windagent_agent::ToolManifest,
    executed: Arc<AtomicBool>,
}

impl ProbeTool {
    fn new() -> Self {
        Self {
            manifest: windagent_agent::ToolManifest {
                name: "probe".to_string(),
                description: "Probe test tool".to_string(),
                parameters: json!({"type": "object", "additionalProperties": false}),
                kind: windagent_protocol::v3::ToolKind::Other,
                default_policy: windagent_agent::DefaultPolicy::Auto,
            },
            executed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl windagent_agent::Tool for ProbeTool {
    fn manifest(&self) -> &windagent_agent::ToolManifest {
        &self.manifest
    }

    fn execute<'a>(
        &'a self,
        _ctx: &'a windagent_agent::ToolContext,
        _args: serde_json::Value,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent::ToolOutcome> {
        self.executed.store(true, Ordering::SeqCst);
        Box::pin(async { windagent_agent::ToolOutcome::ok("executed") })
    }
}

fn empty_stop_reply() -> Vec<Result<ModelEvent, windagent_gateway::GatewayError>> {
    vec![ok(ModelEvent::Finish {
        reason: FinishReason::Stop,
    })]
}

#[tokio::test]
async fn empty_response_then_tool_call_nudges_once_and_runs_tool() {
    let fixture = fixture(&[("a.txt", "hello from a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(vec![
        ok(ModelEvent::TextDelta("   \n  ".to_string())),
        ok(ModelEvent::Finish {
            reason: FinishReason::Stop,
        }),
    ]);
    gateway.push(tool_calls(&[("read_file", json!({"path": "a.txt"}))]));
    gateway.push(text_reply("All done."));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "end_turn");

    let requests = gateway.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1].messages.iter().any(|msg| {
            msg.role == Role::User
                && msg.parts.iter().any(
                    |part| matches!(part, Part::Text(text) if text.contains("empty or cut off")),
                )
        }),
        "second request must include the user-role continue nudge: {:?}",
        requests[1].messages
    );
    let third_text = request_text(&requests[2]);
    assert!(
        third_text.contains("hello from a"),
        "tool must have run after nudge: {third_text}"
    );

    let nudge_updates: Vec<_> = sink
        .updates()
        .into_iter()
        .filter(|notification| {
            matches!(
                &notification.update,
                SessionUpdate::UserMessage {
                    system: Some(true),
                    ..
                }
            )
        })
        .collect();
    assert_eq!(nudge_updates.len(), 1);

    // Replay from disk rebuilds the same model messages and preserves `system: true` in snapshots.
    session.flush().await.expect("flush");
    let snapshot = session.snapshot_page(None, None, 50).expect("snapshot");
    assert!(snapshot.items.iter().any(|item| matches!(
        &item.update,
        SessionUpdate::UserMessage {
            system: Some(true),
            ..
        }
    )));
    session.close().await.expect("close");

    let reloaded = Session::load(SessionLoadParams {
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("load");
    let replay_gateway = ScriptedGateway::new();
    replay_gateway.push(text_reply("continued"));
    let next_turn = reloaded
        .prompt(prompt_text(&reloaded), None)
        .await
        .expect("next prompt");
    reloaded
        .run_turn(&next_turn, Arc::new(replay_gateway.clone()))
        .await
        .expect("next turn");
    let replayed_req = &replay_gateway.requests()[0];
    assert!(
        replayed_req.messages.iter().any(|msg| {
            msg.role == Role::User
                && msg.parts.iter().any(
                    |part| matches!(part, Part::Text(text) if text.contains("empty or cut off")),
                )
        }),
        "reloaded session must replay the continue nudge as a user-role message"
    );
}

#[tokio::test]
async fn length_truncated_response_without_tool_calls_is_nudged_then_completes() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(vec![
        ok(ModelEvent::TextDelta("Partial response".to_string())),
        ok(ModelEvent::Finish {
            reason: FinishReason::Length,
        }),
    ]);
    gateway.push(text_reply("Finished response."));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "end_turn");

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    let second = request_text(&requests[1]);
    assert!(second.contains("Partial response"), "{second}");
    assert!(second.contains("empty or cut off"), "{second}");
}

#[tokio::test]
async fn four_consecutive_empty_responses_end_after_three_nudges() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(empty_stop_reply());
    gateway.push(empty_stop_reply());
    gateway.push(empty_stop_reply());
    gateway.push(empty_stop_reply());

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_ne!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "empty_response_limit");
    assert!(outcome.error.is_some());
    assert_eq!(gateway.call_count(), 4);

    let completed = turn_completed(&sink);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, TurnState::Failed);
    assert_eq!(completed[0].1, "empty_response_limit");
}

#[tokio::test]
async fn nudge_streak_resets_after_tool_calls_and_counts_against_max_steps() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    // 2 empty -> tool call (resets streak) -> 2 empty -> final answer.
    gateway.push(empty_stop_reply());
    gateway.push(empty_stop_reply());
    gateway.push(tool_calls(&[("read_file", json!({"path": "a.txt"}))]));
    gateway.push(empty_stop_reply());
    gateway.push(empty_stop_reply());
    gateway.push(text_reply("done"));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 6);

    // Nudges also count against `max_steps`.
    let limited_sink = Arc::new(windagent_agent::MemorySink::new());
    let limited = Session::create(SessionParams {
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("mock-1"),
        title: Some("limited".to_string()),
        kind: windagent_store::SessionKind::Main,
        parent_session_id: None,
        sink: limited_sink,
        workspace_sink: Arc::new(windagent_agent::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.temp_root().join("limited.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: Some(2),
        summary_model: None,
        mode: None,
    })
    .await
    .expect("limited session");
    let limited_gateway = ScriptedGateway::new();
    limited_gateway.push(empty_stop_reply());
    limited_gateway.push(empty_stop_reply());
    let limited_turn = limited
        .prompt(prompt_text(&limited), None)
        .await
        .expect("limited prompt");
    let limited_outcome = limited
        .run_turn(&limited_turn, Arc::new(limited_gateway.clone()))
        .await
        .expect("limited run");
    assert_eq!(limited_outcome.state, TurnState::Failed);
    assert_eq!(limited_outcome.stop_reason, "error");
    assert_eq!(limited_gateway.call_count(), 2);
}

#[tokio::test]
async fn malformed_tool_arguments_return_error_and_sanitize_next_request_to_empty_object() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let probe = Arc::new(ProbeTool::new());
    session
        .register_tool(probe.clone())
        .expect("register probe");

    let gateway = ScriptedGateway::new();
    gateway.push(vec![
        ok(ModelEvent::ToolCallStart {
            index: 0,
            id: "call-bad-json".to_string(),
            name: "probe".to_string(),
        }),
        ok(ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{not valid json".to_string(),
        }),
        ok(ModelEvent::ToolCallStart {
            index: 1,
            id: "call-non-obj".to_string(),
            name: "probe".to_string(),
        }),
        ok(ModelEvent::ToolCallArgsDelta {
            index: 1,
            delta: "[1, 2, 3]".to_string(),
        }),
        ok(ModelEvent::Finish {
            reason: FinishReason::ToolCalls,
        }),
    ]);
    gateway.push(text_reply("recovered"));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert!(
        !probe.executed.load(Ordering::SeqCst),
        "tool with malformed/non-object arguments must not execute"
    );

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    let next = &requests[1];
    let bad_call_args: Vec<&str> = next
        .messages
        .iter()
        .flat_map(|msg| msg.parts.iter())
        .filter_map(|part| match part {
            Part::ToolCall {
                id, arguments_json, ..
            } if id == "call-bad-json" || id == "call-non-obj" => Some(arguments_json.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(bad_call_args, vec!["{}", "{}"]);

    let tool_errors: Vec<&str> = next
        .messages
        .iter()
        .flat_map(|msg| msg.parts.iter())
        .filter_map(|part| match part {
            Part::ToolResult {
                tool_call_id,
                content,
                is_error,
            } if *is_error
                && (tool_call_id == "call-bad-json" || tool_call_id == "call-non-obj") =>
            {
                Some(content.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_errors.len(), 2);
    for err in tool_errors {
        assert!(
            err.contains("Invalid JSON arguments for tool probe:")
                && err.contains("Re-issue the call with a valid JSON object."),
            "unexpected tool error message: {err}"
        );
    }

    // Raw text remains in the local event log for audit, while reloaded requests still send `{}`.
    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    assert!(events.iter().any(|event| {
        event["type"] == "item_completed"
            && event["payload"]["kind"] == "agent_message"
            && event["payload"]["item"]["tool_calls"]
                .as_array()
                .is_some_and(|calls| {
                    calls
                        .iter()
                        .any(|call| call["arguments"] == "{not valid json")
                })
    }));
}
