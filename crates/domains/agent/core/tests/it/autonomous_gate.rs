//! M4 P4.3: runtime gates của phiên Autonomous qua loop thật với
//! ScriptedGateway (không VM, không mạng). Probe dùng `findstr` của cmd:
//! exit 0 khi state file chứa mẫu xanh, exit 1 khi chưa — đỏ/xanh thật.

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
/// Luôn exit 1 sau khi in dòng FAILED tìm thấy (mô phỏng test runner hỏng).
const FAIL_PROBE: &str = "findstr /c:\"FAILED\" .windagent\\fail.txt & cmd /c exit 1";

/// Như `common::tool_calls` nhưng id duy nhất toàn cục: id trùng giữa các
/// lần push sẽ ghi đè outcome trong ledger join theo tool_call_id.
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

fn rows(status1: &str, status2: &str, status3: &str) -> Value {
    json!({"items": [
        {"id": "R1", "text": "WHEN state is green THEN the probe passes",
         "status": status1, "spec_ref": "when state is green the probe must pass",
         "expected": "probe exits 0", "probe": PROBE1, "kind": "spec"},
        {"id": "R2", "text": "WHEN the name is invalid THEN WidgetError is raised",
         "status": status2, "spec_ref": "must raise WidgetError on an invalid name",
         "expected": "WidgetError raised", "probe": PROBE2, "kind": "error"},
        {"id": "R3", "text": "WHEN the fix lands THEN existing tests still pass",
         "status": status3, "spec_ref": "the probe must pass",
         "expected": "test-green marker found", "probe": PROBE3, "kind": "regression"}
    ]})
}

fn todo(
    status1: &str,
    status2: &str,
    status3: &str,
) -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tc(&[("todo_write", rows(status1, status2, status3))])
}

fn run_cmd(command: &str) -> (&'static str, Value) {
    ("run_command", json!({"command": command, "shell": "cmd"}))
}

fn write(path: &str, content: &str) -> (&'static str, Value) {
    ("write_file", json!({"path": path, "content": content}))
}

fn states_red() -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tc(&[
        write(".windagent/state1.txt", "red\n"),
        write(".windagent/state2.txt", "red\n"),
        write(".windagent/state3.txt", "red\n"),
    ])
}

fn states_green() -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tc(&[
        write(".windagent/state1.txt", "green\n"),
        write(".windagent/state2.txt", "WidgetError\n"),
        write(".windagent/state3.txt", "test-green\n"),
    ])
}

fn probes() -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tc(&[run_cmd(PROBE1), run_cmd(PROBE2), run_cmd(PROBE3)])
}

fn edit_src(
    content: &str,
) -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tc(&[write("src/a.rs", content)])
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

fn tool_results(session: &windagent_agent::session::Session, tool: &str) -> Vec<(String, bool)> {
    session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult {
                tool: name,
                text,
                is_error,
                ..
            } if name == tool => Some((text, is_error)),
            _ => None,
        })
        .collect()
}

/// Fake reviewer child: trả lần lượt các skeleton đã soạn sẵn.
pub struct QueueService {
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
            .unwrap_or_else(|| "## Findings\nnone\nVERDICT: ready\n".to_string());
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

pub const READY_REPLY: &str = "## Findings\nnone\nVERDICT: ready\n";
pub const FIX_FIRST_REPLY: &str = "## Findings\n\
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
async fn edit_is_blocked_before_matrix() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tc(&[write("src/a.rs", "pub fn n() {}\n")]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(text_reply("done third"));
    gateway.push(text_reply("done fourth"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        !fixture.workspace.root().join("src/a.rs").exists(),
        "production edit before a matrix must not write the file"
    );
    let results = tool_results(&session, "write_file");
    assert_eq!(results.len(), 1);
    assert!(results[0].1, "blocked edit is an error tool result");
    assert!(results[0].0.contains("no spec yet"), "{}", results[0].0);
    assert!(results[0].0.contains("todo_write"), "{}", results[0].0);
}

#[tokio::test]
async fn scratch_and_write_plan_stay_writable() {
    // write_plan không nằm trong Autonomous profile (catalogue MASTER) nên
    // gate không bao giờ chặn nó theo tên — khẳng định ở tầng phân loại:
    assert!(!windagent_agent_context::workflow::is_production_edit(
        "write_plan",
        &json!({"body": "plan"})
    ));
    assert!(!windagent_agent_context::workflow::is_production_edit(
        "write_file",
        &json!({"path": "/tmp/probe.py"})
    ));

    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tc(&[write(".windagent/probe.txt", "scratch\n")]));
    for _ in 0..6 {
        gateway.push(text_reply("done"));
    }

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        fixture
            .workspace
            .root()
            .join(".windagent/probe.txt")
            .exists(),
        "scratch under .windagent stays writable before a matrix"
    );
    let results = tool_results(&session, "write_file");
    assert_eq!(results.len(), 1);
    assert!(
        !results[0].1,
        "scratch write must succeed: {}",
        results[0].0
    );
}

