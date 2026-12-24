use windagent_agent_testkit as common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::*;
use serde_json::json;
use windagent_agent::session::{Session, SessionLoadParams, SessionParams};
use windagent_agent_api::error::SessionError;
use windagent_gateway::{FinishReason, ModelEvent, Part, Role};
use windagent_session_api::{ContentBlock, SessionUpdate, TurnState};

fn prompt_text(session: &windagent_agent::session::Session) -> Vec<ContentBlock> {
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

    let changesets = fixture.engine.changesets();
    assert!(
        changesets.iter().any(|stored| stored.changeset.source
            == windagent_workspace_api::ChangeSource::Agent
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
async fn vm_paths_reach_policy_and_file_tools_and_sync_note_reaches_model() {
    use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};

    struct Guest;
    impl VmExec for Guest {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _: tokio_util::sync::CancellationToken,
        ) -> futures_util::future::BoxFuture<'a, Result<VmExecOutcome, String>> {
            assert_eq!(request.command, "cat /tmp/work/a.txt");
            Box::pin(async {
                Ok(VmExecOutcome {
                    exit_code: Some(1),
                    stdout: vec![b'x'; 20_000],
                    stderr: Vec::new(),
                    truncated: false,
                    timed_out: false,
                    cancelled: false,
                    user_cancelled: false,
                    rejected: false,
                    duration: Duration::ZERO,
                    sync_note: Some("[windagent] VM sync: conflict: a.txt".into()),
                })
            })
        }

        fn guest_cwd(&self, _: &std::path::Path) -> String {
            "/tmp/work".into()
        }
    }

    let fixture = fixture(&[("a.txt", "before\n")]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    session.set_vm_exec(Arc::new(Guest));
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        ("list_dir", json!({"path": "/tmp/work"})),
        ("read_file", json!({"path": "/tmp/work/a.txt"})),
        ("edit", json!({"path": "/tmp/work/a.txt", "old_string": "before", "new_string": "after"})),
        ("write_file", json!({"path": "/tmp/work/b.txt", "content": "two"})),
        ("apply_patch", json!({"patch": "*** Begin Patch\n*** Add File: /tmp/work/c.txt\n+literal /tmp/work/c.txt\n*** End Patch\n"})),
        ("read_many", json!({"paths": ["/tmp/work/a.txt", "b.txt"]})),
        ("grep", json!({"path": "/tmp/work/", "pattern": "after"})),
        ("read_file", json!({"path": "/etc/passwd"})),
        ("run_command", json!({"command": "cat /tmp/work/a.txt"})),
    ]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("turn");
    let root = fixture.workspace.root();
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).expect("a"),
        "after\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("b.txt")).expect("b"),
        "two"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("c.txt")).expect("c"),
        "literal /tmp/work/c.txt\n"
    );
    let text = request_text(&gateway.requests()[1]);
    for expected in [
        "> 1: after",
        "== b.txt ==\ntwo",
        "or a scratch path under /tmp (outside /tmp/work) or /var/tmp with write_file/read_file",
        "[windagent] VM sync: conflict: a.txt",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
}

