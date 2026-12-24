//! F3 (TASK-G5-004) integration tests: mode gate, `write_plan`, turn-end
//! plan coalescing, `<proposed_plan>` fallback, spec `tasks.md` blocking,
//! shared integration points (extra segments & tool hooks), and session replay.

use windagent_agent_testkit as common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionLoadParams, SessionParams};
use windagent_agent_api::error::SessionError;
use windagent_agent_api::hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput, ToolHookRunner,
};
use windagent_agent_context::window::{SystemExtraSegments, build_system_extra};
use windagent_gateway::{FinishReason, ModelEvent};
use windagent_session_api::{
    ContentBlock, ModeSource, SessionMode, SessionUpdate, SpecTaskStatus, TurnState,
};

async fn new_session_with_mode(
    fixture: &Fixture,
    model: &str,
    mode: Option<SessionMode>,
) -> (Arc<Session>, Arc<windagent_agent_api::sink::MemorySink>) {
    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref(model),
        title: Some("mode-test".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.log_path.clone()),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode,
        context: None,
    })
    .await
    .expect("create session");
    (session, sink)
}

fn prompt_blocks(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
    }]
}

#[tokio::test]
async fn plan_and_spec_modes_block_mutating_tools_without_permission_prompt_and_allow_reads() {
    for mode in [SessionMode::Plan, SessionMode::Spec] {
        let fixture = fixture(&[("README.md", "hello plan\n")]);
        let (session, sink) = new_session_with_mode(&fixture, "mock-1", Some(mode)).await;
        let gateway = ScriptedGateway::new();
        gateway.push(tool_calls(&[
            ("read_file", json!({"path": "README.md"})),
            (
                "edit_file",
                json!({"path": "README.md", "old_text": "hello", "new_text": "bye"}),
            ),
            (
                "write_file",
                json!({"path": "new.txt", "content": "nope"}),
            ),
            (
                "apply_patch",
                json!({"patch": "*** Begin Patch\n*** Add File: p.txt\n+x\n*** End Patch\n"}),
            ),
            (
                "run_command",
                json!({"command": "Remove-Item README.md", "shell": "pwsh"}),
            ),
            ("run_command", json!({"command": "cat README.md"})),
            // Arguments tool.actions() rejects (unknown shell) still get the
            // plan/spec reason, not an argument or Git Bash error.
            (
                "run_command",
                json!({"command": "cat README.md", "shell": "zsh"}),
            ),
            (
                "spawn_agent",
                json!({"agent": "codex", "task": "edit files", "isolation": "shared"}),
            ),
            // write_plan attempting to escape the allowed spec root must also be refused.
            (
                "write_plan",
                json!({"kind": "spec", "spec_id": "../escape", "file": "tasks", "content": "- [ ] T1 x"}),
            ),
            (
                "write_plan",
                json!({"kind": "spec", "spec_id": "ok-spec", "file": "../../outside.md", "content": "x"}),
            ),
        ]));
        gateway.push(text_reply("Hoàn tất khảo sát."));

        let turn = session
            .prompt(prompt_blocks("Khảo sát mã nguồn"), None)
            .await
            .expect("prompt");
        let outcome = session
            .run_turn(&turn, Arc::new(gateway.clone()))
            .await
            .expect("run turn");
        assert_eq!(outcome.state, TurnState::Completed);

        // No permission prompts were raised for any blocked tool.
        assert!(
            permission_events(&sink).is_empty(),
            "mode {mode:?} must not emit permission prompts for gated tools"
        );

        // Workspace files were not mutated.
        assert_eq!(
            std::fs::read_to_string(fixture.workspace.root().join("README.md")).expect("readme"),
            "hello plan\n"
        );
        assert!(!fixture.workspace.root().join("new.txt").exists());
        assert!(!fixture.workspace.root().join("p.txt").exists());

        // Mode prompt instructions were sent to the model on step 1.
        let requests = gateway.requests();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].system.contains("Shell mặc định là Git Bash"));
        assert!(
            requests[0].system.contains("write_plan"),
            "mode {mode:?} system prompt must instruct write_plan: {}",
            requests[0].system
        );

        // Step 2 received read_file success and errors for all blocked calls.
        let step2_results: Vec<(String, bool, String)> = requests[1]
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                windagent_gateway::Part::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                } => Some((tool_call_id.clone(), *is_error, content.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(step2_results.len(), 10);
        let run_command_results: Vec<_> = step2_results
            .iter()
            .filter(|(id, _, _)| id.contains("run_command"))
            .collect();
        assert_eq!(run_command_results.len(), 3);
        for (_, is_err, body) in run_command_results {
            assert!(
                *is_err && body.contains("không cho phép chạy lệnh shell"),
                "run_command must be refused with the mode reason in {mode:?}: {body}"
            );
        }
        assert!(
            step2_results
                .iter()
                .any(|(id, is_err, body)| id.contains("read_file")
                    && !is_err
                    && body.contains("hello plan")),
            "read_file must succeed in {mode:?}: {step2_results:?}"
        );
        for blocked in [
            "edit_file",
            "write_file",
            "apply_patch",
            "run_command",
            "spawn_agent",
            "write_plan",
        ] {
            assert!(
                step2_results
                    .iter()
                    .any(|(id, is_err, _)| id.contains(blocked) && *is_err),
                "{blocked} must return tool error in {mode:?}: {step2_results:?}"
            );
        }
        // External agent claim must have been released when spawn_agent was gated.
        assert!(!session.external_agent_used("codex"));
    }
}

