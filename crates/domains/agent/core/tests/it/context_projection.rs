//! M4 P1.2: history projection (masking theo tranche), artifact read-back
//! và hạch toán byte của File content block.

use windagent_agent_context::window::{RenderedSize as _, ResolvePolicy as _};
use windagent_agent_testkit as common;

use common::*;
use serde_json::json;
use windagent_agent_api::context_policy::ContextPolicy;
use windagent_agent_api::item::Item;
use windagent_agent_api::item::{PersistedToolCall, ReasoningData};
use windagent_agent_context::window as context;
use windagent_agent_context::window::ProjectionState;
use windagent_gateway::{Message, Part, Role};
use windagent_session_api::{ContentBlock, ModeSource, SessionMode, TurnState};
use windagent_types::{ContentRef, ItemId, ToolCallId, TurnId};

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
        &*fixture.workspace,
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
        &*fixture.workspace,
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
        &*fixture.workspace,
        &items,
        None,
        &autonomous_policy(),
        &mut state,
        100_000,
        &TurnId::new("turn-1".to_string()),
    );
    let rendered = request_text(&windagent_gateway::ModelRequest {
        call_id: windagent_types::CallId::new("x".to_string()),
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
        item.context_bytes_with_workspace(&*fixture.workspace, &ContextPolicy::default());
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
        &*fixture.workspace,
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
        note.context_bytes_with_workspace(&*fixture.workspace, &policy),
        rendered_len as u64,
        "context_bytes của Note phải khớp render đã cap"
    );
    assert_eq!(
        session.estimated_tokens().expect("estimate"),
        context::estimate_tokens(rendered_len as u64),
        "estimate token của phiên phải phản ánh Note đã cap, không tính full text"
    );
}

fn pair_with(
    seq: u64,
    turn: &str,
    id: &str,
    tool: &str,
    args: &str,
    result: &str,
    is_error: bool,
) -> Vec<(u64, Item)> {
    vec![
        (
            seq,
            Item::AssistantMessage {
                item_id: ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new(turn.to_string()),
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
                turn_id: TurnId::new(turn.to_string()),
                tool_call_id: ToolCallId::from(id),
                tool: tool.to_string(),
                text: result.to_string(),
                is_error,
                content_ref: None,
                citations: None,
            },
        ),
    ]
}

