use windagent_agent_testkit as common;

use std::collections::BTreeMap;

use common::*;
use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::{ContextProfile, ContextSettings};
use windagent_agent_context::window::{estimate_tokens, tool_specs_bytes};
use windagent_gateway::{GatewayError, ModelEvent, ModelGateway, ModelRequest, Part, Usage};
use windagent_session_api::log::{ContextBreakdown, StoredEvent};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_session_store::read_log;
use windagent_types::SafeU64;

const TEXT_MARKER: &str = "MARKER_CT01_SECRET_TEXT";
const ARG_MARKER: &str = "MARKER_CT01_SECRET_ARG";

/// Byte của các Part trong request (cùng công thức với `measure_request`).
fn part_bytes(request: &ModelRequest) -> u64 {
    request
        .messages
        .iter()
        .flat_map(|message| &message.parts)
        .map(|part| match part {
            Part::Text(text) | Part::Reasoning { text, .. } => text.len() as u64,
            Part::ToolCall {
                name,
                arguments_json,
                ..
            } => (name.len() + arguments_json.len()) as u64,
            Part::ToolResult { content, .. } => content.len() as u64,
            Part::Image { .. } => 0,
        })
        .sum()
}

/// Ước lượng token của một request, dùng làm `Usage.input` của gateway test.
fn request_tokens(request: &ModelRequest) -> u64 {
    let total =
        request.system.len() as u64 + tool_specs_bytes(&request.tools) + part_bytes(request);
    estimate_tokens(total)
}

/// Gateway bọc `ScriptedGateway`: mỗi call báo `Usage.input` bằng ước lượng
/// tính từ chính request đã gửi, để đối chiếu với `context_breakdown`.
struct MeasuringGateway {
    inner: ScriptedGateway,
}

impl ModelGateway for MeasuringGateway {
    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        let input = request_tokens(&req);
        let usage = ModelEvent::Usage(Usage {
            input,
            output: 0,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        });
        let inner = self.inner.stream(req, cancel);
        futures_util::stream::iter(vec![Ok(usage)]).chain(inner)
    }
}

fn part_in_request(request: &ModelRequest, needle: &str) -> bool {
    request
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| match part {
            Part::Text(text) | Part::Reasoning { text, .. } => text.contains(needle),
            Part::ToolCall {
                name,
                arguments_json,
                ..
            } => name.contains(needle) || arguments_json.contains(needle),
            Part::ToolResult { content, .. } => content.contains(needle),
            Part::Image { .. } => false,
        })
}

