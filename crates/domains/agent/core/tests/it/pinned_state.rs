//! Brief K: pinned state across compaction/continuation.

use windagent_agent_testkit as common;

use common::*;
use serde_json::json;
use windagent_agent_api::item::Item;
use windagent_agent_api::item::PersistedToolCall;
use windagent_agent_context::window as context;
use windagent_agent_context::window::CompactionRecord;
use windagent_gateway::{Part, Role};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::{CallId, ItemId, ToolCallId, TurnId};

fn turn(id: &str) -> TurnId {
    TurnId::new(id.to_string())
}

fn user_item(seq: u64, turn_id: &str, text: &str, system: bool) -> (u64, Item) {
    (
        seq,
        Item::UserMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: turn(turn_id),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            system,
        },
    )
}

fn call_item(seq: u64, turn_id: &str, id: &str, tool: &str, arguments: String) -> (u64, Item) {
    (
        seq,
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: turn(turn_id),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from(id),
                tool: tool.to_string(),
                arguments,
            }],
        },
    )
}

fn result_item(
    seq: u64,
    turn_id: &str,
    id: &str,
    tool: &str,
    text: &str,
    is_error: bool,
) -> (u64, Item) {
    (
        seq,
        Item::ToolResult {
            item_id: ItemId::new(format!("result-{seq}")),
            turn_id: turn(turn_id),
            tool_call_id: ToolCallId::from(id),
            tool: tool.to_string(),
            text: text.to_string(),
            is_error,
            content_ref: None,
            citations: None,
        },
    )
}

fn text_item(seq: u64, turn_id: &str, text: &str) -> (u64, Item) {
    (
        seq,
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: turn(turn_id),
            text: text.to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        },
    )
}

fn todo_call(seq: u64, turn_id: &str, id: &str, items: serde_json::Value) -> (u64, Item) {
    call_item(
        seq,
        turn_id,
        id,
        "todo_write",
        json!({"items": items}).to_string(),
    )
}

fn compaction(covers_until_seq: u64) -> CompactionRecord {
    CompactionRecord {
        summary: "SUMMARY-TEXT".to_string(),
        covers_until_seq,
        tokens_before: 100,
        tokens_after: 10,
    }
}

/// Local microbenchmarks. Keep timings out of CI assertions.
#[test]
#[ignore = "run explicitly with --ignored --nocapture"]
fn long_session_costs() {
    use std::time::Instant;
    use windagent_agent_context::plan::parse_tasks_md;
    use windagent_memory::render_memory_markdown;
    use windagent_memory_api::{MemoryEntry, MemoryScope, MemorySource};
    use windagent_types::SafeU64;

    fn measure(label: &str, mut run: impl FnMut()) {
        run();
        let mut samples = [0; 7];
        for sample in &mut samples {
            let start = Instant::now();
            run();
            *sample = start.elapsed().as_micros();
        }
        samples.sort_unstable();
        println!("{label}: median {} us, samples {samples:?}", samples[3]);
    }

    let entries: Vec<_> = (1..=3000)
        .map(|n| MemoryEntry {
            id: n.to_string(),
            scope: MemoryScope::Workspace,
            text: format!("Use convention {n} for the matching module in this workspace."),
            evidence: Some("user preference".repeat(20)),
            source: MemorySource::User,
            is_new: false,
            created_ms: SafeU64::saturating(n),
            updated_ms: SafeU64::saturating(n),
        })
        .collect();
    measure("memory 3000 entries", || {
        let md = render_memory_markdown(&entries);
        assert!(md.starts_with("- Use convention 3000 "));
        assert!(context::estimate_tokens(md.len() as u64) <= 2500);
    });

    let mut tasks = String::from("- [x] T1 Start\n");
    for n in 2..=1000 {
        tasks.push_str(&format!("- [x] T{n} Next (depends: T{})\n", n - 1));
    }
    measure("spec chain 1000 tasks", || {
        let parsed = parse_tasks_md(&tasks);
        assert_eq!(parsed.tasks.len(), 1000);
        assert!(parsed.blocked_ids.is_empty());
    });

    let mut history = Vec::new();
    for n in 0..500 {
        let id = format!("call-{n}");
        let seq = n * 2 + 1;
        let (tool, args) = if n % 10 == 0 {
            (
                "spec_write",
                json!({"rows":[{"id":format!("S{n}"),"expected":"success","probe":"cargo test case","kind":"spec"}]}),
            )
        } else {
            let rows: Vec<_> = (0..8).map(|i| json!({"id":format!("T{i}"),"text":format!("Step {i} of list {n}"),"status":"pending"})).collect();
            ("todo_write", json!({"items":rows}))
        };
        history.push(call_item(seq, "turn-1", &id, tool, args.to_string()));
        history.push(result_item(seq + 1, "turn-1", &id, tool, "ok", false));
    }
    measure("pinned state 500 calls", || {
        let pinned = context::pinned_state(&history);
        assert_eq!(pinned.spec.len(), 50);
        assert_eq!(pinned.checklist[0].text, "Step 0 of list 499");
    });
}