#[tokio::test]
async fn finish_bounces_on_open_row_then_completes_after_green() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(states_green());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let requests = gateway.requests();
    assert!(
        requests
            .iter()
            .any(|req| request_text(req).contains("Open spec rows: R1 (in_progress)")),
        "open-row bounce must reach the model"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.root().join("src/a.rs")).expect("src"),
        "pub fn fixed() {}\n"
    );
}

#[tokio::test]
async fn completed_row_without_green_bounces() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(states_green());
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        gateway
            .requests()
            .iter()
            .any(|req| request_text(req).contains("no green probe after the last edit")),
        "uncovered bounce must name the missing green run"
    );
}

#[tokio::test]
async fn never_red_row_bounces() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_green());
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(probes());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(text_reply("done third"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("never seen to fail")),
        "soft never-red bounce must fire once: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn duplicate_probes_bounce() {
    // Probe trùng chứa "test" để hàng regression không thành invalid-soft.
    const DUP_PROBE: &str = "findstr /c:\"green\" .windagent\\teststate.txt";
    let dup_rows = |statuses: [&str; 3]| {
        json!({"items": [
            {"id": "R1", "text": "WHEN state is green THEN the probe passes",
             "status": statuses[0], "spec_ref": "when state is green the probe must pass",
             "expected": "probe exits 0", "probe": DUP_PROBE, "kind": "spec"},
            {"id": "R2", "text": "WHEN the name is invalid THEN WidgetError is raised",
             "status": statuses[1], "spec_ref": "must raise WidgetError on an invalid name",
             "expected": "WidgetError raised", "probe": DUP_PROBE, "kind": "error"},
            {"id": "R3", "text": "WHEN the fix lands THEN existing tests still pass",
             "status": statuses[2], "spec_ref": "the probe must pass",
             "expected": "probe exits 0", "probe": DUP_PROBE, "kind": "regression"}
        ]})
    };
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tc(&[(
        "todo_write",
        dup_rows(["in_progress", "pending", "pending"]),
    )]));
    gateway.push(tc(&[write(".windagent/teststate.txt", "red\n")]));
    gateway.push(tc(&[run_cmd(DUP_PROBE)]));
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(tc(&[write(".windagent/teststate.txt", "green\n")]));
    gateway.push(tc(&[(
        "todo_write",
        dup_rows(["completed", "completed", "completed"]),
    )]));
    gateway.push(tc(&[run_cmd(DUP_PROBE)]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(text_reply("done third"));
    gateway.push(text_reply("done fourth"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let bounces = note_texts(&session)
        .iter()
        .filter(|note| note.contains("Duplicate probes"))
        .count();
    assert_eq!(
        bounces, 2,
        "duplicate hard block bounces exactly to its cap"
    );
}

#[tokio::test]
async fn masked_probe_does_not_cover() {
    let masked = |probe: &str| run_cmd(&format!("{probe} | more"));
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(states_green());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(tc(&[masked(PROBE1), masked(PROBE2), masked(PROBE3)]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        gateway
            .requests()
            .iter()
            .any(|req| request_text(req).contains("no green probe after the last edit")),
        "masked runs must not cover rows"
    );
}

#[tokio::test]
async fn new_failing_test_blocks() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(tc(&[
        write(".windagent/state1.txt", "red\n"),
        write(".windagent/state2.txt", "red\n"),
        write(".windagent/state3.txt", "red\n"),
        write(".windagent/fail.txt", "all passing\n"),
    ]));
    gateway.push(tc(&[
        run_cmd(PROBE1),
        run_cmd(PROBE2),
        run_cmd(PROBE3),
        run_cmd(FAIL_PROBE),
    ]));
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(states_green());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(probes());
    gateway.push(tc(&[write(
        ".windagent/fail.txt",
        "FAILED tests/test_x.py::test_widget_new - AssertionError\n",
    )]));
    gateway.push(tc(&[run_cmd(FAIL_PROBE)]));
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(tc(&[write(".windagent/fail.txt", "all passing\n")]));
    gateway.push(tc(&[run_cmd(FAIL_PROBE)]));
    gateway.push(probes());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done final"));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("tests/test_x.py::test_widget_new")),
        "new failing test must bounce by name: {:?}",
        note_texts(&session)
    );
}

#[tokio::test]
async fn hard_block_bounces_are_capped() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    for _ in 0..5 {
        gateway.push(text_reply("done"));
    }

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let workflow_notes = note_texts(&session)
        .iter()
        .filter(|note| note.starts_with("Workflow gate (autonomous): phase"))
        .count();
    assert_eq!(workflow_notes, 2, "hard cap is two bounces per exact key");
    assert_eq!(gateway.call_count(), 6);
}

#[tokio::test]
async fn workflow_block_is_ephemeral_and_not_persisted() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(tc(&[("read_file", json!({"path": "README.md"}))]));
    for _ in 0..5 {
        gateway.push(text_reply("done"));
    }

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let requests = gateway.requests();
    assert!(requests.len() >= 2);
    for request in &requests[1..] {
        assert!(
            request_text(request).contains("<workflow phase="),
            "every later autonomous request carries the workflow block"
        );
    }
    for (_, item) in session.items().expect("items") {
        assert!(
            !format!("{item:?}").contains("<workflow"),
            "workflow block must never be persisted: {item:?}"
        );
    }
}

