use windagent_agent_testkit as common;

use common::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use windagent_agent::session::Session;
use windagent_agent::session::permission::{SafetyGuard, SafetyOutcome};
use windagent_agent_api::item::Item;
use windagent_policy::{Action, Decision};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::{ToolCallId, TurnId};

struct Guard {
    calls: AtomicUsize,
    allow: bool,
}

impl SafetyGuard for Guard {
    fn judge<'a>(
        &'a self,
        _: &'a Session,
        _: &'a Action,
        decision: &'a Decision,
        _: &'a Value,
        _: &'a str,
        _: &'a ToolCallId,
        _: &'a TurnId,
    ) -> futures_util::future::BoxFuture<'a, SafetyOutcome> {
        assert!(!matches!(decision, Decision::Deny { .. }));
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if self.allow {
                SafetyOutcome::Allow
            } else {
                SafetyOutcome::Block("không phù hợp".into())
            }
        })
    }
}

async fn run(
    fixture: &Fixture,
    allow: bool,
    batches: &[Vec<(&str, Value)>],
    expected_calls: usize,
    state: TurnState,
) -> Vec<Item> {
    let (session, sink) = new_session(fixture, "mock").await;
    let guard = Arc::new(Guard {
        calls: AtomicUsize::new(0),
        allow,
    });
    session.set_safety_guard(guard.clone());
    let gateway = ScriptedGateway::new();
    for batch in batches {
        gateway.push(tool_calls(batch));
    }
    gateway.push(text_reply("Xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Kiểm tra".into(),
            }],
            None,
        )
        .await
        .unwrap();
    let outcome = tokio::time::timeout(
        Duration::from_secs(15),
        session.run_turn(&turn, Arc::new(gateway)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(permission_events(&sink).is_empty());
    assert_eq!(guard.calls.load(Ordering::SeqCst), expected_calls);
    assert_eq!(outcome.state, state);
    session
        .items()
        .unwrap()
        .into_iter()
        .map(|(_, item)| item)
        .collect()
}

#[tokio::test]
async fn tc_g7_007_protected_path_never_reaches_allow_guard() {
    let fixture = fixture(&[(".git/config", "fixture")]);
    let items = run(
        &fixture,
        true,
        &[vec![("read_file", json!({"path":".git/config"}))]],
        0,
        TurnState::Completed,
    )
    .await;
    assert!(items.iter().any(|item| matches!(item, Item::ToolResult {is_error:true,text,..} if text.contains("Bị chặn bởi chính sách"))),"{items:?}");
}

fn cmd(command: &str) -> (&'static str, Value) {
    ("run_command", json!({"command":command,"shell":"cmd"}))
}

#[tokio::test]
async fn auto_allows_policy_allow_and_ask_without_broker() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        true,
        &[vec![
            cmd("ver"),
            (
                "run_command",
                json!({"command":"echo g7-allowed","shell":"cmd","network":true}),
            ),
        ]],
        2,
        TurnState::Completed,
    )
    .await;
    assert!(items.iter().any(|item| matches!(item, Item::ToolResult {text,is_error:false,..} if text.contains("g7-allowed"))),"{items:?}");
}

#[tokio::test]
async fn git_status_bypasses_guard() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        false,
        &[vec![cmd("git status")]],
        0,
        TurnState::Completed,
    )
    .await;
    assert!(
        items
            .iter()
            .any(|item| matches!(item,Item::ToolResult {text,..} if !text.contains("Bị chặn")))
    );
}

#[tokio::test]
async fn auto_stops_after_three_blocks_across_batches_and_resets_on_fast_path() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        false,
        &[
            vec![cmd("ver"), cmd("echo ok"), cmd("ver")],
            vec![cmd("ver"), cmd("ver"), cmd("ver")],
        ],
        4,
        TurnState::Failed,
    )
    .await;
    assert_eq!(items.iter().filter(|item| matches!(item, Item::ToolResult {text,is_error:true,..} if text.contains("Bị chặn bởi auto mode: không phù hợp"))).count(),4);
    assert!(items.iter().any(|item| matches!(item, Item::Error {message,..} if message.contains("bị chặn liên tiếp 3 lần"))));
}

// Chỉ giả lập ranh giới công cụ. Việc phân quyền và chờ duyệt chạy qua vòng lặp thật.
struct Probe(
    windagent_agent_api::tool::ToolManifest,
    Action,
    Arc<AtomicUsize>,
);
impl windagent_agent_api::tool::Tool for Probe {
    fn manifest(&self) -> &windagent_agent_api::tool::ToolManifest {
        &self.0
    }
    fn actions(
        &self,
        _: &Value,
        _: &windagent_agent_api::tool::ToolContext,
    ) -> Result<Vec<Action>, String> {
        Ok(vec![self.1.clone()])
    }
    fn execute<'a>(
        &'a self,
        _: &'a windagent_agent_api::tool::ToolContext,
        _: Value,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent_api::tool::ToolOutcome> {
        self.2.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { windagent_agent_api::tool::ToolOutcome::ok("Đã chạy") })
    }
}

struct Background(bool);
impl windagent_agent::session::permission::BackgroundGuard for Background {
    fn on_decision<'a>(
        &'a self,
        _: &'a Session,
        _: &'a Action,
        decision: &'a Decision,
        _: &'a Value,
        _: &'a str,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict>
    {
        use windagent_agent::session::permission::BackgroundVerdict;
        Box::pin(async move {
            if self.0 {
                return BackgroundVerdict::AutoAllow;
            }
            let Decision::Ask {
                category, reason, ..
            } = decision
            else {
                return BackgroundVerdict::Allow;
            };
            BackgroundVerdict::NeedsApproval(windagent_run_api::PendingApproval {
                category: *category,
                reason: reason.clone(),
                details: String::new(),
                action_key: "test".into(),
            })
        })
    }
}

