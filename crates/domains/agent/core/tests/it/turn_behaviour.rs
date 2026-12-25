//! Hành vi ở ranh giới của `drive_turn`: hook `UserPromptSubmit`, chọn model
//! auto lỗi, context overflow khi nén lỗi/quá hạn/hủy, lượt autonomous chỉ
//! đọc, hook stop sau đợt tool và nén lỗi sau đợt tool (autonomous).

use windagent_agent_testkit as common;

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use common::*;
use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent_api::hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, ToolHookRunner, UserPromptHookInput,
};
use windagent_agent_api::item::Item;
use windagent_gateway::{GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_policy_api::PermissionCategory;
use windagent_session_api::log::StoredEvent;
use windagent_session_api::{ContentBlock, ModeSource, SessionMode, TurnState};
use windagent_session_store::read_log;
use windagent_types::ModelRef;

const OVERFLOW_BODY: &str =
    "This model's maximum context length is 128000 tokens; prompt is too long";

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

fn overflow_error() -> Vec<Result<ModelEvent, GatewayError>> {
    vec![Err(GatewayError::Client {
        status: 400,
        body: OVERFLOW_BODY.to_string(),
    })]
}

fn notes(session: &Session) -> Vec<String> {
    session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::Note { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn error_messages(session: &Session) -> Vec<String> {
    session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::Error { message, .. } => Some(message),
            _ => None,
        })
        .collect()
}

/// Hook điều khiển được từ test: trả `prompt` cho `UserPromptSubmit`, có thể
/// hủy lượt ngay trong hook, và có thể xin dừng sau đợt tool.
struct BehaviourHook {
    prompt: HookLifecycleOutcome,
    cancel_on_prompt: bool,
    after_tool_stop: Option<String>,
    session: Mutex<Option<Weak<Session>>>,
}

impl BehaviourHook {
    fn new(prompt: HookLifecycleOutcome) -> Self {
        Self {
            prompt,
            cancel_on_prompt: false,
            after_tool_stop: None,
            session: Mutex::new(None),
        }
    }

    fn attach(&self, session: &Arc<Session>) {
        *self.session.lock().expect("hook session") = Some(Arc::downgrade(session));
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.session
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(Weak::upgrade))
    }
}

impl ToolHookRunner for BehaviourHook {
    fn before_tool<'a>(
        &'a self,
        _input: BeforeToolHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, BeforeToolDecision> {
        Box::pin(async { BeforeToolDecision::Continue })
    }

    fn after_tool<'a>(
        &'a self,
        input: AfterToolHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, AfterToolEffect> {
        let stop = self.after_tool_stop.clone();
        let session = self.session();
        Box::pin(async move {
            if let Some(reason) = stop
                && let Some(session) = session
            {
                session.request_hook_stop(input.turn_id, reason);
            }
            AfterToolEffect::default()
        })
    }

    fn on_user_prompt_submit<'a>(
        &'a self,
        input: UserPromptHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        let outcome = self.prompt.clone();
        let cancel = self.cancel_on_prompt;
        let session = self.session();
        Box::pin(async move {
            if cancel && let Some(session) = session {
                let _ = session.cancel(Some(input.turn_id)).await;
            }
            outcome
        })
    }
}

#[tokio::test]
async fn user_prompt_submit_blocked_fails_turn_without_model_call() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let hook = Arc::new(BehaviourHook::new(HookLifecycleOutcome {
        blocked: Some("Nội dung bị chặn bởi hook.".to_string()),
        ..HookLifecycleOutcome::default()
    }));
    session.set_tool_hook_runner(hook);
    let gateway = ScriptedGateway::new();

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "error");
    assert_eq!(outcome.error.as_deref(), Some("Nội dung bị chặn bởi hook."));
    assert_eq!(
        gateway.call_count(),
        0,
        "prompt bị hook chặn không được gọi model"
    );
    assert_eq!(
        error_messages(&session),
        vec!["Nội dung bị chặn bởi hook.".to_string()]
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Failed, "error".to_string())]
    );
}