#[tokio::test]
async fn two_write_plan_calls_in_one_turn_coalesce_to_one_plan_proposed() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let (session, sink) = new_session_with_mode(&fixture, "mock-1", Some(SessionMode::Plan)).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "write_plan",
        json!({
            "title": "First Draft",
            "body": "- [ ] Step 1"
        }),
    )]));
    gateway.push(tool_calls(&[(
        "write_plan",
        json!({
            "title": "Final Plan",
            "body": "- [ ] Step A\n- [ ] Step B"
        }),
    )]));
    // Even if the final assistant text also includes a <proposed_plan> tag,
    // tag fallback must NOT override write_plan.
    gateway.push(text_reply(
        "Đã ghi kế hoạch.\n<proposed_plan>\n# Ignored Fallback\n</proposed_plan>",
    ));

    let turn = session
        .prompt(prompt_blocks("Lập kế hoạch"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Exactly one PlanProposed emitted at turn end, containing the second plan.
    let proposed: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::PlanProposed {
                plan_id,
                path,
                title,
                text,
            } => Some((plan_id, path, title, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        proposed.len(),
        1,
        "expected exactly one PlanProposed: {proposed:?}"
    );
    let (plan_id, path, title, text) = &proposed[0];
    assert_eq!(plan_id.len(), 26, "plan_id should be ULID: {plan_id}");
    assert_eq!(path, &format!(".windagent/plans/{plan_id}.md"));
    assert_eq!(title.as_deref(), Some("Final Plan"));
    assert!(text.contains("Step A") && text.contains("Step B"), "{text}");
    assert!(!text.contains("Ignored Fallback"), "{text}");

    // The file exists on disk under .windagent/plans and .gitignore was created.
    let on_disk = std::fs::read_to_string(fixture.workspace.root().join(path)).expect("plan file");
    assert_eq!(&on_disk, text);
    assert!(
        fixture
            .workspace
            .root()
            .join(".windagent/.gitignore")
            .is_file()
    );

    // write_plan tool result is NOT wrapped in <untrusted> (DES-G5-014) and carries {plan_id, path, task_count}.
    let requests = gateway.requests();
    let second_req_results: Vec<String> = requests[2]
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            windagent_gateway::Part::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(second_req_results.len(), 2);
    for raw in &second_req_results {
        assert!(
            !raw.contains("<untrusted"),
            "write_plan must not be untrusted-wrapped: {raw}"
        );
        let parsed: Value = serde_json::from_str(raw).expect("valid JSON result");
        assert!(parsed["plan_id"].as_str().is_some());
        assert!(parsed["path"].as_str().is_some());
        assert!(parsed["task_count"].as_u64().is_some());
    }
    let last_res: Value = serde_json::from_str(&second_req_results[1]).expect("json");
    assert_eq!(last_res["plan_id"].as_str(), Some(plan_id.as_str()));
    assert_eq!(last_res["task_count"].as_u64(), Some(2));
}

#[tokio::test]
async fn proposed_plan_tag_fallback_works_only_when_write_plan_not_called() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session_with_mode(&fixture, "mock-1", Some(SessionMode::Plan)).await;
    let gateway = ScriptedGateway::new();
    // Stream tag split across multiple deltas.
    gateway.push(vec![
        ok(ModelEvent::TextDelta(
            "Dưới đây là đề xuất:\n<propo".to_string(),
        )),
        ok(ModelEvent::TextDelta(
            "sed_plan>\n# Fallback Plan\n- [ ] Task 1\n</proposed_plan>\nBạn duyệt nhé."
                .to_string(),
        )),
        ok(ModelEvent::Finish {
            reason: FinishReason::Stop,
        }),
    ]);

    let turn = session
        .prompt(prompt_blocks("Lập plan"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let proposed: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::PlanProposed {
                plan_id,
                path,
                title,
                text,
            } => Some((plan_id, path, title, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        proposed.len(),
        1,
        "expected 1 PlanProposed from tag fallback"
    );
    assert_eq!(proposed[0].2.as_deref(), Some("Fallback Plan"));
    assert!(proposed[0].3.contains("Task 1"));
    assert!(fixture.workspace.root().join(&proposed[0].1).is_file());

    // Final assistant message has the <proposed_plan> block stripped.
    let (_, final_text) = session
        .final_assistant_message()
        .expect("final msg")
        .expect("present");
    assert!(!final_text.contains("<proposed_plan>"), "{final_text}");
    assert!(final_text.contains("Dưới đây là đề xuất:"), "{final_text}");
    assert!(final_text.contains("Bạn duyệt nhé."), "{final_text}");

    // Unclosed <proposed_plan> is treated as plain text and produces no plan.
    gateway.push(text_reply("Nháp <proposed_plan>\n# Unclosed"));
    let turn2 = session
        .prompt(prompt_blocks("Lượt 2"), None)
        .await
        .expect("prompt 2");
    let outcome2 = session
        .run_turn(&turn2, Arc::new(gateway))
        .await
        .expect("run turn 2");
    assert_eq!(outcome2.state, TurnState::Completed);
    assert_eq!(
        session.proposed_plans().expect("plans").len(),
        1,
        "unclosed tag must not create a second plan"
    );
    let (_, text2) = session
        .final_assistant_message()
        .expect("final msg 2")
        .expect("present");
    assert!(
        text2.contains("<proposed_plan>"),
        "unclosed tag stays literal: {text2}"
    );
}

#[tokio::test]
async fn proposed_plan_tag_is_plain_text_outside_plan_mode() {
    for mode in [SessionMode::Normal, SessionMode::Spec] {
        let fixture = fixture(&[]);
        let (session, sink) = new_session_with_mode(&fixture, "mock-1", Some(mode)).await;
        let gateway = ScriptedGateway::new();
        gateway.push(text_reply(
            "Ví dụ thẻ:\n<proposed_plan>\n# Not A Plan\n</proposed_plan>\nHết.",
        ));
        let turn = session
            .prompt(prompt_blocks("Giải thích thẻ"), None)
            .await
            .expect("prompt");
        let outcome = session
            .run_turn(&turn, Arc::new(gateway))
            .await
            .expect("run turn");
        assert_eq!(outcome.state, TurnState::Completed);
        assert!(
            !sink
                .updates()
                .into_iter()
                .any(|n| matches!(n.update, SessionUpdate::PlanProposed { .. })),
            "no PlanProposed in {mode:?}"
        );
        assert!(
            !fixture
                .workspace
                .root()
                .join(".windagent")
                .join("plans")
                .exists(),
            "no plan file in {mode:?}"
        );
        let (_, text) = session
            .final_assistant_message()
            .expect("final msg")
            .expect("present");
        assert!(text.contains("<proposed_plan>"), "{mode:?}: {text}");
    }
}

#[tokio::test]
async fn spec_tasks_md_with_checked_unmet_dependency_sets_blocked_and_warns() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session_with_mode(&fixture, "mock-1", Some(SessionMode::Spec)).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "write_plan",
        json!({
            "kind": "spec",
            "file": "requirements",
            "content": "# Auth Spec\n\nRequirements here."
        }),
    )]));
    gateway.push(tool_calls(&[(
        "write_plan",
        json!({
            "kind": "spec",
            "spec_id": "auth-spec",
            "file": "tasks",
            "content": "- [ ] T1 First step\n- [x] T2 Second step (depends: T1)\n"
        }),
    )]));
    gateway.push(text_reply("Đã ghi spec."));

    let turn = session
        .prompt(prompt_blocks("Viết spec"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Check SpecUpdated carries T2 as Pending + blocked: true.
    let spec_updates: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::SpecUpdated { spec_id, tasks, .. } => Some((spec_id, tasks)),
            _ => None,
        })
        .collect();
    let (spec_id, tasks) = spec_updates.last().expect("SpecUpdated");
    assert_eq!(spec_id, "auth-spec");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].id, "T1");
    assert_eq!(tasks[0].status, SpecTaskStatus::Pending);
    assert!(!tasks[0].blocked);
    assert_eq!(tasks[1].id, "T2");
    assert_eq!(tasks[1].status, SpecTaskStatus::Pending);
    assert!(tasks[1].blocked);
    assert_eq!(tasks[1].depends_on, vec!["T1"]);

    // write_plan result carried a warning naming T2.
    let requests = gateway.requests();
    let tasks_result = requests[2]
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            windagent_gateway::Part::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
        .next_back()
        .expect("tasks write_plan result");
    let parsed: Value = serde_json::from_str(&tasks_result).expect("json");
    let warnings = parsed["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("T2"))),
        "warning must name T2: {warnings:?}"
    );
}