fn tool_call_arguments(messages: &[Message], id: &str) -> String {
    messages
        .iter()
        .flat_map(|message| &message.parts)
        .find_map(|part| match part {
            Part::ToolCall {
                id: call_id,
                arguments_json,
                ..
            } if call_id == id => Some(arguments_json.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing tool call {id}"))
}

fn tool_result_content(messages: &[Message], id: &str) -> String {
    messages
        .iter()
        .flat_map(|message| &message.parts)
        .find_map(|part| match part {
            Part::ToolResult {
                tool_call_id,
                content,
                ..
            } if tool_call_id == id => Some(content.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing tool result {id}"))
}

fn all_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn sha256_hex(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn collapse_write_arguments_collapses_only_applied_write_calls() {
    let fixture = fixture(&[]);
    let write_args = r#"{"path":"a.txt","content":"WRITE_BODY_SECRET"}"#.to_string();
    let patch_args = json!({
        "patch": "*** Begin Patch\n*** Update File: src/b.rs\n@@\n-x\n+y\n*** Add File: new.txt\n+hello\n*** Delete File: old.txt\n*** Move to: moved.txt\n*** End Patch"
    })
    .to_string();
    let edit_args =
        r#"{"path":"src/a.rs","old":"OLD_EDIT_BODY","new":"NEW_EDIT_BODY"}"#.to_string();
    let failed_args = r#"{"path":"fail.txt","content":"FAILED_WRITE_BODY"}"#.to_string();
    let invalid_args = "not a json object".to_string();
    let unresulted_args = r#"{"path":"none.txt","content":"UNRESULTED_BODY"}"#.to_string();

    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "w1",
        "write_file",
        &write_args,
        "ok",
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "p1",
        "apply_patch",
        &patch_args,
        "ok",
        false,
    ));
    items.extend(pair_with(
        6, "turn-1", "e1", "edit", &edit_args, "ok", false,
    ));
    items.extend(pair_with(
        8,
        "turn-1",
        "f1",
        "write_file",
        &failed_args,
        "denied",
        true,
    ));
    items.extend(pair_with(
        10,
        "turn-1",
        "i1",
        "write_file",
        &invalid_args,
        "ok",
        false,
    ));
    items.push((
        12,
        Item::AssistantMessage {
            item_id: ItemId::new("item-12"),
            turn_id: TurnId::new("turn-1".to_string()),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from("u1"),
                tool: "write_file".to_string(),
                arguments: unresulted_args.clone(),
            }],
        },
    ));

    let base = autonomous_policy();
    let policy = ContextPolicy {
        collapse_write_arguments: true,
        ..base
    };
    let mut state = ProjectionState::default();
    let turn = TurnId::new("turn-1".to_string());
    let messages = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &turn,
    );
    for seq in [2, 4, 6] {
        assert!(
            state.collapsed_write_seqs.contains(&seq),
            "lời gọi ghi đã áp dụng seq {seq} phải được đánh dấu thu gọn"
        );
    }
    for seq in [8, 10, 12] {
        assert!(
            !state.collapsed_write_seqs.contains(&seq),
            "lời gọi lỗi/args hỏng/chưa có result seq {seq} không được thu gọn"
        );
    }

    let raw_w1 = tool_call_arguments(&messages, "w1");
    let w1: serde_json::Value = serde_json::from_str(&raw_w1).expect("valid json");
    assert_eq!(w1["_collapsed"].as_str(), Some("write_args"));
    assert_eq!(w1["tool"].as_str(), Some("write_file"));
    assert_eq!(w1["paths"], json!(["a.txt"]));
    assert_eq!(
        w1["sha256"].as_str(),
        Some(sha256_hex(&write_args).as_str())
    );
    assert_eq!(w1["bytes"].as_u64(), Some(write_args.len() as u64));
    assert_eq!(
        w1["hint"].as_str(),
        Some(
            "arguments collapsed after successful apply; re-read with read_file or read_artifact if needed"
        )
    );
    assert!(!raw_w1.contains("WRITE_BODY_SECRET"));
    assert!(!raw_w1.contains('\n'), "marker phải là JSON một dòng");

    let p1: serde_json::Value =
        serde_json::from_str(&tool_call_arguments(&messages, "p1")).expect("valid json");
    assert_eq!(p1["tool"].as_str(), Some("apply_patch"));
    assert_eq!(
        p1["paths"],
        json!(["src/b.rs", "new.txt", "old.txt", "moved.txt"])
    );
    assert_eq!(p1["bytes"].as_u64(), Some(patch_args.len() as u64));
    assert!(!tool_call_arguments(&messages, "p1").contains("Begin Patch"));

    let e1: serde_json::Value =
        serde_json::from_str(&tool_call_arguments(&messages, "e1")).expect("valid json");
    assert_eq!(e1["tool"].as_str(), Some("edit"));
    assert_eq!(e1["paths"], json!(["src/a.rs"]));
    assert_eq!(e1["bytes"].as_u64(), Some(edit_args.len() as u64));
    assert!(!tool_call_arguments(&messages, "e1").contains("OLD_EDIT_BODY"));

    assert_eq!(
        tool_call_arguments(&messages, "f1"),
        failed_args,
        "lời gọi lỗi phải giữ nguyên arguments"
    );
    assert_eq!(tool_call_arguments(&messages, "i1"), "{}");
    assert_eq!(
        tool_call_arguments(&messages, "u1"),
        unresulted_args,
        "lời gọi chưa có result phải giữ nguyên arguments"
    );

    // Cờ tắt: không thu gọn lời nào, byte-identical với hành vi cũ.
    let mut state_off = ProjectionState::default();
    let messages_off = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &base,
        &mut state_off,
        1_000,
        &turn,
    );
    assert!(
        !all_texts(&messages_off)
            .iter()
            .any(|text| text.contains("_collapsed"))
    );
    assert_eq!(tool_call_arguments(&messages_off, "w1"), write_args);
    assert_eq!(tool_call_arguments(&messages_off, "p1"), patch_args);
    assert_eq!(tool_call_arguments(&messages_off, "e1"), edit_args);
    assert!(state_off.collapsed_write_seqs.is_empty());
}

#[tokio::test]
async fn collapse_write_arguments_is_monotonic_across_turns_and_tranches() {
    let fixture = fixture(&[]);
    let args_a = r#"{"path":"a.txt","content":"AAAA"}"#.to_string();
    let args_b = r#"{"path":"b.txt","content":"BBBB"}"#.to_string();
    let policy = ContextPolicy {
        collapse_write_arguments: true,
        ..autonomous_policy()
    };
    let turn1 = TurnId::new("turn-1".to_string());
    let turn2 = TurnId::new("turn-2".to_string());
    let mut state = ProjectionState::default();
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "a1",
        "write_file",
        &args_a,
        "ok",
        false,
    ));

    let first = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &turn1,
    );
    assert!(tool_call_arguments(&first, "a1").contains("_collapsed"));

    let mut grown = items.clone();
    grown.extend(pair_with(
        4,
        "turn-1",
        "b1",
        "write_file",
        &args_b,
        "ok",
        false,
    ));
    // Cùng lượt, dưới prepare: không có recompute nên lời gọi mới chưa thu gọn.
    let same_turn = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        1_000,
        &turn1,
    );
    assert!(tool_call_arguments(&same_turn, "a1").contains("_collapsed"));
    assert_eq!(tool_call_arguments(&same_turn, "b1"), args_b);

    // Lượt mới: lời gọi của lượt trước được thu gọn, lời gọi cũ giữ nguyên.
    let next_turn = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        1_000,
        &turn2,
    );
    assert!(tool_call_arguments(&next_turn, "a1").contains("_collapsed"));
    assert!(tool_call_arguments(&next_turn, "b1").contains("_collapsed"));
    assert_eq!(
        state
            .collapsed_write_seqs
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![2, 4]
    );

    // Lần render sau không gỡ thu gọn.
    let repeat = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        1_000,
        &turn2,
    );
    assert_eq!(
        next_turn, repeat,
        "thu gọn phải giữ nguyên ở lần render sau"
    );
}