#[tokio::test]
async fn user_prompt_submit_context_reaches_first_model_request() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let hook = Arc::new(BehaviourHook::new(HookLifecycleOutcome {
        additional_context: Some("prompt-context-marker".to_string()),
        ..HookLifecycleOutcome::default()
    }));
    session.set_tool_hook_runner(hook);
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("đã nhận"));

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 1);
    let requests = gateway.requests();
    assert!(
        request_text(&requests[0]).contains("prompt-context-marker"),
        "model request đầu phải thấy context từ hook:\n{}",
        request_text(&requests[0])
    );
    assert!(
        notes(&session)
            .iter()
            .any(|note| note == "prompt-context-marker"),
        "context của hook phải được ghi thành Note: {:?}",
        notes(&session)
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Completed, "end_turn".to_string())]
    );
}

#[tokio::test]
async fn user_prompt_submit_stop_reason_records_context_and_stops() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let hook = Arc::new(BehaviourHook::new(HookLifecycleOutcome {
        stop_reason: Some("dừng theo yêu cầu hook".to_string()),
        ..HookLifecycleOutcome::default()
    }));
    session.set_tool_hook_runner(hook);
    let gateway = ScriptedGateway::new();

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "hook_stop");
    assert_eq!(gateway.call_count(), 0, "hook dừng không được gọi model");
    assert!(
        notes(&session)
            .iter()
            .any(|note| note == "dừng theo yêu cầu hook"),
        "stop_reason phải được ghi thành Note: {:?}",
        notes(&session)
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Completed, "hook_stop".to_string())]
    );
}

#[tokio::test]
async fn user_prompt_submit_cancel_ends_turn_cancelled() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let mut hook = BehaviourHook::new(HookLifecycleOutcome::default());
    hook.cancel_on_prompt = true;
    let hook = Arc::new(hook);
    hook.attach(&session);
    session.set_tool_hook_runner(hook);
    let gateway = ScriptedGateway::new();

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Cancelled);
    assert_eq!(outcome.stop_reason, "cancelled");
    assert_eq!(
        gateway.call_count(),
        0,
        "lượt bị hủy trong hook không được gọi model"
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Cancelled, "cancelled".to_string())]
    );
}

#[tokio::test]
async fn auto_resolve_error_ends_turn_before_any_model_call() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session
        .set_model(ModelRef::auto())
        .await
        .expect("set auto model");
    let gateway = ScriptedGateway::new();
    gateway.push_auto(Err(GatewayError::Client {
        status: 400,
        body: "route hỏng".to_string(),
    }));

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "error");
    assert_eq!(outcome.error.as_deref(), Some("route hỏng"));
    assert_eq!(gateway.auto_call_count(), 1);
    assert_eq!(gateway.call_count(), 0, "resolve lỗi không được gọi model");
    assert_eq!(error_messages(&session), vec!["route hỏng".to_string()]);
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Failed, "error".to_string())]
    );
}

#[tokio::test]
async fn auto_resolve_timeout_error_uses_error_string_as_message() {
    // Lỗi không phải Client có body: dùng nguyên chuỗi lỗi.
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session
        .set_model(ModelRef::auto())
        .await
        .expect("set auto model");
    let gateway = ScriptedGateway::new();
    gateway.push_auto(Err(GatewayError::Timeout));
    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(
        outcome.error.as_deref(),
        Some(GatewayError::Timeout.to_string().as_str())
    );
    assert_eq!(gateway.call_count(), 0);
}

struct BudgetParkGuard {
    key: String,
}