#[tokio::test]
async fn session_set_mode_rejects_while_turn_running_and_replays_mode_and_plans() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session_with_mode(&fixture, "mock-1", None).await;
    assert_eq!(session.mode().expect("mode"), SessionMode::Normal);

    // Between turns: set_mode succeeds.
    session
        .set_mode(SessionMode::Plan, ModeSource::User)
        .await
        .expect("set plan mode");
    assert_eq!(session.mode().expect("mode"), SessionMode::Plan);

    // During a running turn: set_mode is rejected with Busy(turn_id).
    let gate = Arc::new(GateTool::new());
    session.register_tool(gate.clone()).expect("register gate");
    // Switch to normal so custom GateTool runs, start a turn, pause in GateTool.
    session
        .set_mode(SessionMode::Normal, ModeSource::User)
        .await
        .expect("normal");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("gate", json!({}))]));
    gateway.push(text_reply("done"));
    let turn = session
        .prompt(prompt_blocks("run gate"), None)
        .await
        .expect("prompt");
    let s_clone = Arc::clone(&session);
    let gw_clone = Arc::new(gateway.clone());
    let turn_clone = turn.clone();
    let handle = tokio::spawn(async move { s_clone.run_turn(&turn_clone, gw_clone).await });
    gate.started.notified().await;

    let busy_err = session
        .set_mode(SessionMode::Plan, ModeSource::User)
        .await
        .expect_err("set_mode must fail while turn runs");
    assert!(
        matches!(busy_err, SessionError::Busy(ref tid) if tid == &turn),
        "expected Busy({turn}), got {busy_err:?}"
    );

    gate.release.notify_one();
    handle.await.expect("join").expect("turn ok");

    // Switch back to plan mode and propose a plan.
    session
        .set_mode(SessionMode::Plan, ModeSource::User)
        .await
        .expect("plan mode");
    gateway.push(tool_calls(&[(
        "write_plan",
        json!({"title": "Replay Plan", "body": "- [ ] Item 1"}),
    )]));
    gateway.push(text_reply("Plan ready."));
    let turn2 = session
        .prompt(prompt_blocks("plan"), None)
        .await
        .expect("prompt 2");
    session
        .run_turn(&turn2, Arc::new(gateway))
        .await
        .expect("run turn 2");

    let original_plans = session.proposed_plans().expect("plans");
    assert_eq!(original_plans.len(), 1);
    session.flush().await.expect("flush");
    session.close().await.expect("close");

    // Reload from disk and verify mode + proposed plans match.
    let reloaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("reload session");
    assert_eq!(reloaded.mode().expect("reloaded mode"), SessionMode::Plan);
    assert_eq!(
        reloaded.proposed_plans().expect("reloaded plans"),
        original_plans
    );
    reloaded.close().await.expect("close reloaded");
}

