//! FW2/FW3: `solution_check` và `text_check` qua registry thật và shell thật.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::tools::solution_check::SolutionCheck;
use windagent_agent::tools::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use windagent_agent::{Item, Session};
use windagent_policy::Action;
use windagent_protocol::v3::{ContentBlock, ToolCallId, TurnId};

const GOOD: &str = "read a b\necho $((a+b))\n";
const BAD: &str = "read a b\nif [ $a -gt 5 ]; then echo 0; else echo $((a+b)); fi\n";
const GEN: &str = "read s\necho \"$((s % 9 + 1)) $s\"\n";

fn context(session: &Arc<Session>) -> ToolContext {
    ToolContext {
        session: Arc::clone(session),
        workspace: Arc::clone(session.workspace()),
        turn_id: TurnId::from("turn-1"),
        tool_call_id: ToolCallId::from("call-1"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: true,
        vm: None,
    }
}

async fn solve(files: &[(&str, &str)], args: Value) -> ToolOutcome {
    let fixture = fixture(files);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let outcome = SolutionCheck.execute(&context(&session), args).await;
    let leftovers = std::fs::read_dir(fixture.workspace.display_root())
        .expect("root")
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".windagent")
        });
    assert!(!leftovers, "thư mục tạm chưa xoá");
    outcome
}

#[tokio::test]
async fn planted_bug_is_found_with_the_smallest_input() {
    let outcome = solve(
        &[("good.sh", GOOD), ("bad.sh", BAD), ("gen.sh", GEN)],
        json!({
            "candidates": ["bad.sh"], "run": "bash {file}", "brute": "good.sh",
            "generator": "gen.sh", "seeds": 12,
            "examples": [{"input": "1 2\n", "expected": "3\n"}]
        }),
    )
    .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("[check 1/4]"), "{}", outcome.text);
    assert!(
        outcome.text.contains("Smallest failing input:\n6 5"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("--- expected ---\n11"),
        "{}",
        outcome.text
    );
}

#[tokio::test]
async fn agreement_without_reference_is_not_called_correct() {
    let outcome = solve(
        &[("a.sh", GOOD), ("b.sh", GOOD), ("gen.sh", GEN)],
        json!({"candidates": ["a.sh", "b.sh"], "run": "bash {file}", "generator": "gen.sh", "seeds": 3}),
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("does not prove"), "{}", outcome.text);
}

#[tokio::test]
async fn hang_stops_before_random_inputs_and_huge_output_is_cut() {
    let outcome = solve(
        &[("loop.sh", "while :; do :; done\n"), ("gen.sh", GEN)],
        json!({
            "candidates": ["loop.sh"], "run": "bash {file}", "generator": "gen.sh",
            "examples": [{"input": "1 2\n", "expected": "3"}], "time_limit_s": 1
        }),
    )
    .await;
    assert!(outcome.is_error);
    assert!(
        outcome.text.contains("time limit of 1 s"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("no random inputs were run"),
        "{}",
        outcome.text
    );

    let outcome = solve(
        &[("yes.sh", "yes 123456789\n")],
        json!({"candidates": ["yes.sh"], "run": "bash {file}",
               "examples": [{"input": "", "expected": "x"}], "time_limit_s": 10}),
    )
    .await;
    assert!(
        outcome.text.contains("larger than 1 MB"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.len() < 6_000);
}

#[tokio::test]
async fn helper_failures_and_whitespace_only_mismatches_are_named() {
    for (role, args) in [
        (
            "generator",
            json!({"candidates": ["good.sh"], "run": "bash {file}", "generator": "broken.sh"}),
        ),
        (
            "brute",
            json!({"candidates": ["good.sh"], "run": "bash {file}", "brute": "broken.sh",
                          "examples": [{"input": "1 2\n"}]}),
        ),
    ] {
        let outcome = solve(&[("good.sh", GOOD), ("broken.sh", "exit 3\n")], args).await;
        assert!(
            outcome
                .text
                .contains(&format!("The {role} broken.sh failed, not the candidates")),
            "{}",
            outcome.text
        );
    }
    let outcome = solve(
        &[("spaces.sh", "echo '1  2'\n")],
        json!({"candidates": ["spaces.sh"], "run": "bash {file}",
               "examples": [{"input": "", "expected": "1 2"}]}),
    )
    .await;
    assert!(
        outcome.text.contains("Every mismatch is whitespace only"),
        "{}",
        outcome.text
    );
}

#[tokio::test]
async fn every_command_is_declared_to_the_policy() {
    let fixture = fixture(&[("good.sh", GOOD), ("gen.sh", GEN)]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let actions = SolutionCheck
        .actions(
            &json!({"candidates": ["good.sh"], "run": "bash {file}", "generator": "gen.sh",
                    "brute": "good.sh"}),
            &context(&session),
        )
        .expect("actions");
    let commands: Vec<&str> = actions
        .iter()
        .map(|action| match action {
            Action::RunCommand { command_line, .. } => command_line.as_str(),
            other => panic!("unexpected action {other:?}"),
        })
        .collect();
    assert_eq!(commands.len(), 3);
    assert!(
        commands
            .iter()
            .all(|command| command.starts_with("bash \"")),
        "{commands:?}"
    );
    let escape = SolutionCheck.actions(
        &json!({"candidates": ["../x.sh"], "run": "bash {file}", "generator": "gen.sh"}),
        &context(&session),
    );
    assert!(escape.is_err());
}

#[tokio::test]
async fn text_check_stops_after_three_calls_in_a_turn() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    registry.register_text_check();
    session.set_tools(registry).expect("tools");
    let gateway = ScriptedGateway::new();
    let call =
        json!({"text": "một hai", "constraints": [{"type": "count", "unit": "words", "exact": 3}]});
    for _ in 0..4 {
        gateway.push(tool_calls(&[("text_check", call.clone())]));
    }
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "viết 3 từ".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let results: Vec<String> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult { tool, text, .. } if tool == "text_check" => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 4);
    assert!(results[0].contains("[check 1/3]"), "{}", results[0]);
    assert!(
        results[2].contains("That was the last check"),
        "{}",
        results[2]
    );
    assert!(results[3].contains("No checks left"), "{}", results[3]);

    // Trần vẫn còn sau khi nén ngữ cảnh: đếm từ lịch sử item, không từ prompt.
    gateway.push(text_reply("tóm tắt: đã kiểm bản nháp"));
    let record = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact");
    assert!(record.is_some(), "cần một lần nén thật");
    let mut ctx = context(&session);
    ctx.turn_id = turn.clone();
    let after = windagent_agent::tools::text_check::TextCheck
        .execute(&ctx, call.clone())
        .await;
    assert!(after.text.contains("No checks left"), "{}", after.text);
}

#[tokio::test]
async fn skills_appear_only_with_their_tool() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let has = |name: &str| {
        session
            .skills()
            .expect("skills")
            .find_enabled(name)
            .is_some()
    };
    assert!(!has("solution-checking") && !has("constraint-checking"));
    assert!(has("time-and-budget"));
    let mut registry = ToolRegistry::m1();
    registry.register_solution_check();
    session.set_tools(registry).expect("tools");
    assert!(has("solution-checking"));
    assert!(!has("constraint-checking"));
}