impl windagent_agent::session::permission::BackgroundGuard for BudgetParkGuard {
    fn on_decision<'a>(
        &'a self,
        _session: &'a Session,
        _action: &'a windagent_policy::Action,
        _decision: &'a windagent_policy::Decision,
        _args: &'a serde_json::Value,
        _tool: &'a str,
    ) -> BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict> {
        Box::pin(async { windagent_agent::session::permission::BackgroundVerdict::Allow })
    }

    fn on_budget_exhausted<'a>(
        &'a self,
        budget: Option<&'a Budget>,
        reason: &'a str,
    ) -> BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict> {
        Box::pin(async move {
            let Some(budget) = budget else {
                return windagent_agent::session::permission::BackgroundVerdict::Allow;
            };
            windagent_agent::session::permission::BackgroundVerdict::NeedsApproval(
                windagent_run_api::PendingApproval {
                    category: PermissionCategory::Budget,
                    reason: reason.to_string(),
                    details: budget.id.clone(),
                    action_key: self.key.clone(),
                },
            )
        })
    }
}

#[tokio::test]
async fn auto_resolve_budget_exhausted_records_pending_approval() {
    let fixture = fixture(&[]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session
        .set_model(ModelRef::auto())
        .await
        .expect("set auto model");
    session.set_background_options(windagent_agent::session::permission::BackgroundOptions {
        guard: Arc::new(BudgetParkGuard {
            key: "auto-budget-key".to_string(),
        }),
        step_limit: 8,
        token_limit: 0,
        usage: Arc::default(),
    });
    let budget = Budget {
        id: "eng".to_string(),
        scope: BudgetScope::Department,
        provider_id: None,
        scope_id: Some("eng".to_string()),
        period: BudgetPeriod::Day,
        limit_usd: "50".to_string(),
    };
    let gateway = ScriptedGateway::new();
    gateway.push_auto(Err(GatewayError::BudgetExhausted {
        budget: Some(Box::new(budget)),
    }));

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "budget_exhausted");
    assert_eq!(gateway.auto_call_count(), 1);
    assert_eq!(
        gateway.call_count(),
        0,
        "resolve hết ngân sách không gọi model"
    );
    let pending = session
        .take_background_pending()
        .expect("budget pending recorded");
    assert_eq!(pending.category, PermissionCategory::Budget);
    assert_eq!(pending.action_key, "auto-budget-key");
    assert_eq!(error_messages(&session).len(), 1);
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Failed, "budget_exhausted".to_string())]
    );
}

/// Gateway mà mọi lời gọi tóm tắt (tools rỗng) đều thất bại overflow, hoặc
/// treo tới khi bị hủy; lời gọi chính lấy kịch bản từ `ScriptedGateway`.
#[derive(Clone)]
struct SummaryGateway {
    main: ScriptedGateway,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    stall_summary: bool,
}

impl SummaryGateway {
    fn new(stall_summary: bool) -> Self {
        Self {
            main: ScriptedGateway::new(),
            requests: Arc::new(Mutex::new(Vec::new())),
            stall_summary,
        }
    }

    fn push(&self, events: Vec<Result<ModelEvent, GatewayError>>) {
        self.main.push(events);
    }

    fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().expect("requests").clone()
    }

    fn main_calls(&self) -> usize {
        self.requests()
            .iter()
            .filter(|request| !request.tools.is_empty())
            .count()
    }

    fn summary_calls(&self) -> usize {
        self.requests()
            .iter()
            .filter(|request| request.tools.is_empty())
            .count()
    }
}

impl ModelGateway for SummaryGateway {
    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.requests.lock().expect("requests").push(req.clone());
        let is_summary = req.tools.is_empty();
        let stream: BoxStream<'static, Result<ModelEvent, GatewayError>> = if is_summary {
            if self.stall_summary {
                Box::pin(stream::pending::<Result<ModelEvent, GatewayError>>())
            } else {
                Box::pin(stream::once(async {
                    Err(GatewayError::Client {
                        status: 400,
                        body: OVERFLOW_BODY.to_string(),
                    })
                }))
            }
        } else {
            Box::pin(self.main.stream(req, cancel))
        };
        stream
    }
}