#[tokio::test]
async fn context_breakdown_records_each_model_call_without_content() {
    let fixture = fixture(&[
        (format!("{TEXT_MARKER}.txt").as_str(), "nội dung\n"),
        ("README.md", "hello\n"),
        ("AGENTS.md", "Hướng dẫn riêng của workspace cho test.\n"),
    ]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    let inner = ScriptedGateway::new();
    inner.push(tool_calls(&[
        ("list_dir", json!({"path": "."})),
        ("glob", json!({"pattern": format!("{ARG_MARKER}*")})),
    ]));
    inner.push(text_reply("Đã xong."));
    let gateway = std::sync::Arc::new(MeasuringGateway { inner });

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: format!("Hãy xem {TEXT_MARKER}"),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, gateway.clone())
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    session.flush().await.expect("flush");

    let requests = gateway.inner.requests();
    assert_eq!(requests.len(), 2);
    // Marker nằm trong user text, tool arguments và tool result của request 2.
    assert!(part_in_request(&requests[0], TEXT_MARKER));
    assert!(part_in_request(&requests[1], ARG_MARKER));
    assert!(part_in_request(&requests[1], TEXT_MARKER));

    let read = read_log(&fixture.log_path).expect("read log");
    let mut breakdowns: BTreeMap<String, ContextBreakdown> = BTreeMap::new();
    let mut finished: BTreeMap<String, windagent_session_api::log::ModelCallFinished> =
        BTreeMap::new();
    for record in &read.events {
        match &record.event {
            StoredEvent::ContextBreakdown(payload) => {
                assert!(
                    breakdowns
                        .insert(payload.call_id.to_string(), payload.clone())
                        .is_none(),
                    "mỗi call chỉ có một context_breakdown"
                );
            }
            StoredEvent::ModelCallFinished(payload) => {
                finished.insert(payload.call_id.to_string(), payload.clone());
            }
            _ => {}
        }
    }
    assert_eq!(breakdowns.len(), 2);
    assert_eq!(finished.len(), 2);
    assert_eq!(
        breakdowns.keys().collect::<Vec<_>>(),
        finished.keys().collect::<Vec<_>>()
    );

    for (index, request) in requests.iter().enumerate() {
        let key = request.call_id.to_string();
        let breakdown = breakdowns.get(&key).expect("breakdown cho call");
        let done = finished
            .get(&key)
            .expect("model_call_finished cùng call_id");
        assert_eq!(breakdown.call_id, request.call_id);
        assert_eq!(breakdown.turn_id, done.turn_id);

        // Bất biến tổng: tổng component == total_bytes == system + tools + parts.
        let sum: u64 = breakdown.components.values().map(|m| m.bytes).sum();
        assert_eq!(sum, breakdown.total_bytes);
        assert_eq!(
            breakdown.total_bytes,
            request.system.len() as u64 + tool_specs_bytes(&request.tools) + part_bytes(request)
        );
        assert_eq!(
            breakdown.total_tokens,
            estimate_tokens(breakdown.total_bytes)
        );
        for key in [
            "system_core",
            "workspace_instructions",
            "company_context",
            "memory",
            "skills_catalog",
            "mode_instructions",
            "repo_map",
            "model_adaptation",
            "compaction_summary",
            "tools",
            "user_text",
            "assistant_text",
            "reasoning",
            "tool_call_arguments",
            "tool_results",
            "images",
            "other",
        ] {
            assert!(breakdown.components.contains_key(key), "thiếu khoá {key}");
        }

        // Đối chiếu với Usage.input do gateway báo: cùng request, cùng công
        // thức ước lượng nên lệch cho phép tối đa 1 token (làm tròn).
        let input_tokens = done.input_tokens.expect("gateway báo Usage.input");
        assert!(
            input_tokens.abs_diff(breakdown.total_tokens) <= 1,
            "call {index}: breakdown {} vs input {input_tokens}",
            breakdown.total_tokens
        );

        // Không có nội dung message nào trong event.
        let serialized = serde_json::to_string(&StoredEvent::ContextBreakdown(breakdown.clone()))
            .expect("serialize breakdown");
        assert!(!serialized.contains(TEXT_MARKER), "{serialized}");
        assert!(!serialized.contains(ARG_MARKER), "{serialized}");
    }

    // Call 1 chưa có tool result; call 2 có cả tool call lẫn kết quả.
    let first = breakdowns
        .get(&requests[0].call_id.to_string())
        .expect("breakdown 1");
    assert!(first.tool_arguments.is_empty());
    assert!(first.tool_results.is_empty());
    assert_eq!(first.components["tool_call_arguments"].bytes, 0);
    // Snapshot system được truyền thật vào call site: AGENTS.md nằm ở
    // workspace_instructions thay vì bị gộp hết vào system_core.
    assert!(
        first.components["workspace_instructions"].bytes > 0,
        "workspace_instructions = {}",
        first.components["workspace_instructions"].bytes
    );

    let second = breakdowns
        .get(&requests[1].call_id.to_string())
        .expect("breakdown 2");
    let list_dir_args = &second.tool_arguments["list_dir"];
    assert_eq!(list_dir_args.count, 1);
    let expected_list_dir_bytes = requests[1]
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .find_map(|part| match part {
            Part::ToolCall {
                name,
                arguments_json,
                ..
            } if name == "list_dir" => Some((name.len() + arguments_json.len()) as u64),
            _ => None,
        })
        .expect("list_dir call trong request 2");
    assert_eq!(list_dir_args.bytes, expected_list_dir_bytes);
    assert_eq!(list_dir_args.tokens, estimate_tokens(list_dir_args.bytes));
    assert_eq!(second.tool_arguments["glob"].count, 1);
    assert!(second.tool_arguments["glob"].bytes > 0);
    let list_dir_results = &second.tool_results["list_dir"];
    assert_eq!(list_dir_results.count, 1);
    assert!(list_dir_results.bytes > 0);
    assert_eq!(
        second.components["tool_results"].bytes,
        second.tool_results.values().map(|m| m.bytes).sum::<u64>()
    );
    assert_eq!(second.masked_results, 0);
}