const TASK: &str = "Fix the parser bug: `parse(input)` returns None for trailing commas.";

#[test]
fn pinned_task_survives_a_simulated_compaction_cut() {
    let fixture = fixture(&[]);
    let items = vec![
        user_item(1, "turn-1", "IGNORED SYSTEM NOTE", true),
        user_item(2, "turn-1", TASK, false),
        call_item(
            3,
            "turn-1",
            "c1",
            "read_file",
            json!({"path": "note.txt"}).to_string(),
        ),
        result_item(4, "turn-1", "c1", "read_file", "hello", false),
        text_item(5, "turn-1", "working on it"),
    ];

    let pinned = context::pinned_state(&items);
    assert_eq!(pinned.task.as_deref(), Some(TASK));
    assert_eq!(pinned.task_seq, Some(2));
    assert!(pinned.render().contains(TASK), "{}", pinned.render());

    let messages = context::build_messages(&*fixture.workspace, &items, Some(&compaction(4)));
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[0].role, Role::User);
    assert!(
        messages[0]
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text(text) if text == TASK)),
        "first message must be the verbatim pinned task: {:?}",
        messages[0]
    );
}

#[test]
fn checklist_comes_from_the_latest_todo_write_only() {
    let items = vec![
        user_item(1, "turn-1", TASK, false),
        todo_call(
            2,
            "turn-1",
            "t1",
            json!([{"text": "first task", "status": "completed"}]),
        ),
        result_item(3, "turn-1", "t1", "todo_write", "ok", false),
        todo_call(
            4,
            "turn-1",
            "t2",
            json!([
                {"text": "second pending", "status": "pending"},
                {"text": "second done", "status": "completed"},
            ]),
        ),
        result_item(5, "turn-1", "t2", "todo_write", "ok", false),
    ];

    let pinned = context::pinned_state(&items);
    let texts: Vec<&str> = pinned
        .checklist
        .iter()
        .map(|item| item.text.as_str())
        .collect();
    assert_eq!(texts, vec!["second pending", "second done"]);
    assert!(!pinned.checklist[0].done);
    assert!(pinned.checklist[1].done);
    let rendered = pinned.render();
    assert!(rendered.contains("- [x] second done"), "{rendered}");
    assert!(!rendered.contains("first task"), "{rendered}");

    // Unparseable latest todo_write arguments: omit the section, never guess
    // by falling back to the older list.
    let broken = vec![
        user_item(1, "turn-1", TASK, false),
        todo_call(
            2,
            "turn-1",
            "t1",
            json!([{"text": "first task", "status": "pending"}]),
        ),
        call_item(3, "turn-1", "t2", "todo_write", "{broken json".to_string()),
    ];
    let pinned = context::pinned_state(&broken);
    assert!(pinned.checklist.is_empty());
    assert!(
        !pinned.render().contains("### Checklist"),
        "{}",
        pinned.render()
    );
}

