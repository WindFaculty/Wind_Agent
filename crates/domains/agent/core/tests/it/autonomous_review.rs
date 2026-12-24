//! M4 P4.3: review gate trong finish pipeline autonomous (marker từ
//! `request_review` với fake child qua QueueService, rulings trong final
//! text, budget-final downgrade). ScriptedGateway, không VM/mạng.

use windagent_agent_testkit as common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use common::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use windagent_agent_api::item::Item;
use windagent_agent_api::tool::subagent::{SpawnOutcome, SpawnRequest, SubagentService};
use windagent_session_api::{ModeSource, SessionMode, TurnState};

const TASK: &str = "Fix the widget: when state is green the probe must pass and the \
widget must render. The widget must raise WidgetError on an invalid name.";
const PROBE1: &str = "findstr /c:\"green\" .windagent\\state1.txt";
const PROBE2: &str = "findstr /c:\"WidgetError\" .windagent\\state2.txt";
const PROBE3: &str = "findstr /c:\"test-green\" .windagent\\state3.txt";

/// Như `common::tool_calls` nhưng id duy nhất toàn cục (id trùng giữa các
/// lần push sẽ ghi đè outcome trong ledger join theo tool_call_id).
fn tc(
    calls: &[(&str, Value)],
) -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let mut events = Vec::new();
    for (name, args) in calls {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        events.push(Ok(windagent_gateway::ModelEvent::ToolCallStart {
            index: n as u32,
            id: format!("call-{n}-{name}"),
            name: name.to_string(),
        }));
        events.push(Ok(windagent_gateway::ModelEvent::ToolCallArgsDelta {
            index: n as u32,
            delta: args.to_string(),
        }));
    }
    events.push(Ok(windagent_gateway::ModelEvent::Finish {
        reason: windagent_gateway::FinishReason::ToolCalls,
    }));
    events
}

fn prompt() -> Vec<windagent_session_api::ContentBlock> {
    vec![windagent_session_api::ContentBlock::Text {
        text: TASK.to_string(),
    }]
}

async fn autonomous_session(fixture: &Fixture) -> Arc<windagent_agent::session::Session> {
    let (session, _sink) = new_session(fixture, "mock-1").await;
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("set autonomous");
    session
}

fn rows(status: &str) -> Value {
    // `in_progress` chỉ đặt ở R1; các hàng còn lại pending (validate cứng
    // cấm hai hàng in_progress). `completed` đặt cho cả ba.
    let statuses = if status == "in_progress" {
        ["in_progress", "pending", "pending"]
    } else {
        ["completed", "completed", "completed"]
    };
    let items: Vec<Value> = [
        (
            "R1",
            "WHEN state is green THEN the probe passes",
            "when state is green the probe must pass",
            "probe exits 0",
            PROBE1,
            "spec",
        ),
        (
            "R2",
            "WHEN the name is invalid THEN WidgetError is raised",
            "must raise WidgetError on an invalid name",
            "WidgetError raised",
            PROBE2,
            "error",
        ),
        (
            "R3",
            "WHEN the fix lands THEN existing tests still pass",
            "the probe must pass",
            "test-green marker found",
            PROBE3,
            "regression",
        ),
    ]
    .into_iter()
    .zip(statuses)
    .map(
        |((id, text, spec_ref, expected, probe, kind), row_status)| {
            json!({"id": id, "text": text, "status": row_status, "spec_ref": spec_ref,
               "expected": expected, "probe": probe, "kind": kind})
        },
    )
    .collect();
    json!({"items": items})
}

type Events = Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>>;

fn todo(status: &str) -> Events {
    tc(&[("todo_write", rows(status))])
}

fn run_cmd(command: &str) -> (&'static str, Value) {
    ("run_command", json!({"command": command, "shell": "cmd"}))
}

fn write(path: &str, content: &str) -> (&'static str, Value) {
    ("write_file", json!({"path": path, "content": content}))
}

fn states_red() -> Events {
    tc(&[
        write(".windagent/state1.txt", "red\n"),
        write(".windagent/state2.txt", "red\n"),
        write(".windagent/state3.txt", "red\n"),
    ])
}

fn states_green() -> Events {
    tc(&[
        write(".windagent/state1.txt", "green\n"),
        write(".windagent/state2.txt", "WidgetError\n"),
        write(".windagent/state3.txt", "test-green\n"),
    ])
}