#[tokio::test]
async fn normal_mode_keeps_legacy_gate() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    let gateway = ScriptedGateway::new();
    gateway.push(tc(&[write("src/new.rs", "pub fn n() {}\n")]));
    gateway.push(text_reply("done"));
    gateway.push(tc(&[run_cmd("echo ok")]));
    gateway.push(text_reply("done again"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert!(
        fixture.workspace.root().join("src/new.rs").exists(),
        "Normal mode has no pre-edit matrix gate"
    );
    for request in gateway.requests() {
        let text = request_text(&request);
        assert!(
            !text.contains("<workflow"),
            "no workflow block outside autonomous"
        );
        assert!(
            !text.contains("Workflow gate (autonomous)"),
            "legacy gate text only outside autonomous"
        );
    }
    assert!(
        gateway
            .requests()
            .iter()
            .any(|req| request_text(req).contains("Verification gate:")),
        "legacy stale gate still fires in Normal mode"
    );
}

#[tokio::test]
async fn submit_and_bare_text_share_the_gate() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[READY_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    let submit_open = json!({
        "summary": "Attempted finish with open rows.",
        "checklist": [
            {"row": "R1", "status": "verified"},
            {"row": "R2", "status": "unverified"},
            {"row": "R3", "status": "unverified"}
        ],
        "known_failures": [], "diff_reviewed": false
    });
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn fixed() {}\n"));
    gateway.push(tc(&[("submit", submit_open)]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(states_green());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(probes());
    gateway.push(tc(&[run_cmd("git diff --stat")]));
    gateway.push(tc(&[("request_review", json!({}))]));
    gateway.push(tc(&[(
        "submit",
        json!({
            "summary": "Fixed the widget so green state passes its probes.",
            "checklist": [
                {"row": "R1", "status": "verified"},
                {"row": "R2", "status": "verified"},
                {"row": "R3", "status": "verified"}
            ],
            "known_failures": ["git diff --stat"], "diff_reviewed": true
        }),
    )]));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let submits = tool_results(&session, "submit");
    assert_eq!(submits.len(), 2);
    assert!(submits[0].1, "first submit rejected as tool result");
    assert!(
        submits[0].0.contains("Open spec rows: R1 (in_progress)"),
        "submit rejection uses the shared gate: {}",
        submits[0].0
    );
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("Open spec rows: R1 (in_progress)")),
        "bare text bounces with the same bullet"
    );
    assert!(!submits[1].1, "valid submit accepted: {}", submits[1].0);
}

/// Lần submit bị pipeline từ chối tính vào cùng trần bounce theo khóa với
/// bare text: submit lặp lại với cùng blocker hard chỉ bị pipeline chặn
/// hai lần, sau đó tới validation riêng của tool và lượt vẫn kết thúc.
#[tokio::test]
async fn repeated_submit_rejections_share_the_bounce_cap() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo("in_progress", "pending", "pending"));
    for attempt in 0..3 {
        gateway.push(tc(&[(
            "submit",
            json!({
                "summary": format!("Attempt {attempt}: finishing with open rows."),
                "checklist": [
                    {"row": "R1", "status": "unverified"},
                    {"row": "R2", "status": "unverified"},
                    {"row": "R3", "status": "unverified"}
                ],
                "known_failures": [], "diff_reviewed": false
            }),
        )]));
    }
    for _ in 0..4 {
        gateway.push(text_reply("done"));
    }

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    let submits = tool_results(&session, "submit");
    assert_eq!(submits.len(), 3, "{submits:?}");
    let workflow_rejections = submits
        .iter()
        .filter(|(text, _)| text.contains("Open spec rows: R1 (in_progress)"))
        .count();
    assert_eq!(
        workflow_rejections, 2,
        "the hard cap (2 per key) also bounds submit: {submits:?}"
    );
    // Hết trần khóa workflow thì pipeline đi tiếp tới review gate.
    assert!(submits[2].0.contains("Review gate"), "{submits:?}");
    let workflow_notes = note_texts(&session)
        .iter()
        .filter(|note| note.starts_with("Workflow gate (autonomous): phase"))
        .count();
    assert_eq!(
        workflow_notes, 0,
        "bare text after two submit rejections no longer bounces on the same key"
    );
}

