//! M4 P1.3 integration tests: ranked repo map system segment (turn snapshot)
//! and the `repo_map` tool narrowing by query/path.

use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_agent::session::{Session, SessionParams};
use windagent_session_api::{ContentBlock, SessionMode, TurnState};

async fn new_autonomous_session(
    fixture: &Fixture,
    model: &str,
) -> (Arc<Session>, Arc<windagent_agent_api::sink::MemorySink>) {
    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref(model),
        title: Some("repo-map-test".to_string()),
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
        mode: Some(SessionMode::Autonomous),
        context: None,
    })
    .await
    .expect("create autonomous session");
    (session, sink)
}

fn prompt_blocks(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
    }]
}

/// Nội dung tool result gần nhất của request (request_text gộp cả lịch sử,
/// không đủ để khẳng định một lần gọi hẹp đã loại tệp nào).
fn last_tool_result(request: &windagent_gateway::ModelRequest) -> String {
    request
        .messages
        .iter()
        .rev()
        .find_map(|message| {
            message.parts.iter().rev().find_map(|part| match part {
                windagent_gateway::Part::ToolResult { content, .. } => Some(content.clone()),
                _ => None,
            })
        })
        .expect("a tool result in the request")
}

#[tokio::test]
async fn system_map_is_stable_within_a_turn_and_refreshes_next_turn() {
    let fixture = fixture(&[
        ("src/alpha.rs", "pub fn zephyrquark_handler() {}\n"),
        ("src/beta.rs", "pub fn beta_existing() {}\n"),
    ]);
    let (session, _sink) = new_autonomous_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    // Step 1 matrix (hai hàng blocked+reason để pre-edit gate của P4.3 cho
    // sửa production và finish pipeline không bounce vì hàng mở); step 2
    // tạo tệp mới giữa lượt; step 3 gọi repo_map (tính lại tươi); các text
    // sau đó đi qua nudge/review của finish pipeline. System segment phải
    // giữ snapshot đầu lượt suốt.
    gateway.push(tool_calls(&[(
        "todo_write",
        json!({"items": [
            {"id": "R1", "text": "WHEN zephyrquark handling lands THEN beta_new_signature exists",
             "status": "blocked", "reason": "snapshot test row",
             "spec_ref": "implement zephyrquark handling",
             "expected": "probe passes", "probe": "cargo test", "kind": "spec"},
            {"id": "R2", "text": "WHEN the fix lands THEN existing tests pass",
             "status": "blocked", "reason": "snapshot test row",
             "spec_ref": "implement zephyrquark handling",
             "expected": "probe passes", "probe": "cargo test --lib", "kind": "regression"},
            {"id": "R3", "text": "WHEN zephyrquark is called THEN the handler runs",
             "status": "blocked", "reason": "snapshot test row",
             "spec_ref": "implement zephyrquark handling",
             "expected": "probe passes", "probe": "cargo test zephyrquark_handler", "kind": "api"}
        ]}),
    )]));
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "src/beta_new.rs", "content": "pub fn beta_new_signature() {}\n"}),
    )]));
    gateway.push(tool_calls(&[("repo_map", json!({}))]));
    gateway.push(text_reply("done one"));
    gateway.push(text_reply("done again"));
    gateway.push(text_reply("done final"));
    gateway.push(text_reply("turn two one"));
    gateway.push(text_reply("turn two again"));
    gateway.push(text_reply("turn two final"));

    let task = "implement zephyrquark handling for the beta_new_signature feature";
    let turn = session
        .prompt(prompt_blocks(task), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(
        requests.len(),
        6,
        "todo + write + repo_map + text qua trần gate"
    );
    for (index, request) in requests.iter().enumerate() {
        assert!(
            request.system.contains("## Repository map"),
            "request {index} system must carry the repo map segment:\n{}",
            request.system
        );
        assert!(
            request.system.contains("src/alpha.rs"),
            "request {index} system map lists alpha:\n{}",
            request.system
        );
        assert!(
            !request.system.contains("beta_new.rs"),
            "request {index} system map is the turn snapshot (no mid-turn refresh):\n{}",
            request.system
        );
    }
    assert_eq!(requests[0].system, requests[1].system);
    assert_eq!(requests[1].system, requests[2].system);

    // Tool repo_map tính lại tươi sau khi sửa: kết quả của nó (trong request
    // thứ ba) thấy tệp mới, dù system segment không đổi.
    let third = request_text(&requests[2]);
    assert!(
        third.contains("beta_new_signature"),
        "repo_map tool must recompute after the edit:\n{third}"
    );

    // Lượt kế: snapshot chụp lại, tệp mới xuất hiện trong system map với [E].
    let turn2 = session
        .prompt(prompt_blocks(task), None)
        .await
        .expect("prompt 2");
    let outcome2 = session
        .run_turn(&turn2, Arc::new(gateway.clone()))
        .await
        .expect("run turn 2");
    assert_eq!(outcome2.state, TurnState::Completed);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 9);
    let refreshed = &requests[6].system;
    assert_ne!(
        refreshed, &requests[0].system,
        "next turn recaptures the map"
    );
    let beta_line = refreshed
        .lines()
        .find(|line| line.contains("src/beta_new.rs"))
        .expect("beta_new line in refreshed map");
    assert!(
        beta_line.contains("[E]"),
        "edited file carries the [E] marker: {beta_line}"
    );
}

#[tokio::test]
async fn repo_map_tool_narrows_by_query() {
    let fixture = fixture(&[
        ("src/alpha.rs", "pub fn alphaquark_start() {}\n"),
        ("src/beta.rs", "pub fn betaquark_start() {}\n"),
        ("src/gamma.rs", "pub fn gammaquark_start() {}\n"),
    ]);
    let (session, _sink) = new_autonomous_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "repo_map",
        json!({"query": "fix the betaquark regression"}),
    )]));
    gateway.push(tool_calls(&[("repo_map", json!({"path": "src/beta.rs"}))]));
    gateway.push(text_reply("done"));

    let turn = session
        .prompt(prompt_blocks("fix the betaquark regression"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 3);
    // `repo_map` được quảng bá trong phiên Autonomous.
    assert!(
        requests[0].tools.iter().any(|tool| tool.name == "repo_map"),
        "autonomous session must advertise repo_map"
    );

    let by_query = request_text(&requests[1]);
    let beta_pos = by_query.find("src/beta.rs").expect("beta path in map");
    let alpha_pos = by_query.find("src/alpha.rs").expect("alpha path in map");
    let gamma_pos = by_query.find("src/gamma.rs").expect("gamma path in map");
    assert!(
        beta_pos < alpha_pos && beta_pos < gamma_pos,
        "query-named file must rank first:\n{by_query}"
    );
    assert!(by_query.contains("betaquark_start"), "{by_query}");
    assert!(
        by_query.contains("[repo map:"),
        "tool result carries the budget footer:\n{by_query}"
    );

    let by_path = last_tool_result(&requests[2]);
    assert!(by_path.contains("src/beta.rs"), "{by_path}");
    assert!(by_path.contains("betaquark_start"), "{by_path}");
    assert!(
        !by_path.contains("src/alpha.rs"),
        "path narrowing excludes alpha:\n{by_path}"
    );
    assert!(
        !by_path.contains("src/gamma.rs"),
        "path narrowing excludes gamma:\n{by_path}"
    );
}