#[test]
fn schemas_stay_small_and_are_not_in_the_default_registry() {
    let base = ToolRegistry::m1();
    assert!(base.get("solution_check").is_none() && base.get("text_check").is_none());
    let mut registry = ToolRegistry::m1();
    registry.register_solution_check();
    registry.register_text_check();
    for name in ["solution_check", "text_check"] {
        let tool = registry.get(name).expect("tool");
        let manifest = tool.manifest();
        let bytes = manifest.name.len()
            + manifest.description.len()
            + manifest.parameters.to_string().len();
        let tokens = bytes * 100 / 289;
        eprintln!("{name}: {bytes} byte, ~{tokens} token");
        assert!(tokens <= 900, "{name}: {tokens}");
    }
}

#[tokio::test]
async fn denied_command_prefix_blocks_solution_check() {
    let fixture = fixture(&[("good.sh", GOOD)]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    registry.register_solution_check();
    session.set_tools(registry).expect("tools");
    let mut rules = session.rules().expect("rules");
    rules.deny_command_prefixes = vec!["bash".to_string()];
    session.set_rules(rules).expect("rules");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "solution_check",
        json!({"candidates": ["good.sh"], "run": "bash {file}",
               "examples": [{"input": "1 2\n", "expected": "3"}]}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "kiểm".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let result = session
        .items()
        .expect("items")
        .into_iter()
        .find_map(|(_, item)| match item {
            Item::ToolResult { text, is_error, .. } => Some((text, is_error)),
            _ => None,
        })
        .expect("result");
    assert!(result.1 && !result.0.contains("[check "), "{}", result.0);
}

/// `solution_check` chạy bằng Git Bash (job_only) nên `tempfile` của Python
/// không vướng ACL của sandbox restricted. Bỏ qua khi máy không có Python.
#[tokio::test]
async fn python_candidate_can_use_tempfile() {
    if std::process::Command::new("python")
        .arg("-V")
        .output()
        .is_err()
    {
        return;
    }
    let outcome = solve(
        &[(
            "t.py",
            "import tempfile, os\nwith tempfile.TemporaryDirectory() as d:\n    p = os.path.join(d, 'x')\n    open(p, 'w').write(input())\n    print(open(p).read())\n",
        )],
        json!({"candidates": ["t.py"], "run": "python {file}",
               "examples": [{"input": "ok\n", "expected": "ok"}], "time_limit_s": 30}),
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
}

fn has_python() -> bool {
    std::process::Command::new("python")
        .arg("-V")
        .output()
        .is_ok()
}

#[tokio::test]
async fn random_inputs_without_a_reference_are_reported_as_unverified() {
    for (candidates, label) in [
        (json!(["a.sh"]), "3 ran but NOT checked"),
        (
            json!(["a.sh", "b.sh"]),
            "3 only agree with other candidates",
        ),
    ] {
        let outcome = solve(
            &[("a.sh", GOOD), ("b.sh", GOOD), ("gen.sh", GEN)],
            json!({"candidates": candidates, "run": "bash {file}", "generator": "gen.sh",
                   "seeds": 3, "examples": [{"input": "1 2\n", "expected": "3"}]}),
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        assert!(outcome.text.contains("a.sh: 1 correct"), "{}", outcome.text);
        assert!(outcome.text.contains(label), "{}", outcome.text);
        assert!(outcome.text.contains("WARNING"), "{}", outcome.text);
    }
}

#[tokio::test]
async fn memory_is_capped_at_one_gibibyte() {
    if !has_python() {
        return;
    }
    let outcome = solve(
        &[("m.py", "x = bytearray(2 * 1024 ** 3)\nprint(len(x))\n")],
        json!({"candidates": ["m.py"], "run": "python {file}",
               "examples": [{"input": ""}], "time_limit_s": 30}),
    )
    .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("likely the 1 GiB memory limit"),
        "{}",
        outcome.text
    );
}

#[tokio::test]
async fn worker_session_counts_checks_across_turns() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    registry.register_text_check();
    session.set_tools(registry).expect("tools");
    let gateway = ScriptedGateway::new();
    let call =
        json!({"text": "một", "constraints": [{"type": "count", "unit": "words", "exact": 1}]});
    for calls in [2, 1] {
        for _ in 0..calls {
            gateway.push(tool_calls(&[("text_check", call.clone())]));
        }
        gateway.push(text_reply("xong"));
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "viết".to_string(),
                }],
                None,
            )
            .await
            .expect("prompt");
        session
            .run_turn(&turn, Arc::new(gateway.clone()))
            .await
            .expect("run");
    }
    // Lượt mới: phiên thường được đếm lại, phiên worker thì không.
    let mut ctx = context(&session);
    ctx.turn_id = TurnId::from("turn-next");
    let tool = windagent_agent::tools::text_check::TextCheck;
    let normal = tool.execute(&ctx, call.clone()).await;
    assert!(normal.text.contains("[check 1/3]"), "{}", normal.text);
    session
        .set_worker_context(windagent_agent::orchestration::OrchestrationWorkerContext {
            run_id: "run_1".into(),
            task_id: "task_1".into(),
            dispatch_id: "dispatch_1".into(),
            parent_dispatch_id: None,
            depth: 1,
            max_depth: 1,
            agent: "docs".to_string(),
        })
        .expect("worker");
    let worker = tool.execute(&ctx, call).await;
    assert!(worker.text.contains("No checks left"), "{}", worker.text);
}