#[tokio::test]
async fn collapse_write_arguments_recomputes_on_a_new_tranche() {
    let fixture = fixture(&[]);
    let args_a = r#"{"path":"a.txt","content":"AAAA"}"#.to_string();
    let args_b = r#"{"path":"b.txt","content":"BBBB"}"#.to_string();
    let policy = ContextPolicy {
        collapse_write_arguments: true,
        prepare: Some(100),
        mask_tranche_bytes: 1,
        ..autonomous_policy()
    };
    let turn = TurnId::new("turn-1".to_string());
    let mut state = ProjectionState::default();
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "a1",
        "write_file",
        &args_a,
        "ok",
        false,
    ));

    let first = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        50,
        &turn,
    );
    assert!(tool_call_arguments(&first, "a1").contains("_collapsed"));

    let mut grown = items.clone();
    grown.extend(pair_with(
        4,
        "turn-1",
        "b1",
        "write_file",
        &args_b,
        "ok",
        false,
    ));
    // Đủ tranche mới (estimated >= prepare và phần nhìn thấy tăng) → recompute
    // ngay trong lượt, lời gọi mới cũng được thu gọn.
    let second = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        150,
        &turn,
    );
    assert!(tool_call_arguments(&second, "a1").contains("_collapsed"));
    assert!(tool_call_arguments(&second, "b1").contains("_collapsed"));

    let repeat = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        150,
        &turn,
    );
    assert_eq!(second, repeat, "giữa các tranche không gỡ thu gọn");
}

fn assistant_reasoning(
    seq: u64,
    turn: &str,
    text: &str,
    reasoning: &str,
    signature: Option<&str>,
) -> (u64, Item) {
    (
        seq,
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: TurnId::new(turn.to_string()),
            text: text.to_string(),
            reasoning: Some(ReasoningData {
                text: reasoning.to_string(),
                signature: signature.map(str::to_string),
            }),
            tool_calls: Vec::new(),
        },
    )
}