async fn seed_read(session: &Arc<Session>, gateway: &SummaryGateway) {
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
async fn context_overflow_with_failed_compaction_notes_and_retries() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = SummaryGateway::new(false);
    seed_read(&session, &gateway).await;
    let requests_before = gateway.requests().len();

    gateway.push(overflow_error());
    gateway.push(text_reply("hoàn thành sau khi nén lỗi"));
    let turn = session
        .prompt(text("tiếp tục"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");

    assert_eq!(
        outcome.state,
        TurnState::Completed,
        "nén lỗi không được làm chết lượt: {outcome:?}"
    );
    assert!(session.compaction().expect("compaction").is_none());
    assert!(
        notes(&session)
            .iter()
            .any(|note| note.contains("Compaction failed")),
        "phải ghi Note khi nén ép thất bại: {:?}",
        notes(&session)
    );
    let requests = gateway.requests();
    let main_after = requests[requests_before..]
        .iter()
        .filter(|request| !request.tools.is_empty())
        .count();
    assert_eq!(
        main_after, 2,
        "main call phải được thử lại đúng một lần sau khi nén lỗi"
    );
    assert_eq!(
        gateway.main_calls(),
        2 + 2,
        "seed hai lời gọi chính, lượt mới thử main hai lần"
    );
    assert!(
        gateway.summary_calls() >= 1,
        "phải có ít nhất một lần thử tóm tắt"
    );
}

#[tokio::test]
async fn context_overflow_beyond_two_forced_compactions_fails_turn() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = SummaryGateway::new(false);
    seed_read(&session, &gateway).await;
    let main_before = gateway.main_calls();

    for _ in 0..3 {
        gateway.push(overflow_error());
    }
    let turn = session
        .prompt(text("tiếp tục"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");

    assert_eq!(outcome.state, TurnState::Failed);
    assert_eq!(outcome.stop_reason, "error");
    let error = outcome.error.as_deref().expect("error message");
    assert!(error.contains("Provider trả lỗi"), "{error}");
    assert_eq!(
        error_messages(&session),
        vec![error.to_string()],
        "lỗi cuối phải được ghi thành Item::Error"
    );
    assert_eq!(
        gateway.main_calls() - main_before,
        3,
        "chỉ được ép nén và thử lại tối đa hai lần"
    );
    let failed_notes = notes(&session)
        .into_iter()
        .filter(|note| note.contains("Compaction failed"))
        .count();
    assert_eq!(
        failed_notes, 2,
        "đúng hai lần ép nén thất bại trước khi chịu lỗi"
    );
    assert_eq!(
        turn_completed(&sink).last().cloned(),
        Some((TurnState::Failed, "error".to_string()))
    );
}

#[tokio::test]
async fn context_overflow_cancelled_during_forced_compaction_ends_cancelled() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = Arc::new(SummaryGateway::new(true));
    seed_read(&session, &gateway).await;
    let main_before = gateway.main_calls();
    gateway.push(overflow_error());

    let turn = session
        .prompt(text("tiếp tục"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::clone(&gateway);
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(2), || gateway.summary_calls() == 1).await,
        "lời gọi tóm tắt ép nén chưa bắt đầu"
    );
    session.cancel(Some(&turn)).await.expect("cancel");
    let outcome = handle.await.expect("join").expect("run");

    assert_eq!(outcome.state, TurnState::Cancelled);
    assert_eq!(outcome.stop_reason, "cancelled");
    assert!(
        notes(&session)
            .iter()
            .any(|note| note.contains("Compaction failed")),
        "nén ép bị hủy phải ghi Note nén lỗi: {:?}",
        notes(&session)
    );
    assert_eq!(
        gateway.main_calls(),
        main_before + 1,
        "hủy trong lúc nén ép không được gọi lại model chính"
    );
    assert!(session.compaction().expect("compaction").is_none());
    assert_eq!(
        turn_completed(&sink).last().cloned(),
        Some((TurnState::Cancelled, "cancelled".to_string()))
    );
}

#[tokio::test]
async fn autonomous_read_only_turn_completes_in_one_model_call() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("xong"));

    let turn = session.prompt(text("chỉ đọc"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");

    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "end_turn");
    assert_eq!(
        gateway.call_count(),
        1,
        "lượt chỉ đọc autonomous không bị nudge submit hay workflow gate"
    );
    assert!(
        notes(&session).is_empty(),
        "lượt chỉ đọc không sinh Note gate: {:?}",
        notes(&session)
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Completed, "end_turn".to_string())]
    );
}