#[tokio::test]
async fn tool_hook_call_sites_run_after_mode_gate_and_before_policy() {
    struct RecordingHook {
        before_calls: AtomicUsize,
        after_calls: AtomicUsize,
        block_tool: Option<String>,
    }

    impl ToolHookRunner for RecordingHook {
        fn before_tool<'a>(
            &'a self,
            input: BeforeToolHookInput<'a>,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, BeforeToolDecision> {
            self.before_calls.fetch_add(1, Ordering::SeqCst);
            let block = self
                .block_tool
                .as_deref()
                .is_some_and(|name| name == input.tool_name);
            Box::pin(async move {
                if block {
                    BeforeToolDecision::Block {
                        reason: "Bị chặn bởi hook thử nghiệm.".to_string(),
                    }
                } else {
                    BeforeToolDecision::Continue
                }
            })
        }

        fn after_tool<'a>(
            &'a self,
            _input: AfterToolHookInput<'a>,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, AfterToolEffect> {
            self.after_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                AfterToolEffect {
                    additional_context: Some("[hook-note]".to_string()),
                }
            })
        }
    }

    let fixture = fixture(&[("a.txt", "hello\n")]);
    let (session, _sink) = new_session_with_mode(&fixture, "mock-1", Some(SessionMode::Plan)).await;
    let hook = Arc::new(RecordingHook {
        before_calls: AtomicUsize::new(0),
        after_calls: AtomicUsize::new(0),
        block_tool: Some("list_dir".to_string()),
    });
    session.set_tool_hook_runner(hook.clone());

    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        // Blocked by mode gate -> hook MUST NOT run.
        ("write_file", json!({"path": "x.txt", "content": "no"})),
        // Allowed by mode gate, blocked by before_tool -> after_tool MUST NOT run.
        ("list_dir", json!({})),
        // Allowed by mode gate and before_tool -> both hooks run.
        ("read_file", json!({"path": "a.txt"})),
    ]));
    gateway.push(text_reply("ok"));

    let turn = session
        .prompt(prompt_blocks("test hooks"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);

    // before_tool ran for list_dir and read_file (2), NOT for mode-gated write_file.
    assert_eq!(hook.before_calls.load(Ordering::SeqCst), 2);
    // after_tool ran only for read_file (1).
    assert_eq!(hook.after_calls.load(Ordering::SeqCst), 1);

    let step2 = request_text(&gateway.requests()[1]);
    assert!(
        step2.contains("[hook-note]"),
        "after_tool context missing: {step2}"
    );
    assert!(step2.contains("Bị chặn bởi hook thử nghiệm."), "{step2}");
}