fn reasoning_parts(messages: &[Message]) -> Vec<(String, Option<String>)> {
    messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::Reasoning { text, signature } => Some((text.clone(), signature.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn reasoning_from_l1_masks_only_old_turns_when_enabled() {
    let fixture = fixture(&[]);
    let items = vec![
        user_item(1, "task"),
        assistant_reasoning(2, "turn-1", "old answer", "REASON_OLD", Some("sig-old")),
        (
            3,
            Item::UserMessage {
                item_id: ItemId::new("item-3"),
                turn_id: TurnId::new("turn-2".to_string()),
                content: vec![ContentBlock::Text {
                    text: "second".to_string(),
                }],
                system: false,
            },
        ),
        assistant_reasoning(4, "turn-2", "mid answer", "REASON_MID", Some("sig-mid")),
        (
            5,
            Item::UserMessage {
                item_id: ItemId::new("item-5"),
                turn_id: TurnId::new("turn-3".to_string()),
                content: vec![ContentBlock::Text {
                    text: "third".to_string(),
                }],
                system: false,
            },
        ),
        assistant_reasoning(6, "turn-3", "new answer", "REASON_NEW", Some("sig-new")),
    ];
    let turn = TurnId::new("turn-3".to_string());
    let base = autonomous_policy();

    // Cờ bật ở L1: reasoning lượt cũ thành placeholder, hai lượt gần nhất nguyên.
    let policy_on = ContextPolicy {
        reasoning_from_l1: true,
        ..base
    };
    let mut state = ProjectionState::default();
    let messages = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy_on,
        &mut state,
        100_000,
        &turn,
    );
    assert_eq!(state.level, context::ProjectionLevel::L1);
    let reasoning = reasoning_parts(&messages);
    assert_eq!(reasoning.len(), 3);
    assert_eq!(reasoning[0].0, "[reasoning masked: 10 chars]");
    assert_eq!(reasoning[0].1, None, "chữ ký bị bỏ khi reasoning bị che");
    assert_eq!(
        reasoning[1],
        ("REASON_MID".to_string(), Some("sig-mid".to_string()))
    );
    assert_eq!(
        reasoning[2],
        ("REASON_NEW".to_string(), Some("sig-new".to_string()))
    );

    // Cờ tắt ở L1: không che.
    let mut state_off = ProjectionState::default();
    let messages_off = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &base,
        &mut state_off,
        100_000,
        &turn,
    );
    assert_eq!(state_off.level, context::ProjectionLevel::L1);
    let reasoning_off = reasoning_parts(&messages_off);
    assert_eq!(
        reasoning_off[0],
        ("REASON_OLD".to_string(), Some("sig-old".to_string()))
    );
    assert_eq!(
        reasoning_off[1],
        ("REASON_MID".to_string(), Some("sig-mid".to_string()))
    );

    // Ở L2 như cũ: reasoning lượt cũ bị che kể cả khi cờ tắt.
    let mut state_l2 = ProjectionState::default();
    let messages_l2 = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &base,
        &mut state_l2,
        140_000,
        &turn,
    );
    assert_eq!(state_l2.level, context::ProjectionLevel::L2);
    let reasoning_l2 = reasoning_parts(&messages_l2);
    assert_eq!(reasoning_l2[0].0, "[reasoning masked: 10 chars]");
    assert_eq!(reasoning_l2[0].1, None);
    assert_eq!(
        reasoning_l2[1],
        ("REASON_MID".to_string(), Some("sig-mid".to_string()))
    );
}

