//! M4 P1.2: history projection (masking theo tranche), artifact read-back
//! và hạch toán byte của File content block.

mod common;

use common::*;
use serde_json::json;
use windagent_agent::Item;
use windagent_agent::context::{self, ContextPolicy, ProjectionState};
use windagent_agent::session::PersistedToolCall;
use windagent_gateway::{Message, Part};
use windagent_protocol::v3::{
    ContentBlock, ContentRef, ItemId, ModeSource, SessionMode, ToolCallId, TurnId, TurnState,
};

fn autonomous_policy() -> ContextPolicy {
    ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576)
}

fn user_item(seq: u64, text: &str) -> (u64, Item) {
    (
        seq,
        Item::UserMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: TurnId::new("turn-1".to_string()),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            system: false,
        },
    )
}

fn pair(seq: u64, id: &str, tool: &str, args: &str, result: &str) -> Vec<(u64, Item)> {
    vec![
        (
            seq,
            Item::AssistantMessage {
                item_id: ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                text: String::new(),
                reasoning: None,
                tool_calls: vec![PersistedToolCall {
                    tool_call_id: ToolCallId::from(id),
                    tool: tool.to_string(),
                    arguments: args.to_string(),
                }],
            },
        ),
        (
            seq + 1,
            Item::ToolResult {
                item_id: ItemId::new(format!("item-{}", seq + 1)),
                turn_id: TurnId::new("turn-1".to_string()),
                tool_call_id: ToolCallId::from(id),
                tool: tool.to_string(),
                text: result.to_string(),
                is_error: false,
                content_ref: None,
                citations: None,
            },
        ),
    ]
}

/// Messages trước hậu tố ephemeral (pinned ở "## Pinned state", context
/// marker "Context: ~…", rồi `<workflow>` theo CT-7 từ M4 P4.3).
fn history_messages(request_messages: &[Message]) -> Vec<Message> {
    request_messages
        .iter()
        .filter(|message| {
            !message.parts.iter().any(|part| {
                matches!(part, Part::Text(text)
                    if text.starts_with("## Pinned state")
                        || text.starts_with("Context: ~")
                        || text.starts_with("<workflow"))
            })
        })
        .cloned()
        .collect()
}

fn is_prefix(short: &[Message], long: &[Message]) -> bool {
    short.len() <= long.len() && short.iter().zip(long.iter()).all(|(a, b)| a == b)
}

#[tokio::test]
async fn request_prefix_is_stable_between_tranches() {
    let big = "x".repeat(20_000);
    let fixture = fixture(&[("note.txt", &big)]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");

    let gateway = ScriptedGateway::new();
    for _ in 0..3 {
        gateway.push(tool_calls(&[("read_file", json!({"path": "note.txt"}))]));
    }
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "đọc tệp".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 4, "3 tool steps + final");
    // System không đổi giữa các bước (prefix cache), và phần history trước
    // hậu tố pinned chỉ thêm vào ở cuối — không viết lại ở giữa chừng khi
    // chưa tới tranche mới.
    for window in requests.windows(2) {
        assert_eq!(window[0].system, window[1].system, "system phải ổn định");
        let prev = history_messages(&window[0].messages);
        let next = history_messages(&window[1].messages);
        assert!(
            is_prefix(&prev, &next),
            "history của request trước phải là tiền tố của request sau"
        );
    }
    for request in &requests {
        let last_text = match &request.messages.last().expect("messages").parts[0] {
            Part::Text(text) => text.clone(),
            other => panic!("unexpected last part: {other:?}"),
        };
        assert!(
            last_text.starts_with("<workflow"),
            "CT-7: workflow đứng sau pinned ở hậu tố ephemeral: {last_text}"
        );
    }

    // Cùng hợp đồng ở tầng context: giữa hai lần dựng không đủ tranche,
    // phần history của lần trước là tiền tố nguyên vẹn của lần sau.
    let mut items = vec![user_item(1, "task")];
    let mut seq = 2u64;
    for index in 1..=10 {
        items.extend(pair(
            seq,
            &format!("c{index}"),
            "read_file",
            "{\"path\":\"a.txt\"}",
            &format!("MARK{index:02} {}", "x".repeat(8_000)),
        ));
        seq += 2;
    }
    let policy = autonomous_policy();
    let mut state = ProjectionState::default();
    let turn_id = TurnId::new("turn-1".to_string());
    let first = context::build_messages_projected(
        &fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        100_000,
        &turn_id,
    );
    let mut grown = items.clone();
    grown.extend(pair(
        seq,
        "c11",
        "read_file",
        "{\"path\":\"a.txt\"}",
        &format!("MARK11 {}", "x".repeat(8_000)),
    ));
    let second = context::build_messages_projected(
        &fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        101_000,
        &turn_id,
    );
    let first_history = history_messages(&first);
    let second_history = history_messages(&second);
    assert!(
        is_prefix(&first_history, &second_history),
        "giữa các tranche, history chỉ được nối thêm ở cuối"
    );
}