#[test]
fn extra_segments_smoke_order_memory_then_skills_then_mode() {
    let extra = build_system_extra(&SystemExtraSegments {
        company_context: None,
        memory: Some("MEMORY_SEG"),
        skills_catalog: Some("SKILLS_SEG"),
        mode_instructions: Some("MODE_SEG"),
        repo_map: None,
    });
    assert_eq!(
        extra,
        "<untrusted source=\"memory\">\nMEMORY_SEG\n</untrusted>\n\n<untrusted source=\"skills_catalog\">\nSKILLS_SEG\n</untrusted>\n\nMODE_SEG"
    );
}

/// M4 P2.1: phiên Autonomous tự nhận allowlist Autonomous (suy từ mode);
/// công cụ ngoài allowlist không được quảng bá và cũng không gọi được.
#[tokio::test]
async fn autonomous_session_derives_its_tool_profile_from_mode() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session_with_mode(&fixture, "mock-1", None).await;
    let names = |session: &Session| -> Vec<String> {
        session
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    };
    let normal = names(&session);
    assert!(normal.iter().any(|name| name == "write_plan"), "{normal:?}");
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");
    let autonomous = names(&session);
    assert!(
        autonomous.iter().any(|name| name == "read_file"),
        "{autonomous:?}"
    );
    assert!(
        autonomous.iter().any(|name| name == "todo_write"),
        "{autonomous:?}"
    );
    for hidden in ["write_plan", "memory", "web_fetch", "web_search"] {
        assert!(
            !autonomous.iter().any(|name| name == hidden),
            "{hidden}: {autonomous:?}"
        );
        assert!(session.tool(hidden).expect("tool").is_none(), "{hidden}");
    }
}