#[tokio::test]
async fn interactive_masking_masks_old_results_without_autonomous_suffix() {
    let fixture = fixture(&[]);
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "c1",
        "run_command",
        r#"{"command":"cmd1"}"#,
        &format!("OLD1_MARK {}", "x".repeat(800)),
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "c2",
        "run_command",
        r#"{"command":"cmd2"}"#,
        &format!("OLD2_MARK {}", "y".repeat(800)),
        false,
    ));
    items.extend(pair_with(
        6,
        "turn-1",
        "c3",
        "run_command",
        r#"{"command":"cmd3"}"#,
        &format!("NEW3_MARK {}", "z".repeat(800)),
        false,
    ));
    let base = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
    let policy = ContextPolicy {
        interactive_masking: true,
        keep_recent_results: 1,
        mask_tranche_bytes: 65_536,
        prepare: Some(100),
        ..base
    };
    let turn = TurnId::new("turn-1".to_string());
    let mut state = ProjectionState::default();
    let messages = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &turn,
    );
    assert!(
        tool_result_content(&messages, "c1").starts_with("[masked: run_command"),
        "kết quả cũ phải bị thay summary"
    );
    assert!(
        tool_result_content(&messages, "c2").starts_with("[masked: run_command"),
        "kết quả cũ phải bị thay summary"
    );
    assert!(
        tool_result_content(&messages, "c3").contains("NEW3_MARK"),
        "kết quả mới nhất phải còn nguyên"
    );
    assert_eq!(
        messages.last().expect("last message").role,
        Role::Tool,
        "interactive không được thêm hậu tố pinned/marker của autonomous"
    );
    for text in all_texts(&messages) {
        assert!(!text.starts_with("## Pinned state"), "{text}");
        assert!(!text.starts_with("Context: ~"), "{text}");
    }

    // Cờ tắt: byte-identical với đường interactive cũ.
    let policy_off = ContextPolicy {
        interactive_masking: false,
        ..policy
    };
    let mut state_off = ProjectionState::default();
    let messages_off = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy_off,
        &mut state_off,
        1_000,
        &turn,
    );
    assert_eq!(
        messages_off,
        context::build_messages_with_policy(&*fixture.workspace, &items, None, &policy_off)
    );
    assert!(tool_result_content(&messages_off, "c1").contains("OLD1_MARK"));
    assert!(tool_result_content(&messages_off, "c2").contains("OLD2_MARK"));
    assert!(tool_result_content(&messages_off, "c3").contains("NEW3_MARK"));

    // keep_recent_results = 0: cờ bật vẫn giữ nguyên hành vi cũ.
    let policy_zero = ContextPolicy {
        interactive_masking: true,
        keep_recent_results: 0,
        ..policy
    };
    let mut state_zero = ProjectionState::default();
    let messages_zero = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy_zero,
        &mut state_zero,
        1_000,
        &turn,
    );
    assert_eq!(
        messages_zero,
        context::build_messages_with_policy(&*fixture.workspace, &items, None, &policy_zero)
    );
    assert!(tool_result_content(&messages_zero, "c1").contains("OLD1_MARK"));

    // Autonomous không bị ảnh hưởng bởi cờ interactive_masking.
    let auto_base = autonomous_policy();
    let auto_on = ContextPolicy {
        interactive_masking: true,
        ..auto_base
    };
    let mut auto_state_base = ProjectionState::default();
    let auto_messages_base = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &auto_base,
        &mut auto_state_base,
        100_000,
        &turn,
    );
    let mut auto_state_on = ProjectionState::default();
    let auto_messages_on = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &auto_on,
        &mut auto_state_on,
        100_000,
        &turn,
    );
    assert_eq!(auto_messages_base, auto_messages_on);
}

