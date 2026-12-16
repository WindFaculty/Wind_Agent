//! M4 P1.2: pinned tail ở hậu tố ephemeral — đổi `todo_write` chỉ đổi đuôi,
//! không đụng system hay history đã dựng trước đó.

mod common;

use common::*;
use serde_json::json;
use windagent_gateway::Part;
use windagent_protocol::v3::{ContentBlock, ModeSource, SessionMode, TurnState};

fn last_text(request: &windagent_gateway::ModelRequest) -> String {
    match &request.messages.last().expect("messages").parts[0] {
        Part::Text(text) => text.clone(),
        other => panic!("unexpected last part: {other:?}"),
    }
}

fn without_tail(request: &windagent_gateway::ModelRequest) -> Vec<windagent_gateway::Message> {
    // CT-7 (P4.3): hậu tố ephemeral gồm pinned rồi `<workflow>`; cả hai đều
    // là đuôi thay đổi theo todo_write, không thuộc history ổn định.
    request
        .messages
        .iter()
        .filter(|message| {
            !message.parts.iter().any(|part| {
                matches!(part, Part::Text(text) if text.starts_with("## Pinned state") || text.starts_with("<workflow"))
            })
        })
        .cloned()
        .collect()
}

fn pinned_text(request: &windagent_gateway::ModelRequest) -> String {
    request
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            Part::Text(text) if text.starts_with("## Pinned state") => Some(text.clone()),
            _ => None,
        })
        .expect("pinned tail present")
}

#[tokio::test]
async fn todo_update_changes_only_the_tail() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");

    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "todo_write",
        json!({"items": [{"text": "first task", "status": "in_progress"}]}),
    )]));
    // Hàng `completed` không probe bị P4.2 chặn cứng ở Autonomous (và từ
    // P4.3 pinned không đếm lần gọi lỗi đó), nên lần cập nhật hợp lệ này để
    // hàng đầu ở `in_progress`.
    gateway.push(tool_calls(&[(
        "todo_write",
        json!({"items": [
            {"text": "second task", "status": "in_progress"},
            {"text": "third task", "status": "pending"},
        ]}),
    )]));
    gateway.push(text_reply("xong"));
    // Finish pipeline autonomous (P4.3): nudge submit → bounce hàng mở x2 →
    // review bounce → hoàn tất theo trần; các request đầu vẫn giữ hợp đồng
    // tiền tố ở trên.
    for _ in 0..5 {
        gateway.push(text_reply("xong tiếp"));
    }

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "làm việc".to_string(),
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
    assert_eq!(
        requests.len(),
        8,
        "2 tool steps + final qua các trần bounce (nudge, hard x2, soft, review)"
    );
    // System byte-identical giữa các bước: todo_write không bao giờ viết lại
    // tiền tố đã cache.
    assert_eq!(requests[0].system, requests[1].system);
    assert_eq!(requests[1].system, requests[2].system);
    assert!(
        !requests[2].system.contains("second task"),
        "checklist không được nằm trong system:\n{}",
        requests[2].system
    );

    // History (trừ đuôi pinned) chỉ nối thêm, không đổi ở giữa.
    let h1 = without_tail(&requests[0]);
    let h2 = without_tail(&requests[1]);
    let h3 = without_tail(&requests[2]);
    assert!(h1.len() <= h2.len() && h2[..h1.len()] == h1[..]);
    assert!(h2.len() <= h3.len() && h3[..h2.len()] == h2[..]);

    // Đuôi pinned phản ánh đúng lần todo_write mới nhất; message cuối là
    // khối `<workflow>` đứng sau pinned theo CT-7.
    let tail2 = pinned_text(&requests[1]);
    assert!(tail2.starts_with("## Pinned state"), "{tail2}");
    assert!(tail2.contains("first task"), "{tail2}");
    let tail3 = pinned_text(&requests[2]);
    assert!(tail3.contains("second task"), "{tail3}");
    assert!(tail3.contains("third task"), "{tail3}");
    assert!(
        !tail3.contains("first task"),
        "todo_write cũ không được còn trong đuôi: {tail3}"
    );
    assert!(
        last_text(&requests[2]).starts_with("<workflow"),
        "workflow block là message cuối theo CT-7"
    );
}