#[derive(Default)]
struct Recorder {
    model: AtomicUsize,
    blocked: AtomicUsize,
}

impl SafetyGuard for Recorder {
    fn judge<'a>(
        &'a self,
        _: &'a Session,
        _: &'a Action,
        _: &'a Decision,
        _: &'a Value,
        _: &'a str,
        _: &'a ToolCallId,
        _: &'a TurnId,
    ) -> futures_util::future::BoxFuture<'a, SafetyOutcome> {
        self.model.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { SafetyOutcome::Allow })
    }
    fn record_block<'a>(
        &'a self,
        _: &'a Session,
        _: &'a Action,
        _: &'a str,
        _: &'a ToolCallId,
        _: &'a TurnId,
        _: &'a str,
        _: &'a str,
    ) -> futures_util::future::BoxFuture<'a, ()> {
        self.blocked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

#[tokio::test]
async fn tc_g7_008_one_verdict_per_effect_and_no_broker_or_park_in_auto() {
    use windagent_desktop_api::BrowserTargetFacts;
    use windagent_memory_api::MemoryScope;
    use windagent_policy::{BrowserActionKind, PathFacts};
    use windagent_policy_api::PermissionDecision;
    use windagent_session_api::ToolKind;
    use windagent_types::RequestId;
    let mcp = Action::ExternalToolCall {
        server: "calendar".into(),
        tool: "create_event".into(),
        schema_hash: "v1".into(),
        read_only_hint: false,
    };
    let submit = Action::BrowserAction {
        kind: BrowserActionKind::Click,
        target: BrowserTargetFacts {
            is_submit_control: true,
            ..Default::default()
        },
    };
    let outside = Action::WriteFile {
        path: "D:/outside/file".into(),
        facts: PathFacts::default(),
    };
    let delete = Action::DeleteFile {
        path: "D:/outside/old".into(),
        facts: PathFacts::default(),
    };
    let memory = Action::MemoryWrite {
        scope: MemoryScope::User,
    };
    let download = Action::BrowserDownload {
        url: "https://example.invalid/file".into(),
        suggested_filename: "file".into(),
    };
    let payment = Action::BrowserAction {
        kind: BrowserActionKind::Press { submit: true },
        target: BrowserTargetFacts {
            urls: vec!["https://shop.example/checkout".into()],
            ..Default::default()
        },
    };
    let local = Action::DeleteFile {
        path: "D:/repo/build".into(),
        facts: PathFacts {
            inside_workspace: true,
            ..Default::default()
        },
    };
    for (action, auto, background, model, blocked, executed) in [
        (mcp.clone(), true, None, 1, 0, 1),
        (submit, true, None, 1, 0, 1),
        (payment, true, None, 0, 1, 0),
        (outside, true, None, 0, 1, 0),
        (delete, true, None, 1, 0, 1),
        (memory, true, None, 1, 0, 1),
        (download, true, None, 1, 0, 1),
        (mcp.clone(), true, Some(false), 1, 0, 1),
        (local, true, Some(true), 0, 0, 1),
        (mcp.clone(), false, Some(false), 0, 0, 0),
        (mcp, false, None, 0, 0, 0),
    ] {
        let fixture = fixture(&[]);
        let (session, sink) = new_session(&fixture, "mock").await;
        let calls = Arc::new(AtomicUsize::new(0));
        let guard = Arc::new(Recorder::default());
        if auto {
            session.set_safety_guard(guard.clone());
        }
        if let Some(waived) = background {
            session.set_background_options(
                windagent_agent::session::permission::BackgroundOptions {
                    guard: Arc::new(Background(waived)),
                    step_limit: 10,
                    token_limit: 100_000,
                    usage: Arc::default(),
                },
            );
        }
        session
            .register_tool(Arc::new(Probe(
                windagent_agent_api::tool::ToolManifest {
                    name: "probe".into(),
                    description: "Kiểm tra".into(),
                    parameters: json!({"type":"object"}),
                    kind: ToolKind::Other,
                    default_policy: windagent_agent_api::tool::DefaultPolicy::Auto,
                },
                action.clone(),
                calls.clone(),
            )))
            .unwrap();
        let gateway = ScriptedGateway::new();
        gateway.push(tool_calls(&[("probe", json!({}))]));
        gateway.push(text_reply("Xong"));
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "Kiểm tra".into(),
                }],
                None,
            )
            .await
            .unwrap();
        let running = session.clone();
        let handle = tokio::spawn(async move { running.run_turn(&turn, Arc::new(gateway)).await });
        if !auto && background.is_none() {
            assert!(
                wait_for(Duration::from_secs(3), || !permission_events(&sink)
                    .is_empty())
                .await
            );
            let event = permission_events(&sink).remove(0);
            session
                .permissions()
                .respond(
                    &RequestId::from(event.request_id),
                    PermissionDecision::Deny,
                    &event.token,
                )
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(guard.model.load(Ordering::SeqCst), model, "{action:?}");
        assert_eq!(guard.blocked.load(Ordering::SeqCst), blocked, "{action:?}");
        assert_eq!(calls.load(Ordering::SeqCst), executed, "{action:?}");
        assert_eq!(
            permission_events(&sink).len(),
            usize::from(!auto && background.is_none())
        );
        assert_eq!(
            session.take_background_pending().is_some(),
            !auto && background.is_some()
        );
    }
}
