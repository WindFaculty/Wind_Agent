use windagent_agent_context::window::ResolvePolicy as _;
use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_context::window as context;
use windagent_gateway::{GatewayError, ModelEvent};
use windagent_session_api::{ContentBlock, ModeSource, SessionMode, SessionUpdate, TurnState};

fn overflow_error() -> Vec<Result<ModelEvent, GatewayError>> {
    vec![Err(GatewayError::Client {
        status: 400,
        body: "This model's maximum context length is 128000 tokens; \\
               prompt is too long"
            .to_string(),
    })]
}

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

async fn seed_history(session: &Arc<windagent_agent::session::Session>, gateway: &ScriptedGateway) {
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
    let system = context::build_system(&*fixture.workspace, &items, Some(&compaction), "");
    assert!(system.contains("MỤC TIÊU: đọc tệp"), "{system}");
    let messages = context::build_messages(&*fixture.workspace, &items, Some(&compaction));
    let expected: usize = items
        .iter()
        .filter(|(seq, _)| *seq > compaction.covers_until_seq)
        .filter(|(_, item)| {
            matches!(
                item,
                windagent_agent_api::item::Item::UserMessage { .. }
                    | windagent_agent_api::item::Item::Note { .. }
                    | windagent_agent_api::item::Item::ToolResult { .. }
            ) || matches!(item, windagent_agent_api::item::Item::AssistantMessage { text, .. } if !text.is_empty())
                // P0 bug 3: compaction không còn cắt giữa assistant mang
                // tool call và tool result của nó, nên assistant chỉ chứa
                // tool call cũng được render (trước đây nó bị phủ mất và
                // tool result thành mồ côi).
                || matches!(item, windagent_agent_api::item::Item::AssistantMessage { tool_calls, .. } if !tool_calls.is_empty())
        })
        .count();
    // Brief K: the pinned first user message is kept even though the
    // compaction record covers it, so it adds one message at the front.
    assert_eq!(messages.len(), expected + 1, "{messages:?}");
    assert!(
        messages[0]
            .parts
            .iter()
            .any(|part| matches!(part, windagent_gateway::Part::Text(text) if text == "đọc tệp")),
        "first message must be the pinned task: {:?}",
        messages[0]
    );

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
async fn working_budget_compacts_at_the_autonomous_threshold() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    // Cửa sổ 1M nhưng mode Autonomous: ngân sách làm việc tuyệt đối
    // 90k/130k/150k thay vì ngưỡng theo cửa sổ (400k/475k).
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous mode");
    assert_eq!(
        session.thresholds(),
        context::Thresholds {
            prepare: 90_000,
            compact: 130_000,
            hard: 150_000,
        }
    );

    let gateway = ScriptedGateway::new();
    let mut first = tool_calls(&[("read_file", json!({"path": "note.txt"}))]);
    first.insert(0, ok(usage(140_000, 10)));
    gateway.push(first);
    // Autonomous summary phải đủ heading theo thứ tự (M4 P1.2 validation);
    // cụm "MỤC TIÊU: đọc tệp" giữ nguyên để assertion bên dưới còn ý nghĩa.
    gateway.push(text_reply(
        "## Objective\nMỤC TIÊU: đọc tệp\n## Spec checklist\n- [ ] đọc tệp\n\
         ## Decisions and constraints\nkhông có\n## Changed files\nnote.txt\n\
         ## Verification ledger\nkhông có\n## Open hypotheses\nkhông có\n\
         ## Blockers\nkhông có\n## Next steps\ntrả lời",
    ));
    gateway.push(text_reply("đã xong"));

    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);
    let compaction = session.compaction().expect("compaction").expect("record");
    assert!(
        compaction.tokens_before >= 130_000,
        "phải nén ở ngưỡng autonomous 130k, không đợi 475k: {}",
        compaction.tokens_before
    );
    assert!(compaction.tokens_after < compaction.tokens_before);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 3, "model, summary, model");
    assert!(
        requests[1].tools.is_empty(),
        "request 1 is the summary call"
    );
    assert_eq!(requests[1].tool_choice, windagent_gateway::ToolChoice::None);
    assert!(
        requests[2].system.contains("MỤC TIÊU: đọc tệp"),
        "summary must be swapped in before the next main call: {}",
        requests[2].system
    );
}