#[tokio::test]
async fn context_breakdown_is_recorded_for_failed_model_call() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(vec![Err(GatewayError::Client {
        status: 500,
        body: "boom".to_string(),
    })]);
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "thử lỗi".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    session.flush().await.expect("flush");

    let read = read_log(&fixture.log_path).expect("read log");
    let breakdowns: Vec<&ContextBreakdown> = read
        .events
        .iter()
        .filter_map(|record| match &record.event {
            StoredEvent::ContextBreakdown(payload) => Some(payload),
            _ => None,
        })
        .collect();
    let finished: Vec<_> = read
        .events
        .iter()
        .filter_map(|record| match &record.event {
            StoredEvent::ModelCallFinished(payload) => Some(payload),
            _ => None,
        })
        .collect();
    assert_eq!(breakdowns.len(), 1);
    assert_eq!(finished.len(), 1);
    assert_eq!(breakdowns[0].call_id, finished[0].call_id);
    let sum: u64 = breakdowns[0].components.values().map(|m| m.bytes).sum();
    assert_eq!(sum, breakdowns[0].total_bytes);
    assert_eq!(breakdowns[0].turn_id, finished[0].turn_id);
}

#[tokio::test]
async fn context_breakdown_reports_real_projection_mask_count() {
    // File đủ lớn để vượt MIN_MASK_BYTES (512 B) của projection.
    let big = "nội dung dài ".repeat(200);
    let fixture = fixture(&[("note.txt", big.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    session
        .set_context_settings(Some(ContextSettings {
            profile: ContextProfile::Autonomous,
            prepare: Some(SafeU64::saturating(1)),
            compact: Some(SafeU64::saturating(100_000)),
            hard: Some(SafeU64::saturating(100_000)),
            keep_recent_results: Some(SafeU64::saturating(0)),
            mask_tranche_bytes: Some(SafeU64::saturating(1)),
            repo_map_tokens: Some(SafeU64::saturating(0)),
            ..ContextSettings::default()
        }))
        .expect("context settings");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "note.txt"}))]));
    gateway.push(tool_calls(&[("read_file", json!({"path": "note.txt"}))]));
    gateway.push(text_reply("Xong."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "đọc lại tệp".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    session.flush().await.expect("flush");

    let read = read_log(&fixture.log_path).expect("read log");
    let breakdowns: Vec<&ContextBreakdown> = read
        .events
        .iter()
        .filter_map(|record| match &record.event {
            StoredEvent::ContextBreakdown(payload) => Some(payload),
            _ => None,
        })
        .collect();
    assert_eq!(breakdowns.len(), 3);
    // Call 2 giữ kết quả read_file mới nhất theo path; call 3 che kết quả cũ
    // của cùng path khi tranche tăng.
    assert_eq!(breakdowns[0].masked_results, 0);
    assert_eq!(breakdowns[1].masked_results, 0);
    assert!(
        breakdowns[2].masked_results >= 1,
        "masked_results = {}",
        breakdowns[2].masked_results
    );
    // Bất biến tổng vẫn giữ khi có kết quả đã che.
    for breakdown in breakdowns {
        let sum: u64 = breakdown.components.values().map(|m| m.bytes).sum();
        assert_eq!(sum, breakdown.total_bytes);
    }
}