#[test]
fn replay_keeps_only_successful_patches_and_separates_reused_call_ids_by_turn() {
    let items = vec![
        todo_call(
            1,
            "a",
            "list",
            json!([{"id":"T5","text":"read","status":"pending"}]),
        ),
        result_item(2, "a", "list", "todo_write", "ok", false),
        call_item(
            3,
            "a",
            "run",
            "run_command",
            json!({"command":"cargo test before"}).to_string(),
        ),
        result_item(4, "a", "run", "run_command", "exit code: 1", true),
        todo_call(5, "b", "list", json!([{"text":"bad replacement"}])),
        result_item(6, "b", "list", "todo_write", "error", true),
        call_item(
            7,
            "b",
            "run",
            "run_command",
            json!({"command":"cargo test after"}).to_string(),
        ),
        result_item(8, "b", "run", "run_command", "exit code: 0", false),
        call_item(
            9,
            "b",
            "patch",
            "todo_write",
            json!({"items":null,"update":[{"id":"T5","status":"in_progress"}]}).to_string(),
        ),
        result_item(10, "b", "patch", "todo_write", "ok", false),
        todo_call(11, "c", "list", json!([{"text":"still pending"}])),
    ];
    let pinned = context::pinned_state(&items);
    assert_eq!(pinned.checklist.len(), 1);
    assert_eq!(pinned.checklist[0].id, "T5");
    assert_eq!(pinned.checklist[0].status, "in_progress");
    assert_eq!(pinned.last_checks.len(), 2);
    assert_eq!(pinned.last_checks[0].exit_code, Some(1));
    assert_eq!(pinned.last_checks[1].exit_code, Some(0));
    for cap in [0, 1, 30, 80] {
        assert!(pinned.render_capped(cap).chars().count() <= cap);
    }
}

#[test]
fn oversized_task_and_probe_leave_room_for_current_step_and_blocker() {
    let task = format!("START{}END", "đ".repeat(9000));
    let probe = format!("cargo test {}", "x".repeat(930));
    let items = vec![
        user_item(1, "a", &task, false),
        call_item(
            2,
            "a",
            "spec",
            "spec_write",
            json!({"rows":[{"id":"S1","kind":"spec","expected":"export works","probe":probe}]})
                .to_string(),
        ),
        result_item(3, "a", "spec", "spec_write", "ok", false),
        todo_call(
            4,
            "a",
            "list",
            json!([
                {"id":"T1","text":"Later","status":"pending"},
                {"id":"T2","text":"Review","status":"blocked","reason":"thiếu tệp"},
                {"id":"T3","text":"Export","status":"in_progress","covers":["S1"]}
            ]),
        ),
        result_item(5, "a", "list", "todo_write", "ok", false),
    ];
    let pinned = context::pinned_state(&items);
    let text = pinned.render_capped(700);
    assert!(text.chars().count() <= 700);
    assert!(text.contains("START") && text.contains("END"));
    assert!(text.find("Export (T3) covers S1").unwrap() < text.find("Review (T2)").unwrap());
    assert!(text.contains("blocked: thiếu tệp"));
    assert!(text.contains("export works"));
    assert!(!text.contains("cargo test"), "partial probe: {text}");
    assert!(text.contains("full state in history"));
    assert_eq!(pinned.checklist[0].id, "T1");
    assert_eq!(pinned.spec[0].probe.as_deref(), Some(probe.as_str()));
}

#[test]
fn stale_is_edit_after_green_and_masked_check_does_not_clear_it() {
    let items = vec![
        user_item(1, "turn-1", TASK, false),
        call_item(
            2,
            "turn-1",
            "e1",
            "write_file",
            json!({"path": "src/b.rs", "content": "x"}).to_string(),
        ),
        result_item(3, "turn-1", "e1", "write_file", "ok", false),
        call_item(
            4,
            "turn-1",
            "e2",
            "edit",
            json!({"path": "src/a.rs"}).to_string(),
        ),
        result_item(5, "turn-1", "e2", "edit", "ok", false),
        call_item(
            6,
            "turn-1",
            "r1",
            "run_command",
            json!({"command": "cargo test"}).to_string(),
        ),
        result_item(
            7,
            "turn-1",
            "r1",
            "run_command",
            "exit code: 0; 1.0s; 1 byte\nok",
            false,
        ),
        call_item(
            8,
            "turn-1",
            "e3",
            "edit",
            json!({"path": "src/a.rs"}).to_string(),
        ),
        result_item(9, "turn-1", "e3", "edit", "ok", false),
        call_item(
            10,
            "turn-1",
            "r2",
            "run_command",
            json!({"command": "npm test | tail -5"}).to_string(),
        ),
        result_item(
            11,
            "turn-1",
            "r2",
            "run_command",
            "exit code: 0; 1.0s; 1 byte\n1 failed",
            false,
        ),
    ];

    let pinned = context::pinned_state(&items);
    // edit (b, a) -> green -> edit (a): only a is stale; the masked run
    // afterwards does not clear it.
    assert_eq!(pinned.stale, vec!["src/a.rs".to_string()]);
    assert_eq!(
        pinned.changed_files,
        vec!["src/b.rs".to_string(), "src/a.rs".to_string()]
    );
    let rendered = pinned.render();
    assert!(rendered.contains("PASS (exit 0): cargo test"), "{rendered}");
    assert!(
        rendered.contains("MASKED (exit 0): npm test | tail -5"),
        "{rendered}"
    );
    assert!(rendered.contains("### Stale"), "{rendered}");
    assert!(rendered.contains("- src/a.rs"), "{rendered}");
}