#[tokio::test]
async fn scratch_files_cause_no_file_change_events() {
    let fixture = fixture(&[("noop.sh", "cat\n"), ("noop.py", "print(input())\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    fixture.workspace.start_watcher().expect("watcher");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut events = fixture.workspace.subscribe();
    let mut runs = vec![("noop.sh", "bash {file}")];
    if has_python() {
        runs.push(("noop.py", "python {file}"));
    }
    for (file, run) in runs {
        let outcome = SolutionCheck
            .execute(
                &context(&session),
                json!({"candidates": [file], "run": run,
                       "examples": [{"input": "1\n", "expected": "1"}]}),
            )
            .await;
        eprintln!("empty run {file}: {}", outcome.text);
        assert!(!outcome.is_error, "{}", outcome.text);
    }
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    let seen = events.try_recv();
    assert!(seen.is_err(), "{seen:?}");
    assert!(!fixture.workspace.display_root().join(".windagent").exists());
    // Đối chứng: watcher vẫn đang chạy.
    std::fs::write(fixture.workspace.display_root().join("seen.txt"), "x").expect("write");
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    assert!(events.try_recv().is_ok());
}

/// Nháp của worker nằm ở `.windagent/tmp/`: ghi được không cần duyệt và không
/// vào phần thay đổi được gộp về (cùng snapshot/diff mà host dùng khi gộp).
#[tokio::test]
async fn scratch_under_windagent_is_writable_and_never_merged() {
    let fixture = fixture(&[("main.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let before = windagent_workspace::snapshot::snapshot(&fixture.workspace).expect("before");
    let gateway = ScriptedGateway::new();
    for path in [".windagent/tmp/draft.py", "kept.py"] {
        gateway.push(tool_calls(&[(
            "write_file",
            json!({"path": path, "content": "x = 1\n"}),
        )]));
    }
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "viết".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert!(
        fixture
            .workspace
            .display_root()
            .join(".windagent/tmp/draft.py")
            .is_file()
    );
    let after = windagent_workspace::snapshot::snapshot(&fixture.workspace).expect("after");
    let changed: Vec<String> = windagent_workspace::snapshot::diff(&before, &after)
        .into_iter()
        .map(|change| change.path)
        .collect();
    assert_eq!(changed, ["kept.py"]);
}
