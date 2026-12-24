mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::json;
use windagent_agent::Item;
use windagent_agent::scope_memory_dir;
use windagent_memory::list_scope_entries;
use windagent_memory_api::{MemoryAction, MemoryScope};
use windagent_policy_api::PermissionDecision;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate, TurnState};
use windagent_types::RequestId;

fn memory_entries_json(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("entries.json")).unwrap_or_default()
}

fn memory_md_text(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default()
}

#[tokio::test]
async fn memory_tool_executes_raw_args_and_only_logs_redacted_args() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let (session, sink) = new_session(&fx, "mock").await;
    let gateway = ScriptedGateway::new();
    let secret = format!("ghp_{}", "a".repeat(36));
    gateway.push(tool_calls(&[
        ("memory", json!({ "action": "add", "text": secret })),
        (
            "memory",
            json!({ "action": "add", "text": format!("Use a test key: {secret}") }),
        ),
    ]));
    gateway.push(text_reply("Done."));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Remember how to run tests".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run");
    session.flush().await.expect("flush");

    let results: Vec<_> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult { is_error, .. } => Some(is_error),
            _ => None,
        })
        .collect();
    assert_eq!(results, [true, false]);
    let entries = list_scope_entries(&workspace).expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "Use a test key: [REDACTED]");
    let log = std::fs::read_to_string(&fx.log_path).expect("event log");
    assert!(log.contains("[REDACTED]"));
    assert!(!log.contains(&secret));
    let previews: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|notification| match notification.update {
            SessionUpdate::ToolCall { args_preview, .. } => Some(args_preview),
            _ => None,
        })
        .collect();
    assert_eq!(previews.len(), 2);
    assert!(
        previews
            .iter()
            .all(|preview| preview.contains("[REDACTED]") && !preview.contains(&secret))
    );
}

#[tokio::test]
async fn memory_markdown_reaches_the_system_prompt() {
    let fx = fixture(&[("README.md", "hi\n")]);
    let fx_ws_mem = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    std::fs::create_dir_all(&fx_ws_mem).expect("create fx ws mem");
    std::fs::write(
        fx_ws_mem.join("MEMORY.md"),
        "- Workspace convention: snake_case only.",
    )
    .expect("write ws mem");
    let (session, _sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("Ok."));
    let outcome = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Xin chào".to_string(),
            }],
            None,
        )
        .await
        .expect("turn");
    let _ = session
        .run_turn(&outcome, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let req = gateway.requests().remove(0);
    let sys = req.system.as_str();
    assert!(
        sys.contains("Workspace convention: snake_case only."),
        "system prompt missing injected memory: {sys}"
    );
}