#[tokio::test]
async fn summary_context_overflow_shrinks_source_and_retries() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;

    let calls_before = gateway.call_count();
    gateway.push(overflow_error());
    gateway.push(text_reply("TÓM TẮT SAU KHI RÚT GỌN"));
    let prepared = session
        .prepare_summary_now(Arc::new(gateway.clone()), CancellationToken::new())
        .await
        .expect("prepare")
        .expect("prepared after shrink retry");
    assert_eq!(prepared.summary, "TÓM TẮT SAU KHI RÚT GỌN");
    assert_eq!(
        gateway.call_count(),
        calls_before + 2,
        "overflow must shrink and retry exactly once here"
    );
    let requests = gateway.requests();
    let first = request_text(&requests[calls_before]);
    let second = request_text(&requests[calls_before + 1]);
    assert!(
        second.len() < first.len(),
        "retried summary request must be smaller:\nfirst: {first}\nsecond: {second}"
    );
}

#[tokio::test]
async fn all_summary_attempts_fail_turn_continues_with_a_note() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;
    seed_history(&session, &gateway).await;

    // Next turn: a tool call reporting 120k input tokens crosses the compact
    // threshold (128k window), so the following step must compact first.
    let mut first = tool_calls(&[("read_file", json!({"path": "note.txt"}))]);
    first.insert(0, ok(usage(120_000, 10)));
    gateway.push(first);
    gateway.push(overflow_error());
    gateway.push(overflow_error());
    gateway.push(text_reply("xong dù nén thất bại"));

    let turn = session
        .prompt(text("đọc tiếp"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(
        outcome.state,
        TurnState::Completed,
        "compaction failure must not fail the turn: {outcome:?}"
    );
    assert!(
        session.compaction().expect("compaction").is_none(),
        "no compaction record may persist when every summary attempt fails"
    );
    let items = session.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(
            item,
            windagent_agent_api::item::Item::Note { text, .. }
                if text.contains("Compaction failed")
        )),
        "a Note must record the compaction failure: {items:?}"
    );
    // Summary attempts are bounded (at most 4) and small requests.
    let summary_calls = gateway
        .requests()
        .iter()
        .filter(|request| request.tools.is_empty())
        .count();
    assert!(
        (1..=4).contains(&summary_calls),
        "summary attempts must be bounded by 4, got {summary_calls}"
    );
}

#[tokio::test]
async fn main_call_context_overflow_forces_compaction_and_retries_the_step() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;

    gateway.push(overflow_error());
    gateway.push(text_reply("TÓM TẮT BẮT BUỘC"));
    gateway.push(text_reply("hoàn thành sau nén"));

    let turn = session
        .prompt(text("tiếp tục"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed, "{outcome:?}");

    let compaction = session
        .compaction()
        .expect("compaction")
        .expect("forced compaction record");
    assert_eq!(compaction.summary, "TÓM TẮT BẮT BUỘC");

    let requests = gateway.requests();
    assert_eq!(requests.len(), 5, "seed(2) + main + summary + retried main");
    assert!(!requests[2].tools.is_empty(), "request 2 is the main call");
    assert!(
        requests[3].tools.is_empty(),
        "request 3 is the summary call"
    );
    assert!(
        requests[4].system.contains("TÓM TẮT BẮT BUỘC"),
        "retried step must carry the forced summary: {}",
        requests[4].system
    );
}