/// End-to-end theo MASTER §4: repo_map → edit bị chặn trước matrix →
/// todo_write → probe đỏ → edit → probe xanh → request_review fix-first
/// (fake child) → sửa + xanh lại → re-review ready → submit → Completed.
#[tokio::test]
async fn end_to_end_scripted_autonomous_session() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(QueueService::new(&[FIX_FIRST_REPLY, READY_REPLY]))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    gateway.push(tc(&[("repo_map", json!({"query": "widget"}))]));
    gateway.push(tc(&[write("src/a.rs", "pub fn v0() {}\n")]));
    gateway.push(todo("in_progress", "pending", "pending"));
    gateway.push(states_red());
    gateway.push(probes());
    gateway.push(edit_src("pub fn v1() {}\n"));
    gateway.push(states_green());
    gateway.push(todo("completed", "completed", "completed"));
    gateway.push(probes());
    gateway.push(tc(&[("request_review", json!({}))]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));
    gateway.push(edit_src("pub fn v2() {}\n"));
    gateway.push(probes());
    gateway.push(tc(&[("request_review", json!({}))]));
    gateway.push(tc(&[run_cmd("git diff --stat")]));
    gateway.push(tc(&[(
        "submit",
        json!({
            "summary": format!("Fixed the widget.\nREVIEW RULING F1: fixed-by `{PROBE1}`"),
            "checklist": [
                {"row": "R1", "status": "verified"},
                {"row": "R2", "status": "verified"},
                {"row": "R3", "status": "verified"}
            ],
            "known_failures": ["git diff --stat"], "diff_reviewed": true
        }),
    )]));

    let state = run(&session, gateway.clone()).await;
    assert_eq!(state, TurnState::Completed);
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.root().join("src/a.rs")).expect("src"),
        "pub fn v2() {}\n"
    );
    let writes = tool_results(&session, "write_file");
    assert!(
        writes
            .iter()
            .any(|(text, err)| *err && text.contains("no spec yet")),
        "pre-edit block happened before the matrix"
    );
    assert!(
        note_texts(&session)
            .iter()
            .any(|note| note.contains("F1 [Critical]")),
        "fix-first finding bounced the finish"
    );
    let submits = tool_results(&session, "submit");
    assert_eq!(submits.len(), 1);
    assert!(!submits[0].1, "final submit accepted: {}", submits[0].0);
}