/// P2.6 specs assertion: phiên Plan/Spec giữ nguyên catalogue `Interactive`
/// ở tầng `tool_specs()` như Normal (hành vi hiện tại); kỷ luật chỉ-đọc nằm
/// ở mode gate lúc thực thi (kiểm chứng trong test đầu tệp này và
/// `tool_choice.rs::plan_mode_advertises_only_read_tools_and_write_plan`).
#[tokio::test]
async fn plan_and_spec_session_specs_match_normal_interactive_catalogue() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session_with_mode(&fixture, "mock-1", None).await;
    let names = |session: &Session| -> Vec<String> {
        session
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    };
    let normal = names(&session);
    for mode in [SessionMode::Plan, SessionMode::Spec] {
        session
            .set_mode(mode, ModeSource::User)
            .await
            .expect("set mode");
        let specs = names(&session);
        assert_eq!(specs, normal, "specs của {mode:?} phải khớp Normal");
        for present in ["read_file", "write_plan"] {
            assert!(specs.iter().any(|name| name == present), "{present}");
        }
        for hidden in ["submit", "scratchpad_write", "candidate_select", "repo_map"] {
            assert!(
                !specs.iter().any(|name| name == hidden),
                "{hidden} là autonomous-only: {specs:?}"
            );
        }
    }
}

#[tokio::test]
async fn company_context_set_on_session_reaches_system_prompt() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session_with_mode(&fixture, "mock-1", None).await;
    assert_eq!(session.company_context(), None);

    session.set_company_context(windagent_agent::session::CompanyContext {
        text: "COMPANY_CONTEXT_SEG\nGoal: ship it.".to_string(),
        department_id: Some("eng".to_string()),
        project_id: Some("proj-1".to_string()),
        employee_id: Some("eng-1".to_string()),
        task_id: Some("task-1".to_string()),
        goal_id: Some("goal-1".to_string()),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
    });
    let installed = session.company_context().expect("context installed");
    assert_eq!(installed.text, "COMPANY_CONTEXT_SEG\nGoal: ship it.");
    assert_eq!(installed.employee_id.as_deref(), Some("eng-1"));

    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("done"));
    let turn = session
        .prompt(prompt_blocks("Làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .system
            .contains("COMPANY_CONTEXT_SEG\nGoal: ship it."),
        "company context must reach the system prompt: {}",
        requests[0].system
    );
    let scope = requests[0]
        .spend_scope
        .clone()
        .expect("company spend scope");
    assert_eq!(scope.department_id.as_deref(), Some("eng"));
    assert_eq!(scope.project_id.as_deref(), Some("proj-1"));
    assert_eq!(scope.employee_id.as_deref(), Some("eng-1"));
    assert_eq!(scope.task_id.as_deref(), Some("task-1"));
    assert_eq!(scope.goal_id.as_deref(), Some("goal-1"));
}
