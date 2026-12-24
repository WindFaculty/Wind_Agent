use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use windagent_agent::session::{Session, SessionLoadParams};
use windagent_session_api::{ContentBlock, SessionUpdate, TurnState};
use windagent_session_store::read_log;

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

#[tokio::test]
async fn snapshot_page_supports_forward_backward_and_newest_windows() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session
        .prompt(text("xin chào"), None)
        .await
        .expect("prompt");
    session.flush().await.expect("flush");

    let newest = session.snapshot_page(None, None, 1).expect("newest window");
    assert_eq!(newest.items.len(), 1);
    assert!(newest.has_more_before);
    let newest_seq = newest.items[0].seq.get();

    let first = session
        .snapshot_page(Some(0), None, 1)
        .expect("forward page");
    assert_eq!(first.items[0].seq.get(), 2);
    let after = session
        .snapshot_page(Some(first.items[0].seq.get()), None, 1)
        .expect("next forward page");
    assert_eq!(after.items[0].seq.get(), 3);

    let before = session
        .snapshot_page(None, Some(newest_seq), 1)
        .expect("backward page");
    assert!(before.items[0].seq.get() < newest_seq);
}

#[tokio::test]
async fn load_marks_a_running_turn_interrupted_and_can_resume_without_replay() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let original_items = session.items().expect("items");
    session.flush().await.expect("flush");
    session.close().await.expect("close");
    drop(session);

    let read = read_log(&fixture.log_path).expect("read log");
    assert!(read.events.len() >= 3);

    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let loaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("load");

    let turns = loaded.turns().expect("turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].turn_id, turn);
    assert_eq!(turns[0].state, TurnState::Interrupted);
    let completed = turn_completed(&sink);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, TurnState::Interrupted);

    let loaded_items = loaded.items().expect("loaded items");
    let summarize = |items: &[(u64, windagent_agent_api::item::Item)]| {
        items
            .iter()
            .map(|(_, item)| (item.kind().to_string(), item.text_preview()))
            .collect::<Vec<_>>()
    };
    assert_eq!(summarize(&original_items), summarize(&loaded_items));

    let resumed = loaded.resume().await.expect("resume");
    let turns = loaded.turns().expect("turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].turn_id, resumed);
    assert_eq!(turns[1].parent_turn_id, Some(turn.clone()));
    // Brief K: the resume note is the continuation block pinning the
    // original task, not the legacy one-liner (items are non-empty here).
    assert!(loaded.items().expect("items").iter().any(|(_, item)| {
        matches!(item, windagent_agent_api::item::Item::Note { text, .. }
            if text.contains("[continuation] Previous turn ended: interrupted. Do not restart exploration.")
                && text.contains("làm việc")
                && text.contains("First action: if STALE is non-empty"))
    }));

    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("tiếp tục xong"));
    let outcome = loaded
        .run_turn(&resumed, Arc::new(gateway.clone()))
        .await
        .expect("run resume");
    assert_eq!(outcome.state, TurnState::Completed);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 1);
    let context = request_text(&requests[0]);
    assert!(
        context.contains("[continuation] Previous turn ended: interrupted."),
        "{context}"
    );
    assert_eq!(count_tool_results(&requests[0]), 0);
    assert!(
        !requests[0]
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .any(|part| matches!(part, windagent_gateway::Part::ToolCall { .. }))
    );
}

#[tokio::test]
async fn events_are_read_back_with_the_same_sequences() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let turn = session
        .prompt(text("xin chào"), None)
        .await
        .expect("prompt");
    session
        .finish_turn(&turn, TurnState::Interrupted, "interrupted", None)
        .await
        .expect("finish");
    session.flush().await.expect("flush");
    let read = read_log(&fixture.log_path).expect("read log");
    let sink_seqs: Vec<u64> = sink
        .updates()
        .iter()
        .map(|update| update.seq.get())
        .collect();
    let log_seqs: Vec<u64> = read
        .events
        .iter()
        .filter(|record| {
            matches!(
                record.event.type_name(),
                "turn_started" | "user_message" | "turn_completed"
            )
        })
        .map(|record| record.seq)
        .collect();
    assert_eq!(sink_seqs, log_seqs);
    assert!(read.events.windows(2).all(|pair| pair[0].seq < pair[1].seq));
}

#[tokio::test]
async fn loaded_session_rebuilds_its_model_context() {
    let fixture = fixture(&[("note.txt", "hello context\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "read_file",
        serde_json::json!({"path": "note.txt"}),
    )]));
    gateway.push(text_reply("đã đọc"));
    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    session.flush().await.expect("flush");
    session.close().await.expect("close");
    drop(session);

    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let loaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink,
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("load");
    let items = loaded.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(
            item,
            windagent_agent_api::item::Item::ToolResult { text, .. } if text.contains("hello context")
        )),
        "tool result missing after load: {items:?}"
    );
    assert!(items.iter().any(|(_, item)| matches!(
        item,
        windagent_agent_api::item::Item::AssistantMessage { text, .. } if text.contains("đã đọc")
    )));
    // The next request repeats the rebuilt history, wrapped as untrusted data.
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("ok"));
    let next = loaded.prompt(text("tiếp tục"), None).await.expect("prompt");
    loaded
        .run_turn(&next, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let context = request_text(&gateway.requests()[0]);
    assert!(
        context.contains("<untrusted source=\"tool:read_file\""),
        "{context}"
    );
    assert!(context.contains("hello context"), "{context}");
}

#[tokio::test]
async fn interrupted_event_is_persisted_once() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let _turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    session.flush().await.expect("flush");
    session.close().await.expect("close");
    drop(session);

    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let loaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("load");
    let interrupted = sink
        .updates()
        .into_iter()
        .filter(|update| {
            matches!(
                &update.update,
                SessionUpdate::TurnCompleted {
                    state: TurnState::Interrupted,
                    ..
                }
            )
        })
        .count();
    assert_eq!(interrupted, 1);
    loaded.flush().await.expect("flush");
    let log = read_log(&fixture.log_path).expect("log");
    let persisted = log
        .events
        .iter()
        .filter(|record| {
            matches!(
                &record.event,
                windagent_session_api::log::StoredEvent::TurnCompleted(payload)
                    if payload.state == TurnState::Interrupted
            )
        })
        .count();
    assert_eq!(persisted, 1);
    loaded.close().await.expect("close");
}