#[tokio::test]
async fn vm_scratch_files_bypass_workspace_and_reject_invalid_paths() {
    use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};

    struct RecordingGuest {
        commands: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl VmExec for RecordingGuest {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _: tokio_util::sync::CancellationToken,
        ) -> futures_util::future::BoxFuture<'a, Result<VmExecOutcome, String>> {
            self.commands
                .lock()
                .expect("commands")
                .push(request.command.clone());
            let command = request.command.clone();
            Box::pin(async move {
                let mut outcome = VmExecOutcome {
                    exit_code: Some(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    truncated: false,
                    timed_out: false,
                    cancelled: false,
                    user_cancelled: false,
                    rejected: false,
                    duration: Duration::ZERO,
                    sync_note: None,
                };
                if command == "cat '/tmp/missing.py'" {
                    outcome.exit_code = Some(1);
                    outcome.stderr = b"cat: /tmp/missing.py: No such file or directory\n".to_vec();
                } else if command.starts_with("cat ") {
                    outcome.stdout = b"line1\nline2\nline3\n".to_vec();
                }
                Ok(outcome)
            })
        }

        fn guest_cwd(&self, _: &std::path::Path) -> String {
            "/tmp/work".into()
        }
    }

    let fixture = fixture(&[("a.py", "work a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    session.set_vm_exec(Arc::new(RecordingGuest {
        commands: Arc::clone(&commands),
    }));
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "write_file",
            json!({"path": "/tmp/probe.py", "content": "hello scratch\n"}),
        ),
        ("read_file", json!({"path": "/tmp/probe.py"})),
        (
            "read_file",
            json!({"path": "/tmp/probe.py", "start_line": 2, "max_lines": 1}),
        ),
        ("read_file", json!({"path": "/tmp/work/a.py"})),
        ("read_file", json!({"path": "/tmp/work-other/a.txt"})),
        (
            "write_file",
            json!({"path": "/var/tmp/sub/probe2.py", "content": "x"}),
        ),
        (
            "edit",
            json!({"path": "/tmp/probe.py", "old_string": "line1", "new_string": "changed"}),
        ),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Add File: /tmp/probe.py\n+x\n*** End Patch\n"}),
        ),
        ("read_file", json!({"path": "/etc/passwd"})),
        ("read_file", json!({"path": "/tmp/../etc/x"})),
        ("read_file", json!({"path": "/tmp/pro\u{0}be.py"})),
        ("read_file", json!({"path": "/tmp/missing.py"})),
    ]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("turn");

    let commands = commands.lock().expect("commands").clone();
    assert_eq!(commands.len(), 6, "{commands:?}");
    assert_eq!(
        commands[0],
        "mkdir -p '/tmp' && printf '%s' 'aGVsbG8gc2NyYXRjaAo=' | base64 -d > '/tmp/probe.py'"
    );
    assert_eq!(commands[1], "cat '/tmp/probe.py'");
    assert_eq!(commands[2], "cat '/tmp/probe.py'");
    assert!(
        !commands
            .iter()
            .any(|command| command.contains("/tmp/work/a.py")),
        "/tmp/work must map to the workspace, not the VM: {commands:?}"
    );
    assert!(commands.contains(&"cat '/tmp/work-other/a.txt'".to_string()));
    assert!(
        commands.contains(
            &"mkdir -p '/var/tmp/sub' && printf '%s' 'eA==' | base64 -d > '/var/tmp/sub/probe2.py'"
                .to_string()
        )
    );
    assert!(permission_events(&sink).is_empty(), "scratch must not ask");

    let text = request_text(&gateway.requests()[1]);
    for expected in [
        "- /tmp/probe.py (scratch VM, không thuộc thay đổi): 14 byte",
        "line1\nline2\nline3",
        "[đã cắt: hiển thị dòng 2-2/3; đọc tiếp bằng start_line=3]",
        "work a",
        "write the whole scratch file again with write_file",
        "or a scratch path under /tmp (outside /tmp/work) or /var/tmp with write_file/read_file",
        "not found: /tmp/missing.py",
        "No such file or directory",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }

    let root = fixture.workspace.root();
    assert!(!root.join("probe.py").exists());
    assert!(!root.join("tmp/probe.py").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("a.py")).expect("a.py"),
        "work a\n"
    );
    assert!(
        fixture.engine.changesets().iter().all(|stored| stored
            .changeset
            .ops
            .iter()
            .all(|op| !op.path.to_string_lossy().contains("probe"))),
        "scratch files must never enter a changeset"
    );
}

