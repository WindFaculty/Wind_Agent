mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::context;
use windagent_protocol::v3::{ContentBlock, SessionUpdate, TurnState};

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

async fn seed_history(session: &Arc<windagent_agent::Session>, gateway: &ScriptedGateway) {
    gateway.push(tool_calls(&[("read_file", json!({"path": "note.txt"}))]));
    gateway.push(text_reply("đã đọc xong"));
    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);
}

#[tokio::test]
async fn prepared_summary_is_reused_when_it_still_covers_a_prefix() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;

    gateway.push(text_reply("MỤC TIÊU: đọc tệp\nQUYẾT ĐỊNH: giữ nguyên"));
    let prepared = session
        .prepare_summary_now(Arc::new(gateway.clone()), CancellationToken::new())
        .await
        .expect("prepare")
        .expect("prepared");
    let calls_before = gateway.call_count();
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("compaction");
    assert_eq!(gateway.call_count(), calls_before, "summary must be reused");
    assert_eq!(compaction.summary, prepared.summary);
    assert_eq!(compaction.covers_until_seq, prepared.covers_until_seq);

    let items = session.items().expect("items");
    let after_covers = items
        .iter()
        .filter(|(seq, _)| *seq > compaction.covers_until_seq)
        .count();
    assert!(after_covers < items.len(), "nothing was covered");
    let system = context::build_system(&fixture.workspace, Some(&compaction), "");
    assert!(system.contains("MỤC TIÊU: đọc tệp"), "{system}");
    let messages = context::build_messages(&fixture.workspace, &items, Some(&compaction));
    let expected: usize = items
        .iter()
        .filter(|(seq, _)| *seq > compaction.covers_until_seq)
        .filter(|(_, item)| {
            matches!(
                item,
                windagent_agent::Item::UserMessage { .. }
                    | windagent_agent::Item::Note { .. }
                    | windagent_agent::Item::ToolResult { .. }
            ) || matches!(item, windagent_agent::Item::AssistantMessage { text, .. } if !text.is_empty())
        })
        .count();
    assert_eq!(messages.len(), expected);

    assert!(
        sink.updates()
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::CompactionStarted { .. }))
    );
    assert!(
        sink.updates()
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::CompactionCompleted { .. }))
    );
}

#[tokio::test]
async fn synchronous_summary_runs_when_nothing_was_prepared() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;

    gateway.push(text_reply("TÓM TẮT ĐỒNG BỘ"));
    let calls_before = gateway.call_count();
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("compaction");
    assert_eq!(gateway.call_count(), calls_before + 1);
    assert_eq!(compaction.summary, "TÓM TẮT ĐỒNG BỘ");
}

#[tokio::test]
async fn compaction_at_a_safe_point_continues_the_turn() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(60_000);

    let gateway = ScriptedGateway::new();
    let mut first = tool_calls(&[("read_file", json!({"path": "note.txt"}))]);
    first.insert(0, ok(usage(60_000, 10)));
    gateway.push(first);
    gateway.push(text_reply("MỤC TIÊU: đọc tệp\nVIỆC CÒN LẠI: trả lời"));
    gateway.push(text_reply("đã xong"));

    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);
    let compaction = session.compaction().expect("compaction").expect("record");
    assert!(
        compaction.tokens_before >= 60_000,
        "tokens before: {}",
        compaction.tokens_before
    );
    assert!(compaction.tokens_after < compaction.tokens_before);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 3, "model, summary, model");
    assert!(requests[1].tools.is_empty());
    assert_eq!(requests[1].tool_choice, windagent_gateway::ToolChoice::None);
    assert!(
        requests[2].system.contains("MỤC TIÊU: đọc tệp"),
        "{}",
        requests[2].system
    );
}

#[tokio::test]
async fn session_compact_endpoint_returns_a_record() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;
    gateway.push(text_reply("TÓM TẮT"));
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact");
    assert!(compaction.is_some());
}