#[tokio::test]
async fn after_tool_hook_stop_ends_turn_with_note_and_no_more_model_calls() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let mut hook = BehaviourHook::new(HookLifecycleOutcome::default());
    hook.after_tool_stop = Some("hook dừng sau tool".to_string());
    let hook = Arc::new(hook);
    hook.attach(&session);
    session.set_tool_hook_runner(hook);
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "a.txt"}))]));

    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");

    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "hook_stop");
    assert_eq!(
        gateway.call_count(),
        1,
        "hook dừng sau đợt tool không được gọi model thêm"
    );
    assert!(
        notes(&session)
            .iter()
            .any(|note| note == "hook dừng sau tool"),
        "lý do hook dừng phải được ghi thành Note: {:?}",
        notes(&session)
    );
    assert_eq!(
        turn_completed(&sink),
        vec![(TurnState::Completed, "hook_stop".to_string())]
    );
}

#[tokio::test]
async fn autonomous_post_batch_compaction_failure_notes_and_continues() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(1_048_576);
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("autonomous");
    let gateway = SummaryGateway::new(false);
    let mut first = tool_calls(&[("read_file", json!({"path": "note.txt"}))]);
    first.insert(0, ok(usage(140_000, 10)));
    gateway.push(first);
    gateway.push(text_reply("xong dù nén lỗi"));

    let turn = session.prompt(text("đọc tệp"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");

    assert_eq!(
        outcome.state,
        TurnState::Completed,
        "nén sau đợt tool lỗi không được làm chết lượt: {outcome:?}"
    );
    assert!(session.compaction().expect("compaction").is_none());
    assert!(
        notes(&session)
            .iter()
            .any(|note| note.contains("Compaction failed")),
        "nén sau đợt tool lỗi phải ghi Note: {:?}",
        notes(&session)
    );
    assert!(
        gateway.summary_calls() >= 1,
        "phải thử tóm tắt sau đợt tool vượt ngưỡng"
    );
}

/// Answers a cancelled call with an error, as the gateway service does.
struct CancelledCallGateway;

impl ModelGateway for CancelledCallGateway {
    fn stream(
        &self,
        _req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        stream::once(async move {
            cancel.cancelled().await;
            Err(GatewayError::Cancelled)
        })
    }
}

#[tokio::test]
async fn a_call_stopped_by_the_user_is_never_logged_as_failed() {
    // The error and the cancellation arrive together; either may be seen first.
    for _ in 0..20 {
        let fixture = fixture(&[]);
        let (session, _sink) = new_session(&fixture, "mock-1").await;
        let turn = session
            .prompt(text("làm việc"), None)
            .await
            .expect("prompt");
        let run_session = Arc::clone(&session);
        let turn_for_task = turn.clone();
        let handle = tokio::spawn(async move {
            run_session
                .run_turn(&turn_for_task, Arc::new(CancelledCallGateway))
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        session.cancel(Some(&turn)).await.expect("cancel");
        let outcome = handle.await.expect("join").expect("run");
        assert_eq!(outcome.state, TurnState::Cancelled);
        session.flush().await.expect("flush");

        let calls: Vec<_> = read_log(&fixture.log_path)
            .expect("read log")
            .events
            .into_iter()
            .filter_map(|record| match record.event {
                StoredEvent::ModelCallFinished(call) => Some((call.stop_reason, call.error)),
                _ => None,
            })
            .collect();
        assert_eq!(calls, vec![(Some("cancelled".to_string()), None)]);
    }
}