fn probes() -> Events {
    tc(&[run_cmd(PROBE1), run_cmd(PROBE2), run_cmd(PROBE3)])
}

fn edit_src(content: &str) -> Events {
    tc(&[write("src/a.rs", content)])
}

fn review_call() -> Events {
    tc(&[("request_review", json!({}))])
}

fn note_texts(session: &windagent_agent::session::Session) -> Vec<String> {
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

struct QueueService {
    replies: Arc<Mutex<VecDeque<String>>>,
}

impl QueueService {
    fn new(replies: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            replies: Arc::new(Mutex::new(replies.iter().map(|r| r.to_string()).collect())),
        })
    }
}

impl SubagentService for QueueService {
    fn spawn<'a>(&'a self, _request: SpawnRequest) -> BoxFuture<'a, Result<SpawnOutcome, String>> {
        let text = self
            .replies
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| READY_REPLY.to_string());
        Box::pin(async move {
            Ok(SpawnOutcome {
                text,
                is_error: false,
                cancelled: false,
                untrusted_source: "agent:internal".to_string(),
                child_session_id: None,
            })
        })
    }
}

const READY_REPLY: &str = "## Findings\nnone\nVERDICT: ready\n";
const FIX_FIRST_REPLY: &str = "## Findings\n\
F1 severity=Critical\n\
spec=\"when state is green the probe must pass\"\n\
location=src/a.rs:1\n\
claim=The widget renders the wrong theme in the green state.\n\
counterexample=state green -> wrong theme shown, expected correct theme\n\
fix=Handle the green state explicitly in src/a.rs.\n\
confidence=9\n\
false-positive=The green state is handled elsewhere.\n\
## Declined to judge\n- none\n\
VERDICT: fix-first\n";
const NO_VERDICT_REPLY: &str = "## Findings\nI looked at the diff and checked a few things.\n";

/// Đẩy các bước chung tới trạng thái ready-to-review (matrix đỏ → edit →
/// xanh → completed → probe xanh), trả gateway đã xếp hàng sẵn.
fn script_to_review(gateway: &ScriptedGateway) {
    gateway.push(todo("in_progress"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn v1() {}\n"));
    gateway.push(states_green());
    gateway.push(todo("completed"));
    gateway.push(probes());
}

async fn run(
    session: &Arc<windagent_agent::session::Session>,
    gateway: ScriptedGateway,
) -> TurnState {
    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run turn");
    outcome.state
}

#[tokio::test]
async fn ready_after_last_edit_satisfies_review_phase() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[READY_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    script_to_review(&gateway);
    gateway.push(review_call());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 10);
    assert!(
        note_texts(&session)
            .iter()
            .all(|note| !note.contains("Review gate:")),
        "ready review must not bounce: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn fix_first_blocks_until_edit() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[FIX_FIRST_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    script_to_review(&gateway);
    gateway.push(review_call());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(edit_src("pub fn v2() {}\n"));
    gateway.push(probes());
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("F1 [Critical]")),
        "fix-first finding must bounce until the file is edited: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn stale_ready_does_not_count() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[READY_REPLY, READY_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    script_to_review(&gateway);
    gateway.push(review_call());
    gateway.push(edit_src("pub fn v2() {}\n"));
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(review_call());
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("stale")),
        "ready before a later edit is stale and must bounce: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn missing_verdict_blocks() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[NO_VERDICT_REPLY, READY_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    script_to_review(&gateway);
    gateway.push(review_call());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(review_call());
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("no usable verdict")),
        "missing verdict must block with a re-run instruction: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn budget_final_downgrades_with_note() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    // 10 bước: từ step 5 budget_phase đã là FINAL (>=50% và còn <=10 bước).
    session.set_max_steps(10);
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn v1() {}\n"));
    gateway.push(todo("completed"));
    // Chưa từng chạy xanh sau edit: không có hạ cấp sẽ bounce uncovered.
    gateway.push(text_reply(
        "done\nREVIEW SKIPPED: budget final, no time for a review",
    ));
    gateway.push(text_reply(
        "done final\nREVIEW SKIPPED: budget final, no time for a review",
    ));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 7);
    let notes = note_texts(&session);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("budget-final downgrade") && note.contains("R1")),
        "downgrade note must name what was skipped: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .all(|note| !note.starts_with("Workflow gate (autonomous): phase")),
        "no hard bounce under budget-final downgrade: {notes:?}"
    );
}