#[tokio::test]
async fn dedupe_unchanged_reads_marks_identical_repeats_only_when_enabled() {
    let fixture = fixture(&[]);
    let content = "hello\nworld";
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "r1",
        "read_file",
        r#"{"path":"a.txt"}"#,
        content,
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "r2",
        "read_file",
        r#"{"path":"a.txt"}"#,
        content,
        false,
    ));
    items.extend(pair_with(
        6,
        "turn-1",
        "r3",
        "read_file",
        r#"{"path":"a.txt"}"#,
        "changed content",
        false,
    ));
    items.extend(pair_with(
        8,
        "turn-1",
        "r4",
        "read_file",
        r#"{"path":"b.txt"}"#,
        content,
        false,
    ));
    let policy_on = ContextPolicy {
        dedupe_unchanged_reads: true,
        ..ContextPolicy::default()
    };
    let messages =
        context::build_messages_with_policy(&*fixture.workspace, &items, None, &policy_on);
    assert_eq!(tool_result_content(&messages, "r1"), content);
    assert_eq!(
        tool_result_content(&messages, "r2"),
        format!(
            "[read_file a.txt unchanged: identical to earlier result ({} bytes); use that content]",
            content.len()
        )
    );
    assert_eq!(
        tool_result_content(&messages, "r3"),
        "changed content",
        "nội dung đổi phải render đầy đủ"
    );
    assert_eq!(
        tool_result_content(&messages, "r4"),
        content,
        "read_file khác path không bị dedupe"
    );

    // Cờ tắt: byte-identical với hành vi cũ.
    let messages_off = context::build_messages_with_policy(
        &*fixture.workspace,
        &items,
        None,
        &ContextPolicy::default(),
    );
    assert_eq!(
        messages_off,
        context::build_messages(&*fixture.workspace, &items, None)
    );
    assert_eq!(tool_result_content(&messages_off, "r2"), content);

    // Đường projected: kết quả đầu bị masked thì kết quả sau vẫn đầy đủ.
    let big = format!("BIG_READ {}", "x".repeat(700));
    let mut big_items = vec![user_item(1, "task")];
    big_items.extend(pair_with(
        2,
        "turn-1",
        "m1",
        "read_file",
        r#"{"path":"big.txt"}"#,
        &big,
        false,
    ));
    big_items.extend(pair_with(
        4,
        "turn-1",
        "m2",
        "read_file",
        r#"{"path":"big.txt"}"#,
        &big,
        false,
    ));
    let projected_policy = ContextPolicy {
        keep_recent_results: 1,
        dedupe_unchanged_reads: true,
        ..autonomous_policy()
    };
    let mut state = ProjectionState::default();
    let projected = context::build_messages_projected(
        &*fixture.workspace,
        &big_items,
        None,
        &projected_policy,
        &mut state,
        100_000,
        &TurnId::new("turn-1".to_string()),
    );
    assert!(
        tool_result_content(&projected, "m1").starts_with("[masked: read_file"),
        "kết quả đầu bị masked"
    );
    assert_eq!(
        tool_result_content(&projected, "m2"),
        big,
        "kết quả đầu bị masked thì kết quả sau không dedupe theo nó"
    );
}

fn tool_call_arguments_all(messages: &[Message], id: &str) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::ToolCall {
                id: call_id,
                arguments_json,
                ..
            } if call_id == id => Some(arguments_json.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn collapse_write_arguments_pairs_results_by_call_occurrence_not_id() {
    let fixture = fixture(&[]);
    let first_args = r#"{"path":"first.txt","content":"FIRST_BODY"}"#.to_string();
    let second_args = r#"{"path":"second.txt","content":"SECOND_BODY"}"#.to_string();
    let third_args = r#"{"path":"third.txt","content":"THIRD_BODY"}"#.to_string();
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "call-0",
        "write_file",
        &first_args,
        "ok",
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "call-0",
        "write_file",
        &second_args,
        "denied",
        true,
    ));
    items.push((
        6,
        Item::AssistantMessage {
            item_id: ItemId::new("item-6"),
            turn_id: TurnId::new("turn-1".to_string()),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from("call-0"),
                tool: "write_file".to_string(),
                arguments: third_args.clone(),
            }],
        },
    ));
    let policy = ContextPolicy {
        collapse_write_arguments: true,
        ..autonomous_policy()
    };
    let mut state = ProjectionState::default();
    let messages = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &TurnId::new("turn-1".to_string()),
    );
    assert!(state.collapsed_write_seqs.contains(&2));
    assert!(!state.collapsed_write_seqs.contains(&4));
    assert!(!state.collapsed_write_seqs.contains(&6));
    let calls = tool_call_arguments_all(&messages, "call-0");
    assert_eq!(calls.len(), 3);
    let first: serde_json::Value = serde_json::from_str(&calls[0]).expect("valid json");
    assert_eq!(first["_collapsed"].as_str(), Some("write_args"));
    assert_eq!(first["paths"], json!(["first.txt"]));
    assert_eq!(
        calls[1], second_args,
        "lời gọi sau lỗi cùng id không được collapse"
    );
    assert_eq!(
        calls[2], third_args,
        "lời gọi sau chưa có result cùng id không được collapse"
    );
}