#[test]
fn build_system_is_deterministic_and_unchanged_without_compaction() {
    let fixture = fixture(&[]);
    let items = vec![
        user_item(1, "turn-1", TASK, false),
        todo_call(
            2,
            "turn-1",
            "t1",
            json!([{"text": "fix parser", "status": "in_progress"}]),
        ),
    ];
    let record = compaction(1);

    let first = context::build_system(&*fixture.workspace, &items, Some(&record), "");
    let second = context::build_system(&*fixture.workspace, &items, Some(&record), "");
    assert_eq!(first, second, "same items must render identical system");
    let summary_at = first.find("SUMMARY-TEXT").expect("summary");
    let pinned_at = first.find("## Pinned state").expect("pinned block");
    assert!(
        summary_at < pinned_at,
        "pinned block must follow the summary:\n{first}"
    );
    assert!(first.contains(TASK), "{first}");

    let without = context::build_system(&*fixture.workspace, &items, None, "");
    assert!(!without.contains("Pinned state"), "{without}");
    assert_eq!(
        without,
        context::build_system(&*fixture.workspace, &[], None, ""),
        "no compaction record: items must not change the prompt"
    );
}

#[test]
fn caps_task_checks_and_rendered_block() {
    let long_task = format!("HEAD{}TAIL", "x".repeat(9_000));
    let mut items = vec![user_item(1, "turn-1", &long_task, false)];
    let mut seq = 2u64;
    for index in 0..10 {
        let turn_id = if index % 2 == 0 { "turn-1" } else { "turn-2" };
        let command = if index == 9 {
            "y".repeat(300)
        } else {
            format!("cargo test-{index}")
        };
        let id = format!("r{index}");
        items.push(call_item(
            seq,
            turn_id,
            &id,
            "run_command",
            json!({"command": command}).to_string(),
        ));
        seq += 1;
        let exit = if index % 2 == 0 { 0 } else { 1 };
        items.push(result_item(
            seq,
            turn_id,
            &id,
            "run_command",
            &format!("exit code: {exit}; 1.0s; 1 byte\nout"),
            exit != 0,
        ));
        seq += 1;
    }

    let pinned = context::pinned_state(&items);
    let task = pinned.task.as_ref().expect("task");
    assert!(task.chars().count() <= 8_000, "{}", task.chars().count());
    assert!(task.starts_with("HEAD"), "head must survive the cap");
    assert!(task.ends_with("TAIL"), "tail must survive the cap");
    assert_eq!(pinned.last_checks.len(), 8, "last 8 checks across turns");
    assert_eq!(pinned.last_checks[0].command, "cargo test-2");
    // M4 P4.3/CT-4: storage giữ lệnh đầy đủ; trần 200 ký tự chỉ áp khi render.
    assert_eq!(pinned.last_checks[7].command.chars().count(), 300);
    assert_eq!(
        windagent_agent_context::verification::render_command(&pinned.last_checks[7].command)
            .chars()
            .count(),
        200
    );
    assert!(
        pinned.render().chars().count() <= 6_000,
        "rendered block must stay within the cap"
    );
}

