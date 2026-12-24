//! FW2/FW3: `solution_check` và `text_check` qua registry thật và shell thật.

use windagent_agent_testkit as common;

use std::sync::Arc;
use windagent_toolset::BuiltinTools as _;

use common::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent_api::item::Item;
use windagent_agent_api::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use windagent_policy::Action;
use windagent_policy_api::PermissionDecision;
use windagent_session_api::ContentBlock;
use windagent_tools_verify::solution_check::RunCommandWithCheck;
use windagent_types::{RequestId, ToolCallId, TurnId};

const GOOD: &str = "read a b\necho $((a+b))\n";
const BAD: &str = "read a b\nif [ $a -gt 5 ]; then echo 0; else echo $((a+b)); fi\n";
const GEN: &str = "read s\necho \"$((s % 9 + 1)) $s\"\n";

fn context(session: &Arc<Session>) -> ToolContext {
    ToolContext {
        session: session.clone(),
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

/// Lời gọi `run_command` tương ứng; ví dụ được ghi thành `ex.json`.
fn call(root: &std::path::Path, args: &Value) -> Value {
    let text = |value: &Value| value.as_str().expect("text").to_string();
    let mut command = format!("solution_check --run \"{}\"", text(&args["run"]));
    for (key, flag) in [
        ("brute", "--brute"),
        ("generator", "--gen"),
        ("checker", "--checker"),
    ] {
        if let Some(path) = args[key].as_str() {
            command.push_str(&format!(" {flag} {path}"));
        }
    }
    if let Some(seeds) = args["seeds"].as_u64() {
        command.push_str(&format!(" --seeds {seeds}"));
    }
    // A shell can take seconds to start on a busy machine; only the tests about
    // the limit itself set a short one.
    let limit = args["time_limit_s"].as_u64().unwrap_or(30);
    command.push_str(&format!(" --time-limit {limit}"));
    if args["examples"].is_array() {
        std::fs::write(root.join("ex.json"), args["examples"].to_string()).expect("examples");
        command.push_str(" --examples ex.json");
    }
    for candidate in args["candidates"].as_array().expect("candidates") {
        command.push_str(&format!(" {}", text(candidate)));
    }
    json!({ "command": command })
}

async fn solve(files: &[(&str, &str)], args: Value) -> ToolOutcome {
    let fixture = fixture(files);
    let args = call(fixture.workspace.display_root(), &args);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let outcome = RunCommandWithCheck.execute(&context(&session), args).await;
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
async fn a_brute_force_copied_from_the_solution_is_refused_and_not_counted() {
    let spaced = "read a b\n\n  echo $((a+b))  \n";
    let fixture = fixture(&[
        ("good.sh", GOOD),
        ("copy.sh", spaced),
        ("other.sh", "read a b\necho $((b+a))\n"),
        ("gen.sh", GEN),
    ]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let run = |candidates: Value| {
        let args = call(
            fixture.workspace.display_root(),
            &json!({"candidates": candidates, "run": "bash {file}", "brute": "good.sh",
                    "generator": "gen.sh", "seeds": 2}),
        );
        let ctx = context(&session);
        async move { RunCommandWithCheck.execute(&ctx, args).await }
    };

    let copied = run(json!(["copy.sh"])).await;
    assert!(copied.is_error, "{}", copied.text);
    assert!(copied.text.contains("proves nothing"), "{}", copied.text);
    assert!(!copied.text.contains("[check "), "{}", copied.text);

    let mixed = run(json!(["copy.sh", "other.sh"])).await;
    assert!(mixed.text.starts_with("[check 1/4]"), "{}", mixed.text);
    assert!(
        mixed.text.contains("copy.sh is the same code as --brute"),
        "{}",
        mixed.text
    );

    // Đáp án cho sẵn là chuẩn, bản vét cạn không được dùng.
    let examples = solve(
        &[("good.sh", GOOD), ("copy.sh", spaced)],
        json!({"candidates": ["copy.sh"], "run": "bash {file}", "brute": "good.sh",
               "examples": [{"input": "1 2\n", "expected": "3\n"}]}),
    )
    .await;
    assert!(!examples.is_error, "{}", examples.text);
    assert!(!examples.text.contains("WARNING"), "{}", examples.text);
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
    let root = fixture.workspace.display_root();
    let actions = RunCommandWithCheck
        .actions(
            &call(
                root,
                &json!({"candidates": ["good.sh"], "run": "bash {file}", "generator": "gen.sh",
                        "brute": "good.sh"}),
            ),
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
    let escape = RunCommandWithCheck.actions(
        &call(
            root,
            &json!({"candidates": ["../x.sh"], "run": "bash {file}", "generator": "gen.sh"}),
        ),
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
    let after = windagent_tools_verify::text_check::TextCheck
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
    let plain = base.get("run_command").expect("run_command");
    assert!(!plain.provides("solution_check") && base.get("text_check").is_none());
    let mut registry = ToolRegistry::m1();
    registry.register_solution_check();
    registry.register_text_check();
    assert!(registry.get("solution_check").is_none());
    for (name, part) in [
        ("run_command", Some(plain.manifest().description.len())),
        ("text_check", None),
    ] {
        let tool = registry.get(name).expect("tool");
        let manifest = tool.manifest();
        // Với run_command chỉ tính phần thêm cho worker viết mã.
        let bytes = match part {
            Some(base) => manifest.description.len() - base,
            None => {
                manifest.name.len()
                    + manifest.description.len()
                    + manifest.parameters.to_string().len()
            }
        };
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
    let check = call(
        fixture.workspace.display_root(),
        &json!({"candidates": ["good.sh"], "run": "bash {file}",
                "examples": [{"input": "1 2\n", "expected": "3"}]}),
    );
    gateway.push(tool_calls(&[("run_command", check)]));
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
    let tool = windagent_tools_verify::text_check::TextCheck;
    let normal = tool.execute(&ctx, call.clone()).await;
    assert!(normal.text.contains("[check 1/3]"), "{}", normal.text);
    session
        .set_worker_context(
            windagent_agent_api::orchestration::OrchestrationWorkerContext {
                run_id: "run_1".into(),
                task_id: "task_1".into(),
                task_title: "Task 1".to_string(),
                dispatch_id: "dispatch_1".into(),
                parent_dispatch_id: None,
                depth: 1,
                max_depth: 1,
                agent: "docs".to_string(),
            },
        )
        .expect("worker");
    let worker = tool.execute(&ctx, call).await;
    assert!(worker.text.contains("No checks left"), "{}", worker.text);
}

#[tokio::test]
async fn scratch_files_cause_no_file_change_events() {
    let fixture = fixture(&[("noop.sh", "cat\n"), ("noop.py", "print(input())\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    // Ghi `ex.json` trước khi theo dõi để test không tự sinh sự kiện.
    let checks: Vec<(&str, Value)> = [("noop.sh", "bash {file}"), ("noop.py", "python {file}")]
        .into_iter()
        .filter(|(file, _)| file.ends_with(".sh") || has_python())
        .map(|(file, run)| {
            let args = json!({"candidates": [file], "run": run,
                              "examples": [{"input": "1\n", "expected": "1"}]});
            (file, call(fixture.workspace.display_root(), &args))
        })
        .collect();
    fixture.engine.start_watcher().expect("watcher");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut events = fixture.engine.subscribe();
    for (file, check) in checks {
        let outcome = RunCommandWithCheck.execute(&context(&session), check).await;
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
    let before = windagent_workspace::snapshot::snapshot(&fixture.engine).expect("before");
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
    let after = windagent_workspace::snapshot::snapshot(&fixture.engine).expect("after");
    let changed: Vec<String> = windagent_workspace::snapshot::diff(&before, &after)
        .into_iter()
        .map(|change| change.path)
        .collect();
    assert_eq!(changed, ["kept.py"]);
}

/// Đi qua `run_command`, việc đếm trần dùng tên đó: output lệnh thường có chữ
/// `[check ` không được tính là một lần kiểm.
#[tokio::test]
async fn check_command_is_capped_and_plain_output_does_not_count() {
    let fixture = fixture(&[("good.sh", GOOD)]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    registry.register_solution_check();
    session.set_tools(registry).expect("tools");
    let check = call(
        fixture.workspace.display_root(),
        &json!({"candidates": ["good.sh"], "run": "bash {file}",
                "examples": [{"input": "1 2\n", "expected": "3"}]}),
    );
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        json!({"command": "solution_check --run x good.sh; echo ran"}),
    )]));
    for _ in 0..5 {
        gateway.push(tool_calls(&[("run_command", check.clone())]));
    }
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
    // Duyệt Git Bash một lần được hỏi như với mọi lệnh bash.
    let run = tokio::spawn({
        let session = Arc::clone(&session);
        let gateway = Arc::new(gateway.clone());
        async move { session.run_turn(&turn, gateway).await }
    });
    let mut answered = 0;
    while !run.is_finished() {
        for event in permission_events(&sink).into_iter().skip(answered) {
            // `bash file.sh` là lệnh động với policy, như khi chạy thẳng.
            assert_eq!(event.category, "OutsideWorkspace");
            session
                .permissions()
                .respond(
                    &RequestId::from(event.request_id.as_str()),
                    PermissionDecision::AllowOnce,
                    &event.token,
                )
                .expect("allow");
            answered += 1;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    run.await.expect("join").expect("run");
    assert!(
        answered > 0,
        "lệnh kiểm phải hỏi duyệt Git Bash như run_command"
    );
    let results: Vec<String> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult { tool, text, .. } if tool == "run_command" => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 6, "{results:?}");
    let results: Vec<String> = results
        .iter()
        .map(|text| {
            text.lines()
                .filter(|line| !line.starts_with("<untrusted ") && *line != "</untrusted>")
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    assert!(
        results[0].contains("Example: solution_check") && !results[0].contains("exit code"),
        "{}",
        results[0]
    );
    assert!(results[1].starts_with("[check 1/4]"), "{}", results[1]);
    assert!(results[4].starts_with("[check 4/4]"), "{}", results[4]);
    assert!(results[5].contains("No checks left"), "{}", results[5]);
}

/// Đi qua vòng lặp thật: kết quả được lưu trong khối `<untrusted>`, bộ đếm
/// lệnh không cho thông tin mới vẫn phải đọc được.
#[cfg(windows)]
#[tokio::test]
async fn repeated_echoes_get_a_note_in_a_real_turn() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    for index in 0..7 {
        gateway.push(tool_calls(&[(
            "run_command",
            json!({"command": format!("echo go{index}"), "shell": "cmd"}),
        )]));
    }
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "chạy".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let notes = session
        .items()
        .expect("items")
        .into_iter()
        .filter(|(_, item)| matches!(item, Item::Note { text, .. } if text.contains("told you nothing new")))
        .count();
    assert_eq!(notes, 1);
}

/// Lệnh trong `--run` được xét y như lệnh `run_command`: cái nguy hiểm vẫn bị
/// hỏi hay từ chối, cái thường chỉ cần lượt duyệt Git Bash của dispatch.
#[tokio::test]
async fn check_command_grants_nothing_beyond_its_sub_commands() {
    use windagent_policy::{Decision, evaluate};
    use windagent_policy_api::PermissionCategory;
    let fixture = fixture(&[("s.py", "print(1)\n"), ("g.py", "print(1)\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let rules = session.rules().expect("rules");
    let decisions = |run: &str| -> Vec<Decision> {
        let command = format!("solution_check --run \"{run}\" --gen g.py s.py");
        RunCommandWithCheck
            .actions(&json!({ "command": command }), &context(&session))
            .expect("actions")
            .iter()
            .map(|action| evaluate(action, &rules))
            .collect()
    };
    let only_bash = |decision: &Decision| {
        matches!(
            decision,
            Decision::Allow
                | Decision::Ask {
                    category: PermissionCategory::BashJobOnly,
                    ..
                }
        )
    };
    let plain = decisions("python {file}");
    assert!(plain.iter().all(only_bash), "{plain:?}");
    for run in [
        "rm -rf build; python {file}",
        "python {file} > /c/Windows/x.txt",
        "curl https://example.com -o x; python {file}",
    ] {
        let found = decisions(run);
        assert!(!found.iter().all(only_bash), "{run}: {found:?}");
    }
}

async fn run_line(files: &[(&str, &str)], command: &str) -> ToolOutcome {
    let fixture = fixture(files);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    RunCommandWithCheck
        .execute(&context(&session), json!({ "command": command }))
        .await
}

/// Model dò `solution_check` bằng shell: lệnh chạy như thường, kết quả nói rõ
/// nó có sẵn. Quyền của lệnh không đổi.
#[cfg(windows)]
#[tokio::test]
async fn looking_for_the_command_in_the_shell_says_it_exists() {
    for command in [
        "which solution_check",
        "command -v solution_check",
        "type solution_check; which solution_check && solution_check --help 2>&1 | head -50",
    ] {
        let outcome = run_line(&[], command).await;
        assert!(
            outcome.text.contains("exit code:") && outcome.text.contains("is available"),
            "{command}: {}",
            outcome.text
        );
        let fixture = fixture(&[]);
        let (session, _sink) = new_session(&fixture, "mock-1").await;
        let args = json!({ "command": command });
        assert_eq!(
            format!(
                "{:?}",
                RunCommandWithCheck.actions(&args, &context(&session))
            ),
            format!(
                "{:?}",
                ToolRegistry::m1()
                    .get("run_command")
                    .expect("run_command")
                    .actions(&args, &context(&session))
            ),
        );
    }
    let plain = run_line(&[], "echo solution_checker").await;
    assert!(!plain.text.contains("is available"), "{}", plain.text);
}

#[cfg(windows)]
#[tokio::test]
async fn help_is_usage_and_not_a_check() {
    for command in [
        "solution_check",
        "solution_check --help 2>&1 | head -40",
        "solution_check 2>&1 | head -40",
    ] {
        let outcome = run_line(&[], command).await;
        assert!(!outcome.is_error, "{command}: {}", outcome.text);
        assert!(
            outcome.text.starts_with("solution_check [") && !outcome.text.contains("[check "),
            "{command}: {}",
            outcome.text
        );
    }
}

/// `--run` viết thẳng tên tệp, bỏ tệp ở cuối, hay bỏ cả `--run`.
#[tokio::test]
async fn natural_ways_of_naming_the_solution_work() {
    if !has_python() {
        return;
    }
    let files = [
        ("s.py", "print(input())\n"),
        ("ex.json", r#"[{"input":"1\n","expected":"1"}]"#),
    ];
    for command in [
        "solution_check --time-limit 30 --examples ex.json s.py",
        "solution_check --time-limit 30 --examples ex.json --run \"python s.py\"",
        "solution_check --time-limit 30 --examples ex.json --run \"python ./s.py\" s.py",
        "solution_check --time-limit 30 --examples ex.json s.py 2>&1 | tail -20",
    ] {
        let outcome = run_line(&files, command).await;
        assert!(
            !outcome.is_error && outcome.text.starts_with("[check 1/4]"),
            "{command}: {}",
            outcome.text
        );
    }
    for command in [
        "solution_check --examples ex.json s.sh",
        "solution_check --examples ex.json --run \"python -c 1\" s.py",
        "solution_check --examples ex.json s.py | head; rm s.py",
    ] {
        let outcome = run_line(&files, command).await;
        assert!(
            outcome.is_error && !outcome.text.contains("[check "),
            "{command}: {}",
            outcome.text
        );
    }
}

/// FW9: trong lệnh ghép, `which`/`command -v`/`type` thấy lệnh và lời gọi
/// nhận một câu nêu cách gọi đúng thay vì "command not found".
#[tokio::test]
async fn compound_commands_find_solution_check() {
    let fixture = fixture(&[("s.py", "print(1)\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    for command in [
        "which sh solution_check; echo done",
        "command -v solution_check || echo missing",
        "type solution_check && echo done",
    ] {
        let outcome = RunCommandWithCheck
            .execute(&context(&session), json!({ "command": command }))
            .await;
        assert!(
            outcome.text.contains("exit code: 0"),
            "{command}: {}",
            outcome.text
        );
        for wrong in ["no solution_check in", "missing", "not found"] {
            assert!(!outcome.text.contains(wrong), "{command}: {}", outcome.text);
        }
    }
    let outcome = RunCommandWithCheck
        .execute(
            &context(&session),
            json!({"command": "cd . && solution_check s.py"}),
        )
        .await;
    assert!(
        outcome.text.contains("make it the whole run_command"),
        "{}",
        outcome.text
    );
    assert!(
        !outcome.text.contains("command not found"),
        "{}",
        outcome.text
    );
    assert!(
        !fixture.workspace.display_root().join(".windagent").exists(),
        "thư mục stub chưa xoá"
    );
}

/// Chạy một lượt và trả các lời nhắc bản nháp đã ghi vào lịch sử.
async fn reminders(
    watch: Option<(u64, u64)>,
    before: impl FnOnce(&std::path::Path),
    replies: Vec<(&str, Value)>,
) -> Vec<String> {
    let fixture = fixture(&[("task.txt", "do it\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    if let Some((left, budget)) = watch {
        session.watch_for_draft(
            std::time::Instant::now() + std::time::Duration::from_secs(left),
            std::time::Duration::from_secs(budget),
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    before(fixture.workspace.display_root());
    let gateway = ScriptedGateway::new();
    for reply in replies {
        gateway.push(tool_calls(&[reply]));
    }
    gateway.push(text_reply("done"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "solve".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run");
    session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::UserMessage {
                content,
                system: true,
                ..
            } => match content.first() {
                Some(ContentBlock::Text { text }) if text.starts_with("[host]") => {
                    Some(text.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn read() -> (&'static str, Value) {
    ("read_file", json!({"path": "task.txt"}))
}

#[tokio::test]
async fn a_worker_without_a_draft_is_reminded_once_per_third() {
    let sent = reminders(Some((500, 900)), |_| {}, vec![read(), read()]).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("About 9 min left"), "{}", sent[0]);
    let late = reminders(Some((100, 900)), |_| {}, vec![read()]).await;
    assert_eq!(late.len(), 1, "{late:?}");
    assert!(late[0].contains("Write it now"), "{}", late[0]);
}

#[tokio::test]
async fn no_reminder_when_early_unwatched_or_already_written() {
    assert!(
        reminders(Some((800, 900)), |_| {}, vec![read()])
            .await
            .is_empty()
    );
    assert!(reminders(None, |_| {}, vec![read()]).await.is_empty());
    // Lệnh shell ghi tệp: nhận ra qua mtime.
    let shell = reminders(
        Some((100, 900)),
        |root| std::fs::write(root.join("solution.py"), "pass\n").expect("write"),
        vec![read()],
    )
    .await;
    assert!(shell.is_empty(), "{shell:?}");
    // Tệp nháp trong .windagent không tính.
    let scratch = reminders(
        Some((100, 900)),
        |root| {
            std::fs::create_dir_all(root.join(".windagent/tmp")).expect("dir");
            std::fs::write(root.join(".windagent/tmp/gen.py"), "pass\n").expect("write");
        },
        vec![read()],
    )
    .await;
    assert_eq!(scratch.len(), 1, "{scratch:?}");
}