#[tokio::test]
async fn memory_tool_actions_mode_gates_and_policy_decisions() {
    let fx = fixture(&[("README.md", "demo\n")]);
    let ws_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::User);

    // Part A: Mode gate in Plan and Spec blocks add/update/remove while allowing view.
    for mode in [SessionMode::Plan, SessionMode::Spec] {
        let (session, sink) = new_session(&fx, "mock-1").await;
        session
            .set_mode(mode, windagent_session_api::ModeSource::User)
            .await
            .expect("set mode");
        let gateway = ScriptedGateway::new();
        gateway.push(tool_calls(&[
            ("memory", json!({ "action": "view", "scope": "workspace" })),
            (
                "memory",
                json!({ "action": "add", "scope": "workspace", "text": "Should be blocked" }),
            ),
            (
                "memory",
                json!({ "action": "update", "scope": "workspace", "memory_id": "m-1", "text": "Blocked" }),
            ),
            (
                "memory",
                json!({ "action": "remove", "scope": "workspace", "memory_id": "m-1" }),
            ),
        ]));
        gateway.push(text_reply("Done checking mode gate."));
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "Check memory in restricted mode".to_string(),
                }],
                None,
            )
            .await
            .expect("prompt");
        let run = session
            .run_turn(&turn, Arc::new(gateway.clone()))
            .await
            .expect("run");
        assert_eq!(run.state, TurnState::Completed);

        assert!(
            !ws_mem_dir.join("entries.json").exists(),
            "writes must not occur in {mode:?} mode"
        );
        let mem_updates: Vec<_> = sink
            .updates()
            .into_iter()
            .filter(|n| matches!(n.update, SessionUpdate::MemoryUpdated { .. }))
            .collect();
        assert!(mem_updates.is_empty());

        let second_req = request_text(&gateway.requests()[1]);
        assert!(
            second_req.contains("mode"),
            "expected mode-gate rejection in tool result: {second_req}"
        );
        assert!(
            second_req.contains("\"entries\":[]"),
            "expected view to succeed in {mode:?} mode: {second_req}"
        );
    }

    // Part B: Normal mode — workspace scope allows automatically (no PermissionRequested),
    // user scope asks PermissionCategory::OutsideWorkspace.
    let (session, sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    // Step 1: workspace add (auto-allowed by Action::MemoryWrite { Workspace })
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "add", "scope": "workspace", "text": "Use cargo nextest for unit tests" }),
    )]));
    // Step 2: user add (triggers OutsideWorkspace ask -> test will Allow)
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "add", "scope": "user", "text": "Always reply in concise Vietnamese" }),
    )]));
    // Step 3: view both scopes + finish
    gateway.push(tool_calls(&[("memory", json!({ "action": "view" }))]));
    gateway.push(text_reply("Memory updated."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Remember that I prefer concise Vietnamese and cargo nextest.".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let gw = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, gw).await });

    // Workspace write must NOT emit any permission request before reaching step 2's User write.
    assert!(
        wait_for(Duration::from_secs(10), || !permission_events(&sink)
            .is_empty())
        .await,
        "expected PermissionRequested for user-scope MemoryWrite"
    );
    // Workspace entry already saved without asking!
    assert!(
        memory_entries_json(&ws_mem_dir).contains("Use cargo nextest"),
        "workspace entry should already exist before user permission prompt"
    );
    let asks = permission_events(&sink);
    assert_eq!(
        asks.len(),
        1,
        "only user scope should ask, got {}",
        asks.len()
    );
    assert_eq!(asks[0].category, "OutsideWorkspace");
    session
        .permissions()
        .respond(
            &RequestId::from(asks[0].request_id.as_str()),
            PermissionDecision::AllowOnce,
            &asks[0].token,
        )
        .expect("allow user memory write");

    let run = handle.await.expect("join").expect("run");
    assert_eq!(run.state, TurnState::Completed);

    let ws_entries = memory_entries_json(&ws_mem_dir);
    let user_entries = memory_entries_json(&user_mem_dir);
    assert!(ws_entries.contains("Use cargo nextest for unit tests"));
    assert!(
        ws_entries.contains("prefer concise Vietnamese"),
        "expected user message evidence captured on tool add: {ws_entries}"
    );
    assert!(user_entries.contains("Always reply in concise Vietnamese"));
    assert!(memory_md_text(&ws_mem_dir).contains("Use cargo nextest"));
    assert!(memory_md_text(&user_mem_dir).contains("Always reply in concise Vietnamese"));

    let updated_events: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::MemoryUpdated {
                memory_id,
                scope,
                action,
                ..
            } => Some((memory_id, scope, action)),
            _ => None,
        })
        .collect();
    assert_eq!(updated_events.len(), 2);
    assert_eq!(updated_events[0].1, MemoryScope::Workspace);
    assert_eq!(updated_events[0].2, MemoryAction::Added);
    assert_eq!(updated_events[1].1, MemoryScope::User);
    assert_eq!(updated_events[1].2, MemoryAction::Added);

    let ws_id = updated_events[0].0.clone();

    // Part C: update + remove workspace entry, and deny user scope write.
    gateway.push(tool_calls(&[
        (
            "memory",
            json!({
                "action": "update",
                "scope": "workspace",
                "memory_id": ws_id,
                "text": "Run cargo test --workspace"
            }),
        ),
        (
            "memory",
            json!({ "action": "add", "scope": "user", "text": "Should be denied by user" }),
        ),
    ]));
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "remove", "scope": "workspace", "memory_id": ws_id }),
    )]));
    gateway.push(text_reply("All done."));

    let turn2 = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Actually update and remove workspace memory".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt 2");
    let run_session2 = Arc::clone(&session);
    let gw2 = Arc::new(gateway.clone());
    let handle2 = tokio::spawn(async move { run_session2.run_turn(&turn2, gw2).await });

    assert!(
        wait_for(Duration::from_secs(10), || permission_events(&sink).len()
            >= 2)
        .await,
        "expected second PermissionRequested for user scope"
    );
    let ask2 = permission_events(&sink).last().unwrap().clone();
    session
        .permissions()
        .respond(
            &RequestId::from(ask2.request_id.as_str()),
            PermissionDecision::Deny,
            &ask2.token,
        )
        .expect("deny user memory write");

    let run2 = handle2.await.expect("join 2").expect("run 2");
    assert_eq!(run2.state, TurnState::Completed);

    assert!(
        !memory_entries_json(&user_mem_dir).contains("Should be denied by user"),
        "denied user memory must not be saved"
    );
    assert!(
        !memory_entries_json(&ws_mem_dir).contains("Run cargo test --workspace"),
        "removed workspace memory must not remain in entries.json"
    );
    assert!(
        !ws_mem_dir.join("MEMORY.md").exists(),
        "empty MEMORY.md should be removed or empty after deleting last entry"
    );
}

#[tokio::test]
async fn secrets_given_to_the_tool_reach_no_file() {
    let fx = fixture(&[("README.md", "hi\n")]);
    let ws_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);

    let fake_sk = "sk-proj-secretvalue1234567890abcdef";
    let fake_ghp = "ghp_1234567890abcdef1234567890abcdef12";
    let fake_akia = "AKIAIOSFODNN7EXAMPLE";

    // Path 1: Memory tool tries to store pure secrets + secret mixed with text.
    let (session, _sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "memory",
            json!({ "action": "add", "scope": "workspace", "text": fake_sk }),
        ),
        (
            "memory",
            json!({
                "action": "add",
                "scope": "workspace",
                "text": format!("Deploy token is {fake_ghp} and aws is {fake_akia}")
            }),
        ),
    ]));
    gateway.push(text_reply("Attempted secret store."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Please use bun and prefer dark UI".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let _ = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let _ = session.flush().await;

    let pre_extract_entries = memory_entries_json(&ws_mem_dir);
    let pre_extract_md = memory_md_text(&ws_mem_dir);
    let log_contents = std::fs::read_to_string(&fx.log_path).unwrap_or_default();

    for secret in [fake_sk, fake_ghp, fake_akia] {
        assert!(
            !pre_extract_entries.contains(secret),
            "secret {secret} leaked to entries.json via tool"
        );
        assert!(
            !pre_extract_md.contains(secret),
            "secret {secret} leaked to MEMORY.md via tool"
        );
        assert!(
            !log_contents.contains(secret),
            "secret {secret} leaked to session event log via memory tool call"
        );
    }
}