#[tokio::test]
async fn post_compaction_estimate_includes_system_and_tools_overhead() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;

    gateway.push(text_reply("TÓM TẮT NGẮN"));
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("record");

    let items = session.items().expect("items");
    let tail_bytes: u64 = items
        .iter()
        .filter(|(seq, _)| *seq > compaction.covers_until_seq)
        .filter(|(_, item)| !matches!(item, windagent_agent_api::item::Item::Compaction { .. }))
        .map(|(_, item)| item.context_bytes())
        .sum();
    let system_bytes = context::build_system(&*fixture.workspace, &items, None, "").len() as u64;
    let tools_bytes: u64 = session
        .tool_specs()
        .expect("specs")
        .iter()
        .map(|tool| {
            (tool.name.len()
                + tool.description.len()
                + serde_json::to_string(&tool.parameters)
                    .expect("parameters")
                    .len()) as u64
        })
        .sum();
    let minimum = context::estimate_tokens(
        system_bytes + tools_bytes + compaction.summary.len() as u64 + tail_bytes,
    );
    assert!(
        session.estimated_tokens().expect("estimate") >= minimum,
        "post-compaction estimate must include system+tools overhead \
         (system={system_bytes} tools={tools_bytes} summary={} tail={tail_bytes})",
        compaction.summary.len()
    );
    assert!(
        tools_bytes > 0,
        "tool specs must contribute overhead in this scenario"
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

/// Bản tóm tắt hợp lệ đúng heading (M4 P1.2) cho các script gateway bên dưới.
fn headed_summary(objective_line: &str) -> String {
    format!(
        "## Objective\n{objective_line}\n## Spec checklist\n- [ ] việc\n\
         ## Decisions and constraints\nkhông có\n## Changed files\nkhông có\n\
         ## Verification ledger\nkhông có\n## Open hypotheses\nkhông có\n\
         ## Blockers\nkhông có\n## Next steps\nlàm tiếp"
    )
}

#[tokio::test]
async fn summary_request_reuses_the_main_prefix() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;
    let items = session.items().expect("items");

    let policy = windagent_agent_api::context_policy::ContextPolicy::from_settings(
        None,
        SessionMode::Autonomous,
        1_048_576,
    );
    let system_main =
        context::build_system_projected(&*fixture.workspace, &items, None, "", &policy);
    let mut state = context::ProjectionState::default();
    let messages_main = context::build_messages_projected(
        &*fixture.workspace,
        &items,
        None,
        &policy,
        &mut state,
        1_000,
        &items.last().expect("last").1.turn_id().clone(),
    );
    let request = context::summary_request_on_prefix(
        windagent_types::CallId::new("summary-1".to_string()),
        model_ref("mock-1"),
        system_main.clone(),
        messages_main.clone(),
        &context::summary_instruction(),
        false,
    );
    assert_eq!(
        request.system, system_main,
        "system phải dùng lại nguyên vẹn"
    );
    assert_eq!(
        request.messages.len(),
        messages_main.len() + 1,
        "chỉ thêm đúng một user message chỉ thị ở cuối"
    );
    assert_eq!(
        &request.messages[..messages_main.len()],
        &messages_main[..],
        "messages[..n] của summary phải byte-equal với request chính"
    );
    let instruction = &request.messages[messages_main.len()];
    assert!(
        instruction.parts.iter().any(|part| matches!(
            part,
            windagent_gateway::Part::Text(text) if *text == context::summary_instruction()
        )),
        "message cuối phải là summary_instruction: {instruction:?}"
    );
    assert!(
        context::summary_instruction().contains("## Open hypotheses"),
        "chỉ thị phải có heading Open hypotheses"
    );
    assert!(request.tools.is_empty());
    assert_eq!(request.tool_choice, windagent_gateway::ToolChoice::None);
}

#[tokio::test]
async fn inflated_summary_is_rejected_and_retried() {
    // Nhiều dòng ngắn: read_file (P2.3) cắt dòng quá dài, nên một dòng 30k
    // ký tự không còn tạo đủ lịch sử để luật tiến triển được áp dụng.
    let big = format!("{}\n", "x".repeat(99)).repeat(300);
    let fixture = fixture(&[("big.txt", &big)]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");

    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "big.txt"}))]));
    gateway.push(tool_calls(&[("read_file", json!({"path": "big.txt"}))]));
    gateway.push(text_reply("đã đọc"));
    let turn = session
        .prompt(text("đọc tệp lớn"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);

    let valid = headed_summary("đọc tệp lớn");
    let inflated = format!("{valid}\n{}", "x".repeat(60_000));
    assert!(
        context::summary_has_required_headings(&inflated),
        "bản phồng phải đủ heading để chỉ bị từ chối vì tiến triển"
    );
    let calls_before = gateway.call_count();
    gateway.push(text_reply(&inflated));
    gateway.push(text_reply(&valid));
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("record after retry");
    assert_eq!(compaction.summary, valid, "bản bị từ chối không được lưu");
    let summary_calls = gateway.requests()[calls_before..]
        .iter()
        .filter(|request| matches!(request.tool_choice, windagent_gateway::ToolChoice::None))
        .count();
    assert_eq!(summary_calls, 2, "phồng thì thử lại đúng một lần");
}