#[test]
fn summary_prompt_has_the_structured_headings() {
    let items = vec![user_item(1, "turn-1", TASK, false)];
    let request = context::summary_request(
        CallId::new("call-1".to_string()),
        model_ref("mock-1"),
        None,
        &items,
        false,
    );
    for heading in [
        "## Objective",
        "## Spec checklist",
        "## Decisions and constraints",
        "## Changed files",
        "## Verification ledger",
        "## Blockers",
        "## Next steps",
    ] {
        assert!(
            request.system.contains(heading),
            "{heading}:\n{}",
            request.system
        );
    }
    assert!(request.system.contains("UNASSERTED"), "{}", request.system);
    assert!(request.system.contains("evidence:"), "{}", request.system);
    assert!(
        request.system.contains("never invent"),
        "{}",
        request.system
    );
    assert!(
        request.system.contains("do not continue the task"),
        "{}",
        request.system
    );
    assert!(
        request.system.contains("verbatim"),
        "objective quotes must be kept verbatim:\n{}",
        request.system
    );
}

#[test]
fn last_review_survives_compaction() {
    let fixture = fixture(&[]);
    let review_text = "REVIEW rev=3 verdict=fix-first findings=1 dropped=0 pre_existing=0 timeout=false raw=.windagent/review/rev-3.md\nF1 severity=Critical path=src/a.rs line=42 confidence=8 spec=\"must reject trailing commas\" claim=\"drops the empty input case silently\"";
    let items = vec![
        user_item(1, "turn-1", TASK, false),
        call_item(
            2,
            "turn-1",
            "rev1",
            "request_review",
            json!({"focus": "empty input"}).to_string(),
        ),
        result_item(3, "turn-1", "rev1", "request_review", review_text, false),
        text_item(4, "turn-1", "review recorded, fixing next"),
    ];

    let pinned = context::pinned_state(&items);
    let marker = pinned.last_review.as_ref().expect("last_review");
    assert_eq!(marker.rev, 3);
    assert_eq!(
        marker.verdict,
        windagent_agent_context::review_marker::ReviewVerdict::FixFirst
    );
    assert_eq!(marker.findings.len(), 1);
    assert_eq!(marker.findings[0].id, "F1");
    assert_eq!(marker.raw.as_deref(), Some(".windagent/review/rev-3.md"));
    let rendered = pinned.render();
    assert!(
        rendered.contains("rev=3 verdict=fix-first findings=1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("F1 [Critical] src/a.rs:42 (8%): drops the empty input case silently"),
        "{rendered}"
    );

    // Compaction phủ đúng seq của review result: dòng review vẫn hiện trong
    // pinned block của system prompt.
    let record = compaction(3);
    let system = context::build_system(&*fixture.workspace, &items, Some(&record), "");
    assert!(
        system.contains("### Review findings"),
        "review section phai song sot sau compaction:\n{system}"
    );
    assert!(system.contains("rev=3 verdict=fix-first"), "{system}");
    assert!(
        system.contains("- raw: .windagent/review/rev-3.md"),
        "{system}"
    );
}

fn prompt_blocks(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
    }]
}

#[tokio::test]
async fn resume_from_note_carries_the_pinned_block() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let turn = session
        .prompt(prompt_blocks(TASK), None)
        .await
        .expect("prompt");
    session
        .finish_turn(&turn, TurnState::Interrupted, "interrupted", None)
        .await
        .expect("finish");

    let _resumed = session.resume_from(turn).await.expect("resume_from");
    let items = session.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(
            item,
            Item::Note { text, .. }
                if text.contains("[continuation] Previous turn ended: interrupted. Do not restart exploration.")
                    && text.contains(TASK)
                    && text.contains("## Pinned state")
                    && text.contains("First action: if STALE is non-empty, re-run those checks; otherwise continue the first unfinished checklist item.")
        )),
        "resume note must frame the pinned block: {items:?}"
    );
}

#[tokio::test]
async fn resume_from_with_empty_items_keeps_the_legacy_note() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let _resumed = session
        .resume_from(turn("no-such-turn"))
        .await
        .expect("resume_from empty");
    let items = session.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(
            item,
            Item::Note { text, .. } if text == windagent_agent::session::RESUME_NOTE
        )),
        "empty item list keeps legacy behaviour: {items:?}"
    );
}