#[tokio::test]
async fn artifact_tool_restores_masked_text_by_ref() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let secret = format!("SECRET_MARKER {}", "z".repeat(5_000));
    let hash = fixture
        .workspace
        .objects()
        .put_bytes(secret.as_bytes())
        .expect("put artifact");
    let content_ref = ContentRef::new(hash.as_str());

    // Hàng đợi đủ dài để kết quả đầu nằm ngoài 8 kết quả gần nhất và bị che.
    let mut items = vec![user_item(1, "task")];
    items.push((
        2,
        Item::AssistantMessage {
            item_id: ItemId::new("item-2"),
            turn_id: TurnId::new("turn-1".to_string()),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from("old"),
                tool: "read_file".to_string(),
                // Cùng path a.txt như các lần đọc sau: kết quả mới nhất cho
                // path đó là recent9, nên bản cũ này không còn được bảo vệ.
                arguments: "{\"path\":\"a.txt\"}".to_string(),
            }],
        },
    ));
    items.push((
        3,
        Item::ToolResult {
            item_id: ItemId::new("item-3"),
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("old"),
            tool: "read_file".to_string(),
            text: secret.clone(),
            is_error: false,
            content_ref: Some(content_ref.clone()),
            citations: None,
        },
    ));
    let mut seq = 4u64;
    for index in 1..=9 {
        items.extend(pair(
            seq,
            &format!("n{index}"),
            "read_file",
            "{\"path\":\"a.txt\"}",
            &format!("recent{index} {}", "r".repeat(1_000)),
        ));
        seq += 2;
    }
    let mut state = ProjectionState::default();
    let messages = context::build_messages_projected(
        &fixture.workspace,
        &items,
        None,
        &autonomous_policy(),
        &mut state,
        100_000,
        &TurnId::new("turn-1".to_string()),
    );
    let rendered = request_text(&windagent_gateway::ModelRequest {
        call_id: windagent_protocol::v3::CallId::new("x".to_string()),
        model: model_ref("mock-1"),
        system: String::new(),
        messages: messages.clone(),
        tools: Vec::new(),
        tool_choice: windagent_gateway::ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    });
    assert!(
        rendered.contains(&format!("ref={}", hash.as_str())),
        "dòng che phải nêu ref=<hash>:\n{rendered}"
    );
    assert!(rendered.contains("read_artifact"), "{rendered}");
    assert!(
        !rendered.contains("SECRET_MARKER"),
        "nội dung đầy đủ phải bị che khỏi history đã chiếu"
    );

    // Và read_artifact bằng đúng ref đó khôi phục được nội dung.
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "read_artifact",
        json!({"ref": hash.as_str()}),
    )]));
    gateway.push(text_reply("đã khôi phục"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "khôi phục".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        request_text(&requests[1]).contains("SECRET_MARKER"),
        "read_artifact ref=<hash> phải khôi phục được văn bản đã che"
    );
}

#[tokio::test]
async fn file_content_block_counts_toward_the_estimate() {
    let big = "x".repeat(5_000);
    let fixture = fixture(&[("big.txt", &big)]);
    let item = Item::UserMessage {
        item_id: ItemId::new("item-1".to_string()),
        turn_id: TurnId::new("turn-1".to_string()),
        content: vec![ContentBlock::File {
            path: "big.txt".to_string(),
            range: None,
        }],
        system: false,
    };
    let with_workspace =
        item.context_bytes_with_workspace(&fixture.workspace, &ContextPolicy::default());
    assert!(
        with_workspace >= 5_000,
        "File block phải tính nội dung đã render, được {with_workspace}"
    );
    assert!(
        item.context_bytes() < 100,
        "context_bytes() thuần chỉ tính đường dẫn: {}",
        item.context_bytes()
    );

    // Qua session: ước lượng token sau prompt phải phản ánh file đính kèm.
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session
        .prompt(
            vec![ContentBlock::File {
                path: "big.txt".to_string(),
                range: None,
            }],
            None,
        )
        .await
        .expect("prompt with file");
    let estimated = session.estimated_tokens().expect("estimate");
    assert!(
        estimated >= context::estimate_tokens(5_000),
        "ước lượng phải gồm nội dung file, được {estimated}"
    );
}

#[tokio::test]
async fn large_note_estimate_matches_capped_render_length() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let long = format!("HEAD_NOTE {} TAIL_NOTE", "n".repeat(50_000));
    let turn_id = TurnId::new("turn-note".to_string());
    session
        .record_hook_context(&turn_id, long.clone())
        .await
        .expect("record large note");

    let policy = ContextPolicy::default();
    let note = Item::Note {
        item_id: ItemId::new("item-note".to_string()),
        turn_id,
        text: long.clone(),
    };
    let messages = context::build_messages_with_policy(
        &fixture.workspace,
        &[(1, note.clone())],
        None,
        &policy,
    );
    let rendered_len = match &messages[0].parts[0] {
        Part::Text(text) => text.len(),
        other => panic!("unexpected part: {other:?}"),
    };
    assert!(
        rendered_len < long.len(),
        "Note lớn phải bị cap khi render: {rendered_len} < {}",
        long.len()
    );
    assert_eq!(
        note.context_bytes_with_workspace(&fixture.workspace, &policy),
        rendered_len as u64,
        "context_bytes của Note phải khớp render đã cap"
    );
    assert_eq!(
        session.estimated_tokens().expect("estimate"),
        context::estimate_tokens(rendered_len as u64),
        "estimate token của phiên phải phản ánh Note đã cap, không tính full text"
    );
}