#[tokio::test]
async fn failed_summary_continues_with_hard_projection() {
    let big = "x".repeat(20_000);
    let fixture = fixture(&[("big.txt", &big)]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");

    // Seed 9 lần đọc lớn để có kết quả cũ ngoài tập bảo vệ 8 kết quả gần nhất.
    let gateway = ScriptedGateway::new();
    for _ in 0..9 {
        gateway.push(tool_calls(&[("read_file", json!({"path": "big.txt"}))]));
    }
    gateway.push(text_reply("seed xong"));
    let turn = session
        .prompt(text("đọc nhiều"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("seed run");
    assert_eq!(outcome.state, TurnState::Completed);

    // Lượt kế: usage 140k đẩy qua ngưỡng compact 130k; mọi lần thử tóm tắt
    // đều overflow → lượt đi tiếp với chiếu L3 thay vì chết.
    let mut first = tool_calls(&[("read_file", json!({"path": "big.txt"}))]);
    first.insert(0, ok(usage(140_000, 10)));
    gateway.push(first);
    for _ in 0..4 {
        gateway.push(overflow_error());
    }
    gateway.push(text_reply("xong dù nén thất bại"));
    let turn = session
        .prompt(text("đọc tiếp"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(
        outcome.state,
        TurnState::Completed,
        "tóm tắt thất bại không được làm chết lượt: {outcome:?}"
    );
    assert!(
        session.compaction().expect("compaction").is_none(),
        "không được lưu compaction record khi mọi lần thử đều hỏng"
    );
    let projection = session.projection_state().expect("projection");
    assert_eq!(
        projection.level,
        context::ProjectionLevel::L3,
        "thất bại phải buộc chiếu cứng L3"
    );
    let requests = gateway.requests();
    let last_main = requests.last().expect("last request");
    assert!(
        request_text(last_main).contains("[masked:"),
        "request sau thất bại phải chứa kết quả đã che:\n{}",
        request_text(last_main)
            .chars()
            .take(2_000)
            .collect::<String>()
    );
    let summary_calls = requests
        .iter()
        .filter(|request| matches!(request.tool_choice, windagent_gateway::ToolChoice::None))
        .count();
    assert!(
        (1..=4).contains(&summary_calls),
        "số lần thử tóm tắt có giới hạn, được {summary_calls}"
    );
}

struct BudgetExemptGuard;

impl windagent_agent::session::permission::BackgroundGuard for BudgetExemptGuard {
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

    fn approved_budget_identities(&self) -> Vec<String> {
        vec!["budget:exempt".to_string()]
    }
}

fn company_context() -> windagent_agent::session::CompanyContext {
    windagent_agent::session::CompanyContext {
        text: "## Company\nGoal: ship it.".to_string(),
        department_id: Some("eng".to_string()),
        project_id: Some("proj-1".to_string()),
        employee_id: Some("eng-1".to_string()),
        task_id: Some("task-1".to_string()),
        goal_id: Some("goal-1".to_string()),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
    }
}

fn assert_company_summary_budget_context(request: &windagent_gateway::ModelRequest) {
    let scope = request
        .spend_scope
        .as_ref()
        .expect("summary request carries the company spend scope");
    assert_eq!(scope.department_id.as_deref(), Some("eng"));
    assert_eq!(scope.project_id.as_deref(), Some("proj-1"));
    assert_eq!(scope.employee_id.as_deref(), Some("eng-1"));
    assert_eq!(scope.task_id.as_deref(), Some("task-1"));
    assert_eq!(scope.goal_id.as_deref(), Some("goal-1"));
    assert_eq!(request.budget_exemptions, vec!["budget:exempt".to_string()]);
}

fn company_summary_session(session: &Arc<windagent_agent::session::Session>) {
    session.set_company_context(company_context());
    session.set_background_options(windagent_agent::session::permission::BackgroundOptions {
        guard: Arc::new(BudgetExemptGuard),
        step_limit: 8,
        token_limit: 0,
        usage: Arc::default(),
    });
}

#[tokio::test]
async fn summary_request_of_company_session_carries_spend_scope_and_exemptions() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;
    company_summary_session(&session);

    let before = gateway.call_count();
    gateway.push(text_reply("TÓM TẮT"));
    session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("compaction");
    let requests = gateway.requests();
    assert_eq!(requests.len(), before + 1);
    assert!(requests[before].tools.is_empty(), "summary request");
    assert_company_summary_budget_context(&requests[before]);
}

#[tokio::test]
async fn autonomous_summary_request_of_company_session_carries_spend_scope() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    seed_history(&session, &gateway).await;
    company_summary_session(&session);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");

    let before = gateway.call_count();
    gateway.push(text_reply(&headed_summary("đọc tệp")));
    session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("compaction");
    let requests = gateway.requests();
    assert_eq!(requests.len(), before + 1);
    assert!(requests[before].tools.is_empty(), "summary request");
    assert_company_summary_budget_context(&requests[before]);
}