#[tokio::test]
async fn dedupe_unchanged_reads_pairs_reads_by_call_occurrence_not_id() {
    let fixture = fixture(&[]);
    let content = "same content";
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "call-0",
        "read_file",
        r#"{"path":"a.txt"}"#,
        content,
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "call-0",
        "read_file",
        r#"{"path":"b.txt"}"#,
        content,
        false,
    ));
    items.extend(pair_with(
        6,
        "turn-1",
        "call-0",
        "read_file",
        r#"{"path":"a.txt"}"#,
        content,
        false,
    ));
    let policy = ContextPolicy {
        dedupe_unchanged_reads: true,
        ..ContextPolicy::default()
    };
    let messages = context::build_messages_with_policy(&*fixture.workspace, &items, None, &policy);
    let results: Vec<String> = messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            content.to_string(),
            content.to_string(),
            format!(
                "[read_file a.txt unchanged: identical to earlier result ({} bytes); use that content]",
                content.len()
            ),
        ],
        "cùng id call-0 nhưng khác path không được dedupe nhầm; lần đọc lại a.txt mới là marker"
    );
}

#[tokio::test]
async fn interactive_masking_below_prepare_is_byte_identical_and_waits_for_tranche() {
    let fixture = fixture(&[]);
    let mut items = vec![user_item(1, "task")];
    items.extend(pair_with(
        2,
        "turn-1",
        "c1",
        "run_command",
        r#"{"command":"cmd1"}"#,
        &format!("OLD1_MARK {}", "x".repeat(800)),
        false,
    ));
    items.extend(pair_with(
        4,
        "turn-1",
        "c2",
        "run_command",
        r#"{"command":"cmd2"}"#,
        &format!("NEW2_MARK {}", "y".repeat(800)),
        false,
    ));
    let base = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
    let below = ContextPolicy {
        interactive_masking: true,
        keep_recent_results: 1,
        mask_tranche_bytes: 65_536,
        prepare: Some(10_000),
        ..base
    };
    let turn = TurnId::new("turn-1".to_string());
    let mut state = ProjectionState::default();
    let messages = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &below,
        &mut state,
        1_000,
        &turn,
    );
    assert_eq!(
        messages,
        context::build_messages_with_policy(&*fixture.workspace, &items, None, &below),
        "dưới prepare phải byte-identical với đường interactive cũ"
    );
    assert_eq!(state.level, context::ProjectionLevel::Full);
    assert!(state.masked_seqs.is_empty());

    // Qua prepare: tranche đầu tiên che kết quả cũ; tăng thêm dưới tranche
    // thì không recompute (mask/prefix giữ nguyên).
    let policy = ContextPolicy {
        prepare: Some(100),
        ..below
    };
    let mut state = ProjectionState::default();
    let first = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &turn,
    );
    assert_eq!(state.level, context::ProjectionLevel::L1);
    assert!(tool_result_content(&first, "c1").starts_with("[masked: run_command"));
    assert!(tool_result_content(&first, "c2").contains("NEW2_MARK"));
    let masked_before = state.masked_seqs.clone();
    let tranche_before = state.tranche_bytes;
    let mut grown = items.clone();
    grown.extend(pair_with(
        6,
        "turn-1",
        "c3",
        "run_command",
        r#"{"command":"cmd3"}"#,
        &format!("NEW3_MARK {}", "z".repeat(800)),
        false,
    ));
    let second = context::build_messages_projected(
        &*fixture.workspace,
        &grown,
        None,
        &policy,
        &mut state,
        1_000,
        &turn,
    );
    assert_eq!(
        state.masked_seqs, masked_before,
        "tăng dưới tranche không được recompute"
    );
    assert_eq!(state.tranche_bytes, tranche_before);
    assert!(
        tool_result_content(&second, "c2").contains("NEW2_MARK"),
        "chưa tới tranche thì kết quả cũ không bị che thêm"
    );
    assert!(tool_result_content(&second, "c3").contains("NEW3_MARK"));
}