#[tokio::test]
async fn vm_scratch_paths_without_vm_get_new_error_text() {
    let fixture = fixture(&[("a.py", "work a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "write_file",
            json!({"path": "/tmp/probe.py", "content": "x"}),
        ),
        ("read_file", json!({"path": "/tmp/probe.py"})),
        ("read_file", json!({"path": "/tmp/work/a.py"})),
        (
            "edit",
            json!({"path": "/tmp/probe.py", "old_string": "a", "new_string": "b"}),
        ),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Add File: /tmp/probe.py\n+x\n*** End Patch\n"}),
        ),
    ]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("turn");

    let text = request_text(&gateway.requests()[1]);
    for expected in [
        "use a path relative to the workspace root",
        "scratch files under /tmp are only available in VM sessions",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
    let root = fixture.workspace.root();
    assert!(!root.join("probe.py").exists());
    assert!(!root.join("tmp/probe.py").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("a.py")).expect("a.py"),
        "work a\n"
    );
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
                && *cause == windagent_gateway_api::RoutingCause::Failover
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
        .set_model(windagent_types::ModelRef::auto())
        .await
        .expect("set auto model");

    let gateway = ScriptedGateway::new();
    gateway.push_auto(Ok(windagent_gateway::AutoResolution {
        chosen: model_ref("auto-picked"),
        protocol: windagent_gateway_api::Protocol::OpenaiChat,
        tier: windagent_gateway_api::ModelTier::Standard,
        task_type: "edit".to_string(),
        source: windagent_gateway_api::RoutingSource::DecisionModel,
        classifier: Some(windagent_types::ModelRef {
            provider_id: windagent_types::ProviderId::from("ollama"),
            model_id: windagent_types::ModelId::from("tev1:4b-q4_K_M"),
        }),
        confidence: Some("0.92".to_string()),
        latency_ms: 88,
        note: None,
        fallback_models: Vec::new(),
        route: None,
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
                    cause: windagent_gateway_api::RoutingCause::Auto,
                    tier: Some(windagent_gateway_api::ModelTier::Standard),
                    task_type: Some(task),
                    source: windagent_gateway_api::RoutingSource::DecisionModel,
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
    gateway.push(vec![Err(
        windagent_gateway::GatewayError::BudgetExhausted { budget: None },
    )]);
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

struct BudgetParkGuard {
    key: String,
}

impl windagent_agent::session::permission::BackgroundGuard for BudgetParkGuard {
    fn on_decision<'a>(
        &'a self,
        _session: &'a windagent_agent::session::Session,
        _action: &'a windagent_policy::Action,
        _decision: &'a windagent_policy::Decision,
        _args: &'a serde_json::Value,
        _tool: &'a str,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict>
    {
        Box::pin(async { windagent_agent::session::permission::BackgroundVerdict::Allow })
    }

    fn on_budget_exhausted<'a>(
        &'a self,
        budget: Option<&'a windagent_gateway_api::Budget>,
        reason: &'a str,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict>
    {
        Box::pin(async move {
            let Some(budget) = budget else {
                return windagent_agent::session::permission::BackgroundVerdict::Allow;
            };
            windagent_agent::session::permission::BackgroundVerdict::NeedsApproval(
                windagent_run_api::PendingApproval {
                    category: windagent_policy_api::PermissionCategory::Budget,
                    reason: reason.to_string(),
                    details: budget.id.clone(),
                    action_key: self.key.clone(),
                },
            )
        })
    }
}

#[tokio::test]
async fn background_budget_denial_records_budget_pending_approval() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_background_options(windagent_agent::session::permission::BackgroundOptions {
        guard: Arc::new(BudgetParkGuard {
            key: "stable-budget-key".to_string(),
        }),
        step_limit: 8,
        token_limit: 0,
        usage: Arc::default(),
    });
    let budget = windagent_gateway_api::Budget {
        id: "eng".to_string(),
        scope: windagent_gateway_api::BudgetScope::Department,
        provider_id: None,
        scope_id: Some("eng".to_string()),
        period: windagent_gateway_api::BudgetPeriod::Day,
        limit_usd: "50".to_string(),
    };
    let gateway = ScriptedGateway::new();
    gateway.push(vec![Err(
        windagent_gateway::GatewayError::BudgetExhausted {
            budget: Some(Box::new(budget)),
        },
    )]);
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
    let pending = session
        .take_background_pending()
        .expect("budget pending recorded");
    assert_eq!(
        pending.category,
        windagent_policy_api::PermissionCategory::Budget
    );
    assert_eq!(pending.action_key, "stable-budget-key");
}

#[tokio::test]
async fn spend_scope_is_populated_for_company_context_and_none_for_chat() {
    let chat_fixture = fixture(&[]);
    let (chat, _sink) = new_session(&chat_fixture, "mock-1").await;
    let chat_gateway = ScriptedGateway::new();
    chat_gateway.push(text_reply("hi"));
    let turn = chat.prompt(prompt_text(&chat), None).await.expect("prompt");
    let outcome = chat
        .run_turn(&turn, Arc::new(chat_gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert!(
        chat_gateway.requests()[0].spend_scope.is_none(),
        "chat sessions carry no spend scope"
    );

    let company_fixture = fixture(&[]);
    let (company, _sink) = new_session(&company_fixture, "mock-1").await;
    company.set_company_context(windagent_agent::session::CompanyContext {
        text: "## Company".to_string(),
        department_id: Some("eng".to_string()),
        project_id: Some("proj-1".to_string()),
        employee_id: Some("eng-1".to_string()),
        task_id: Some("task-1".to_string()),
        goal_id: Some("goal-1".to_string()),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
    });
    let company_gateway = ScriptedGateway::new();
    company_gateway.push(text_reply("hi"));
    let turn = company
        .prompt(prompt_text(&company), None)
        .await
        .expect("prompt");
    let outcome = company
        .run_turn(&turn, Arc::new(company_gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    let scope = company_gateway.requests()[0]
        .spend_scope
        .clone()
        .expect("company spend scope");
    assert_eq!(scope.department_id.as_deref(), Some("eng"));
    assert_eq!(scope.project_id.as_deref(), Some("proj-1"));
    assert_eq!(scope.employee_id.as_deref(), Some("eng-1"));
    assert_eq!(scope.task_id.as_deref(), Some("task-1"));
    assert_eq!(scope.goal_id.as_deref(), Some("goal-1"));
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
        windagent_types::ErrorCode::WorkspaceBusy {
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
    manifest: windagent_agent_api::tool::ToolManifest,
    executed: Arc<AtomicBool>,
}

impl ProbeTool {
    fn new() -> Self {
        Self {
            manifest: windagent_agent_api::tool::ToolManifest {
                name: "probe".to_string(),
                description: "Probe test tool".to_string(),
                parameters: json!({"type": "object", "additionalProperties": false}),
                kind: windagent_session_api::ToolKind::Other,
                default_policy: windagent_agent_api::tool::DefaultPolicy::Auto,
            },
            executed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl windagent_agent_api::tool::Tool for ProbeTool {
    fn manifest(&self) -> &windagent_agent_api::tool::ToolManifest {
        &self.manifest
    }

    fn execute<'a>(
        &'a self,
        _ctx: &'a windagent_agent_api::tool::ToolContext,
        _args: serde_json::Value,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent_api::tool::ToolOutcome> {
        self.executed.store(true, Ordering::SeqCst);
        Box::pin(async { windagent_agent_api::tool::ToolOutcome::ok("executed") })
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
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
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

/// The provider bills thinking sent back for a cut reply but the model does not
/// read it there, so the nudge carries its end.
#[tokio::test]
async fn a_reply_cut_while_thinking_hands_the_end_of_the_thinking_back() {
    let cut = |text: String| {
        vec![
            ok(ModelEvent::ReasoningDelta {
                text,
                signature: None,
            }),
            ok(ModelEvent::Finish {
                reason: FinishReason::Length,
            }),
        ]
    };
    let long: String = (0..6000).map(|step| format!("bước {step}; ")).collect();
    let looping = "so the answer must be checked again, wait. ".repeat(500);
    for (thinking, expected) in [
        (
            "the rule is n mod 7".to_string(),
            Some("the rule is n mod 7"),
        ),
        (long, Some("bước 5999;")),
        (looping, None),
    ] {
        let fixture = fixture(&[("a.txt", "a\n")]);
        let (session, _sink) = new_session(&fixture, "mock-1").await;
        let gateway = ScriptedGateway::new();
        gateway.push(cut(thinking));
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
        let nudge = request_text(&gateway.requests()[1]);
        assert!(nudge.contains("while still thinking"), "{nudge}");
        assert_eq!(nudge.contains("<your_last_thinking>"), expected.is_some());
        if let Some(expected) = expected {
            assert!(nudge.contains(expected));
        }
        assert!(!nudge.contains("bước 5; "), "only the end is copied");
        assert!(nudge.len() < 40 * 1024, "{}", nudge.len());
    }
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
    let limited_sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let limited = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("mock-1"),
        title: Some("limited".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink: limited_sink,
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.temp_root().join("limited.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: Some(2),
        summary_model: None,
        mode: None,
        context: None,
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

struct CountingTool {
    manifest: windagent_agent_api::tool::ToolManifest,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl CountingTool {
    fn new(name: &str) -> Self {
        Self {
            manifest: windagent_agent_api::tool::ToolManifest {
                name: name.to_string(),
                description: "Counts invocations".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                kind: windagent_session_api::ToolKind::Read,
                default_policy: windagent_agent_api::tool::DefaultPolicy::Auto,
            },
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

impl windagent_agent_api::tool::Tool for CountingTool {
    fn manifest(&self) -> &windagent_agent_api::tool::ToolManifest {
        &self.manifest
    }

    fn execute<'a>(
        &'a self,
        _ctx: &'a windagent_agent_api::tool::ToolContext,
        _args: serde_json::Value,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent_api::tool::ToolOutcome> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { windagent_agent_api::tool::ToolOutcome::ok(format!("ran-{count}")) })
    }
}

#[tokio::test]
async fn stream_retry_recovers_after_mid_stream_timeout_and_discards_partial_history() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session.set_stream_retry_budget(Duration::from_secs(5));
    session.set_stream_retry_backoff(Duration::from_millis(5), Duration::from_millis(20));
    let counter = Arc::new(CountingTool::new("count_once"));
    session.register_tool(counter.clone()).expect("register");

    let gateway = ScriptedGateway::new();
    // Attempt 1: yields partial text + half-built tool call, then mid-stream Timeout.
    gateway.push(vec![
        ok(ModelEvent::TextDelta(
            "PARTIAL_FRAGMENT_MUST_NOT_BE_SENT".to_string(),
        )),
        ok(ModelEvent::ToolCallStart {
            index: 0,
            id: "call-broken".to_string(),
            name: "count_once".to_string(),
        }),
        ok(ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{\"half\":".to_string(),
        }),
        Err(windagent_gateway::GatewayError::Timeout),
    ]);
    // Attempt 2 (retry of step 1): succeeds and returns a clean tool call.
    gateway.push(tool_calls(&[("count_once", json!({}))]));
    // Step 2 (after tool result): final answer.
    gateway.push(text_reply("Hoàn tất."));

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
    assert_eq!(
        counter.calls.load(Ordering::SeqCst),
        1,
        "tool must execute exactly once"
    );

    let requests = gateway.requests();
    assert_eq!(requests.len(), 3, "failed attempt + retry + post-tool step");
    assert_eq!(
        requests[0].messages, requests[1].messages,
        "retry must send the exact same conversation history"
    );
    for (idx, req) in requests.iter().enumerate() {
        let rendered = request_text(req);
        assert!(
            !rendered.contains("PARTIAL_FRAGMENT_MUST_NOT_BE_SENT"),
            "request {idx} leaked partial text from failed attempt: {rendered}"
        );
        assert!(
            !rendered.contains("call-broken"),
            "request {idx} leaked partial tool call from failed attempt: {rendered}"
        );
    }

    // UI received completion for the partial streamed item without adding it to model history.
    let updates = sink.updates();
    let partial_item_id = updates
        .iter()
        .find_map(|update| match &update.update {
            SessionUpdate::AgentMessageChunk { item_id, text }
                if text.contains("PARTIAL_FRAGMENT_MUST_NOT_BE_SENT") =>
            {
                Some(item_id.clone())
            }
            _ => None,
        })
        .expect("partial text chunk emitted to UI");
    assert!(
        updates.iter().any(|update| matches!(
            &update.update,
            SessionUpdate::ItemCompleted { item_id, .. } if *item_id == partial_item_id
        )),
        "partial UI item must be completed before retry"
    );

    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    let started: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["type"] == "model_call_started")
        .collect();
    let finished: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["type"] == "model_call_finished")
        .collect();
    assert_eq!(started.len(), 3);
    assert_eq!(finished.len(), 3);
    assert_eq!(finished[0]["payload"]["stop_reason"], "error");
    assert!(
        finished[0]["payload"]["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("model stream idle timeout")),
        "failed attempt record: {:?}",
        finished[0]
    );
    assert_eq!(finished[1]["payload"]["stop_reason"], "tool_calls");
    assert_eq!(finished[2]["payload"]["stop_reason"], "stop");
    assert_ne!(
        started[0]["payload"]["call_id"], started[1]["payload"]["call_id"],
        "retry must emit a fresh call_id"
    );

    // Reloading the session must also keep the discarded fragment out of model history.
    let reloaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("reload session");
    let reloaded_items = reloaded.items().expect("reloaded items");
    assert!(
        reloaded_items.iter().all(|(_, item)| !item
            .text_preview()
            .contains("PARTIAL_FRAGMENT_MUST_NOT_BE_SENT")),
        "reloaded history must not contain failed stream fragment: {reloaded_items:?}"
    );
}

/// Workers retry a dropped stream a fixed number of times, however long it ran.
#[tokio::test]
async fn stream_retry_attempts_are_bounded_and_skip_an_exhausted_quota() {
    use windagent_gateway::GatewayError;
    let dropped = || {
        vec![
            ok(ModelEvent::TextDelta("partial".to_string())),
            Err(GatewayError::Server { status: 502 }),
        ]
    };
    let quota = || {
        vec![Err(GatewayError::QuotaExceeded {
            retry_after: Duration::ZERO,
            detail: Box::default(),
        })]
    };
    for (failures, expected, calls) in [
        (vec![dropped(), dropped()], TurnState::Completed, 3),
        (
            vec![dropped(), dropped(), dropped(), dropped()],
            TurnState::Failed,
            4,
        ),
        (vec![quota()], TurnState::Failed, 1),
    ] {
        let fixture = fixture(&[]);
        let (session, _sink) = new_session(&fixture, "mock-1").await;
        session.set_stream_retry_attempts(3);
        session.set_stream_retry_backoff(Duration::from_millis(1), Duration::from_millis(5));
        let gateway = ScriptedGateway::new();
        for failure in failures {
            gateway.push(failure);
        }
        gateway.push(text_reply("Hoàn tất."));
        let turn = session
            .prompt(prompt_text(&session), None)
            .await
            .expect("prompt");
        let outcome = session
            .run_turn(&turn, Arc::new(gateway.clone()))
            .await
            .expect("run turn");
        assert_eq!(outcome.state, expected);
        assert_eq!(gateway.requests().len(), calls);
    }
}

#[tokio::test]
async fn stream_retry_budget_is_opt_in() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    assert_eq!(
        session.stream_retry_budget(),
        None,
        "interactive sessions fail fast unless the host opts in"
    );
    session.set_stream_retry_budget(Duration::from_secs(600));
    assert_eq!(
        session.stream_retry_budget(),
        Some(Duration::from_secs(600))
    );

    // A loaded session gets the same default.
    session.flush().await.expect("flush");
    session.close().await.expect("close");
    let loaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("load");
    assert_eq!(loaded.stream_retry_budget(), None);
}

#[tokio::test]
async fn stream_retry_budget_zero_fails_turn_on_mid_stream_timeout_legacy() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_stream_retry_budget(Duration::ZERO);
    let counter = Arc::new(CountingTool::new("count_once"));
    session.register_tool(counter.clone()).expect("register");

    let gateway = ScriptedGateway::new();
    gateway.push(vec![
        ok(ModelEvent::TextDelta("partial".to_string())),
        Err(windagent_gateway::GatewayError::Timeout),
    ]);
    gateway.push(tool_calls(&[("count_once", json!({}))]));
    gateway.push(text_reply("Hoàn tất."));

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "error");
    assert_eq!(gateway.call_count(), 1, "legacy budget=0 must not retry");
    assert_eq!(counter.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stream_retry_skips_non_transient_errors_and_honors_budget_and_cancel() {
    // 1. Non-transient 400 error is never retried even with a retry budget.
    let fixture_client = fixture(&[]);
    let (session_client, _) = new_session(&fixture_client, "mock-1").await;
    session_client.set_stream_retry_budget(Duration::from_secs(5));
    session_client.set_stream_retry_backoff(Duration::from_millis(5), Duration::from_millis(10));
    let gw_client = ScriptedGateway::new();
    gw_client.push(vec![Err(windagent_gateway::GatewayError::Client {
        status: 400,
        body: "bad request".to_string(),
    })]);
    let turn = session_client
        .prompt(prompt_text(&session_client), None)
        .await
        .expect("prompt");
    let outcome = session_client
        .run_turn(&turn, Arc::new(gw_client.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(gw_client.call_count(), 1);

    // 2. Budget exhausted fails the turn with the standard error message.
    let fixture_budget = fixture(&[]);
    let (session_budget, _) = new_session(&fixture_budget, "mock-1").await;
    session_budget.set_stream_retry_budget(Duration::from_millis(80));
    session_budget.set_stream_retry_backoff(Duration::from_millis(30), Duration::from_millis(60));
    let gw_budget = ScriptedGateway::new();
    for _ in 0..20 {
        gw_budget.push(vec![Err(windagent_gateway::GatewayError::Timeout)]);
    }
    let turn = session_budget
        .prompt(prompt_text(&session_budget), None)
        .await
        .expect("prompt");
    let outcome = session_budget
        .run_turn(&turn, Arc::new(gw_budget.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|err| err.contains("Provider trả lỗi: model stream idle timeout")),
        "unexpected error: {:?}",
        outcome.error
    );

    // 3. Cancellation during the retry backoff wait ends the turn promptly.
    let fixture_cancel = fixture(&[]);
    let (session_cancel, _) = new_session(&fixture_cancel, "mock-1").await;
    session_cancel.set_stream_retry_budget(Duration::from_secs(60));
    session_cancel.set_stream_retry_backoff(Duration::from_secs(30), Duration::from_secs(60));
    let gw_cancel = ScriptedGateway::new();
    for _ in 0..50 {
        gw_cancel.push(vec![Err(windagent_gateway::GatewayError::Timeout)]);
    }
    let turn = session_cancel
        .prompt(prompt_text(&session_cancel), None)
        .await
        .expect("prompt");
    let session_for_cancel = Arc::clone(&session_cancel);
    let turn_for_cancel = turn.clone();
    let gw_for_poll = gw_cancel.clone();
    tokio::spawn(async move {
        wait_for(Duration::from_secs(2), || gw_for_poll.call_count() >= 1).await;
        let _ = session_for_cancel.cancel(Some(&turn_for_cancel)).await;
    });
    let started = std::time::Instant::now();
    let outcome = session_cancel
        .run_turn(&turn, Arc::new(gw_cancel.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn system_prompt_is_stable_within_a_turn_after_agents_md_changes() {
    // M4 P1.3: snapshot chụp một lần ở đầu lượt; sửa AGENTS.md giữa lượt (qua
    // write_file) không đổi system cho tới lượt kế, khi đó snapshot chụp lại.
    let fixture = fixture(&[
        ("AGENTS.md", "ORIGINAL_AGENTS_SENTINEL\n"),
        ("src/lib.rs", "pub fn x() {}\n"),
    ]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    // Đọc trước để ghi đè được phép (write_file đòi version đã nhớ), rồi ghi
    // AGENTS.md mới ngay giữa lượt.
    gateway.push(tool_calls(&[("read_file", json!({"path": "AGENTS.md"}))]));
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "AGENTS.md", "content": "CHANGED_AGENTS_SENTINEL\n"}),
    )]));
    gateway.push(text_reply("done one"));
    gateway.push(text_reply("done two"));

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
    assert_eq!(requests.len(), 3, "read step + write step + final step");
    for pair in requests.windows(2) {
        assert_eq!(
            pair[0].system, pair[1].system,
            "system must be byte-identical within the turn"
        );
    }
    for (index, request) in requests.iter().enumerate() {
        assert!(
            request.system.contains("ORIGINAL_AGENTS_SENTINEL"),
            "request {index} must keep the turn snapshot:\n{}",
            request.system
        );
        assert!(
            !request.system.contains("CHANGED_AGENTS_SENTINEL"),
            "request {index} must not re-read AGENTS.md mid-turn:\n{}",
            request.system
        );
    }

    let turn2 = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt 2");
    let outcome2 = session
        .run_turn(&turn2, Arc::new(gateway.clone()))
        .await
        .expect("run turn 2");
    assert_eq!(outcome2.state, TurnState::Completed);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[3].system.contains("CHANGED_AGENTS_SENTINEL"),
        "next turn must recapture the changed AGENTS.md:\n{}",
        requests[3].system
    );
}

// M4 P5.6: candidate_select qua đường loop thật với fake VM - matrix theo
// thứ tự checkout/probe, pristine một lần, khôi phục branch gốc ở cuối.
#[tokio::test]
async fn candidate_select_runs_matrix_in_fake_vm_and_restores_branch() {
    use std::sync::Mutex;

    use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};

    struct CandidateGuest {
        commands: Arc<Mutex<Vec<String>>>,
        current: Arc<Mutex<String>>,
    }

    impl CandidateGuest {
        fn outcome(exit_code: i32, stdout: &str) -> VmExecOutcome {
            VmExecOutcome {
                exit_code: Some(exit_code),
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
                truncated: false,
                timed_out: false,
                cancelled: false,
                user_cancelled: false,
                rejected: false,
                duration: Duration::ZERO,
                sync_note: None,
            }
        }
    }

    impl VmExec for CandidateGuest {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _: tokio_util::sync::CancellationToken,
        ) -> futures_util::future::BoxFuture<'a, Result<VmExecOutcome, String>> {
            let command = request.command.clone();
            self.commands
                .lock()
                .expect("commands lock")
                .push(command.clone());
            let outcome = if command == "git status --short" {
                Self::outcome(0, "")
            } else if command.contains("HEAD=%s") {
                Self::outcome(
                    0,
                    "HEAD=1111111111111111111111111111111111111111\nBRANCH=main\n",
                )
            } else if command.contains("git diff --numstat") {
                Self::outcome(0, "2\t1\tsrc/a.rs\n")
            } else if command.starts_with("git checkout") {
                let guest = command
                    .split_whitespace()
                    .filter_map(|token| {
                        let token = token.trim_matches('\'');
                        (!token.is_empty() && !matches!(token, "git" | "checkout" | "--quiet"))
                            .then(|| token.to_string())
                    })
                    .next_back()
                    .unwrap_or_default();
                *self.current.lock().expect("current lock") = guest;
                Self::outcome(0, "")
            } else {
                let current = self.current.lock().expect("current lock").clone();
                match current.as_str() {
                    "base-ref" => Self::outcome(1, "red on pristine\n"),
                    "candidate-b" => Self::outcome(1, "still red\n"),
                    _ => Self::outcome(0, "probe ok\n"),
                }
            };
            Box::pin(async move { Ok(outcome) })
        }

        fn guest_cwd(&self, _: &std::path::Path) -> String {
            "/tmp/work".into()
        }
    }

    let fixture = fixture(&[("src/a.rs", "x\n")]);
    // candidate_select chỉ có trong hồ sơ Autonomous: phiên Normal bị lọc
    // khỏi registry ngay lúc dựng (đúng như tool không tồn tại ở đó).
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("mock-1"),
        title: Some("candidate-select".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.log_path.clone()),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode: Some(windagent_session_api::SessionMode::Autonomous),
        context: None,
    })
    .await
    .expect("autonomous session");
    let commands = Arc::new(Mutex::new(Vec::new()));
    session.set_vm_exec(Arc::new(CandidateGuest {
        commands: Arc::clone(&commands),
        current: Arc::new(Mutex::new("main".to_string())),
    }));
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "candidate_select",
        json!({
            "candidates": [
                {"label": "A", "git_ref": "candidate-a"},
                {"label": "B", "git_ref": "candidate-b"}
            ],
            "probes": [{"id": "R1", "command": "python3 /tmp/probe_r1.py"}],
            "pristine": "base-ref"
        }),
    )]));
    // Autonomous finish pipeline bounce câu trả lời trần tới khi hết lượt
    // (submit nudge + workflow/review caps); lặp lại cùng text cho qua.
    for _ in 0..8 {
        gateway.push(text_reply("theo winner A"));
    }

    let turn = session
        .prompt(prompt_text(&session), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let text = request_text(&gateway.requests()[1]);
    assert!(text.contains("CANDIDATE_SELECT winner=A"), "{text}");
    assert!(
        text.contains("CANDIDATE_SELECT winner=A\nCANDIDATE_SELECT applied="),
        "applied line must follow winner: {text}"
    );

    let recorded = commands.lock().expect("commands").clone();
    let checkout_a = recorded
        .iter()
        .position(|command| command.contains("git checkout") && command.contains("candidate-a"))
        .expect("checkout A");
    let checkout_b = recorded
        .iter()
        .position(|command| command.contains("git checkout") && command.contains("candidate-b"))
        .expect("checkout B");
    let checkout_pristine = recorded
        .iter()
        .position(|command| command.contains("git checkout") && command.contains("base-ref"))
        .expect("checkout pristine");
    let restore = recorded
        .iter()
        .rposition(|command| command.contains("git checkout") && command.contains("main"))
        .expect("restore branch");
    assert!(checkout_a < checkout_b && checkout_b < checkout_pristine);
    assert!(checkout_pristine < restore, "{recorded:?}");
    assert!(
        recorded
            .last()
            .is_some_and(|command| command.contains("'main'")),
        "lệnh guest cuối phải khôi phục branch gốc: {recorded:?}"
    );
}
