//! Fast-worker benchmark runner (FW0): one task through the real WindAgent host and agent loop.
//! Driven by `tools/bench/fastworker/fw.py agent`, which owns the model endpoint: the host only
//! ever talks to the loopback URL in `FWB_BASE` and holds no provider key.
//!
//! Env: FWB_WS (workspace), FWB_PROMPT_FILE, FWB_OUT (output dir), FWB_BASE (base URL of the
//! OpenAI-chat endpoint), FWB_TIMEOUT_SECS, FWB_WORKER (set: run the task through a real
//! orchestration worker), FWB_ORCH_ANSWER (worker mode: the reply to every worker question),
//! FWB_SEMANTIC_CACHE (a `semantic.json` of the code graph for this workspace).
//!
//! Worker mode: the session is an Orchestrate coordinator whose turns the proxy scripts
//! (`orch_plan`, then `orch_start` with a kind); the worker is the real one. Its approval
//! requests are answered here through `approvals/decide`, that is by this harness standing in
//! for the user, not by the coordinator.
//!
//! A worker in a git worktree has its changes merged back into the workspace when its dispatch
//! settles (done, failed or stopped); a harness timeout stops the worker first. Only when that
//! merge failed are `solution.py` and `answer.md` taken from the worktree left behind.

#[path = "it/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::v4::{Client, session_records, turn_is_terminal};
use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, WorkspaceFixture};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_orchestration::store::list_pending_orch_approvals;
use windagent_runtime_host::orchestration::approvals::background_approval_id;
use windagent_runtime_host::work::WorkStore;
use windagent_types::OrchRunId;

const PROVIDER: &str = "fwbench";
const MODEL: &str = "recursive/flint-v1.1:free";
const CONTEXT_WINDOW: u64 = 262_144;
const MAX_OUTPUT_TOKENS: u64 = 32_768;

fn write_catalog(profile: &ProfileFixture, base_url: &str) {
    let catalog = json!({
        "providers": [{
            "id": PROVIDER, "name": PROVIDER, "protocol": "openai_chat",
            "base_url": base_url, "auth": "none", "include_usage": true,
            // What the product does for OpenRouter, which the loopback proxy stands in for.
            "reasoning_replay": "reasoning",
        }],
        "models": [{
            "provider_id": PROVIDER, "model_id": MODEL, "display_name": MODEL,
            "context_window": CONTEXT_WINDOW, "max_output_tokens": MAX_OUTPUT_TOKENS,
            "supports_tools": true, "supports_reasoning": true,
        }],
    });
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        catalog.to_string(),
    )
    .expect("user catalog");
}

/// Allow list: deleting workspace files and the Bash notice. Everything else is denied, including
/// external agents (another model would spoil the comparison), network, budget and unknown kinds.
fn allowed(update: &Value) -> bool {
    matches!(
        update["category"].as_str(),
        Some("delete" | "bash_job_only")
    )
}

/// How much longer than the worker's own cap the harness waits, so that the cap is the real limit
/// and the host still has time to stop the worker and merge its worktree.
const HARNESS_MARGIN: Duration = Duration::from_secs(120);

/// What the harness saw while a worker ran.
#[derive(Default)]
struct WorkerRun {
    state: String,
    /// Why the dispatch ended, as the host recorded it (a worker timeout starts with `timeout:`).
    error: Value,
    session_id: String,
    allowed: u32,
    denied: Vec<Value>,
    /// Questions the worker asked, each answered with the same text.
    questions: u32,
}

/// Answers the worker's approvals with the allow list until its dispatch settles.
fn drive_worker(
    host: &mut Client,
    store: &WorkStore,
    coordinator: &str,
    turn_id: &str,
    deadline: Instant,
) -> WorkerRun {
    let mut run = WorkerRun {
        state: "timeout".to_string(),
        ..WorkerRun::default()
    };
    let mut dispatch_id = None;
    let mut answered = std::collections::HashSet::new();
    let reply = std::env::var("FWB_ORCH_ANSWER").ok();
    let left = deadline.saturating_duration_since(Instant::now());
    host.try_wait_for_turn_end(coordinator, turn_id, left);
    let runs = host.call("orchestration.run.list", json!({}));
    let Some(run_id) = runs["items"][0]["run_id"].as_str().map(str::to_string) else {
        run.state = "not_started".to_string();
        return run;
    };
    let stored_run_id = OrchRunId::from(run_id.as_str());
    while Instant::now() < deadline {
        let listed = host.call("approval.list", json!({ "state": "pending" }));
        let pending = store
            .with_conn(|conn| list_pending_orch_approvals(conn, None))
            .expect("pending worker approvals");
        for entry in listed["items"].as_array().into_iter().flatten() {
            let Some(original) = pending.iter().find(|row| {
                row.run_id == run_id
                    && entry["approval_id"]
                        == background_approval_id(
                            &row.run_id,
                            row.dispatch_id.as_deref(),
                            &row.action_key,
                        )
            }) else {
                continue;
            };
            let allow = allowed(&json!({ "category": original.category }));
            let decided = host.reply(
                "approval.decide",
                json!({
                    "approval_id": entry["approval_id"],
                    "decision": if allow { "allow" } else { "deny" },
                }),
            );
            if decided.get("error").is_some() {
                continue;
            }
            if allow {
                run.allowed += 1;
            } else {
                run.denied.push(json!(original.details));
            }
        }
        // A real coordinator answers questions; the scripted one only says "ok".
        if let Some(reply) = &reply {
            let mail = host.call("orchestration.message.list", json!({ "run_id": run_id }));
            for message in mail["items"].as_array().into_iter().flatten() {
                let Some(id) = message["message_id"].as_str() else {
                    continue;
                };
                if message["kind"] != "question" || answered.contains(id) {
                    continue;
                }
                let sent = host.reply(
                    "orchestration.message.reply",
                    json!({ "message_id": id, "body": reply }),
                );
                if sent.get("error").is_none() {
                    answered.insert(id.to_string());
                    run.questions += 1;
                }
            }
        }
        let dispatches = store
            .list_orch_dispatches(&stored_run_id)
            .expect("worker dispatches");
        let Some(dispatch) = dispatches.first() else {
            run.state = "not_started".to_string();
            break;
        };
        if let Some(session) = dispatch.worker.session_id.as_ref() {
            run.session_id = session.to_string();
        }
        dispatch_id = Some(dispatch.id.clone());
        let state = serde_json::to_value(dispatch.state).expect("dispatch state");
        match state.as_str().expect("dispatch state name") {
            "pending" | "dispatched" => std::thread::sleep(Duration::from_millis(100)),
            settled => {
                run.state = settled.to_string();
                run.error = json!(dispatch.worker.last_error);
                break;
            }
        }
    }
    if run.state == "timeout"
        && let Some(dispatch_id) = dispatch_id
    {
        // Stopping the worker is what merges its worktree.
        host.reply(
            "orchestration.worker.stop",
            json!({ "worker_id": dispatch_id }),
        );
        let settle = Instant::now() + Duration::from_secs(60);
        while Instant::now() < settle {
            use windagent_orchestration_api::OrchDispatchState::{Dispatched, Pending};
            let dispatch = store
                .get_orch_dispatch(&dispatch_id)
                .expect("worker dispatch");
            if !dispatch.is_some_and(|row| matches!(row.state, Pending | Dispatched)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    run
}

/// Waits for the worktree to be merged and discarded. A worktree that is still there afterwards
/// was not merged: its result files are copied instead.
fn collect_from_worktrees(workspace: &Path, worktrees: &Path, patience: Duration) -> &'static str {
    let deadline = Instant::now() + patience;
    loop {
        let left: Vec<PathBuf> = std::fs::read_dir(worktrees)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        if left.is_empty() {
            return "workspace";
        }
        if Instant::now() >= deadline {
            for name in ["solution.py", "answer.md"] {
                for worktree in &left {
                    let _ = std::fs::copy(worktree.join(name), workspace.join(name));
                }
            }
            return "leftover_worktree";
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Text of the last assistant message of the turn.
fn final_answer(updates: &[Value]) -> String {
    let mut item = None;
    let mut text = String::new();
    for params in updates {
        let update = &params["payload"];
        if params["type"] != "item_delta" || update["kind"] != "agent_message" {
            continue;
        }
        if item.as_ref() != Some(&update["item_id"]) {
            item = Some(update["item_id"].clone());
            text.clear();
        }
        text.push_str(update["text"].as_str().unwrap_or(""));
    }
    text
}

fn run_task(
    base_url: &str,
    workspace: &Path,
    prompt: &str,
    timeout: u64,
    out: &Path,
    worker: bool,
) -> Value {
    let profile = ProfileFixture::new();
    write_catalog(&profile, base_url);
    // In-memory credentials: the host cannot reach any paid or unrelated provider. The test
    // settings run tools on the host in `ask` mode, so every risky call comes through here.
    let (mut host, _) = Client::open_with_env(
        &profile,
        &[("WINDAGENT_DISABLE_WEB_TOOLS", "1".to_string())],
    );
    let workspace_id = host.open_workspace(workspace);
    // A profile is new for every task; type checking the repository again each time takes minutes.
    if let Some(cache) = std::env::var_os("FWB_SEMANTIC_CACHE") {
        let dir = profile.root().join("codegraph").join(&workspace_id);
        std::fs::create_dir_all(&dir).expect("code graph cache dir");
        std::fs::copy(cache, dir.join("semantic.json")).expect("code graph cache");
    }
    let model = json!({ "provider_id": PROVIDER, "model_id": MODEL });
    let session_id = if worker {
        host.set_orchestration(true);
        // Background model calls would spend quota and time outside the worker.
        host.update_setting("insight", |insight| insight["enabled"] = json!(false));
        host.update_setting("background", |background| {
            background["per_run_timeout_ms"] = json!(timeout.saturating_mul(1000));
        });
        let created = host.call(
            "session.create",
            json!({
                "workspace_id": workspace_id,
                "model_ref": model,
                "mode": "orchestrate",
                "execution": "host"
            }),
        );
        created["session"]["session_id"]
            .as_str()
            .unwrap_or_else(|| panic!("coordinator: {created}"))
            .to_string()
    } else {
        host.new_session_with(&workspace_id, model)
    };
    let topic = format!("session:{session_id}");
    host.subscribe(&[&topic, "approval"]);
    let started = Instant::now();
    let turn_id = host.prompt(&session_id, prompt);
    let deadline = started + Duration::from_secs(timeout);
    let mut turn = json!({ "state": "timeout" });
    let (mut permissions, mut denied) = (0u32, Vec::new());
    let mut answer_session = session_id.clone();
    let mut dispatch_state = Value::Null;
    let mut solution_source = Value::Null;
    let mut dispatch_error = Value::Null;
    let mut questions = 0u32;
    if worker {
        let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
            .expect("worker store");
        let run = drive_worker(
            &mut host,
            &store,
            &session_id,
            &turn_id,
            deadline + HARNESS_MARGIN,
        );
        dispatch_state = json!(run.state);
        dispatch_error = run.error;
        questions = run.questions;
        // `completed` and `failed` are both the worker's own result; the rest is not.
        if matches!(
            run.state.as_str(),
            "completed" | "failed" | "circuit_broken"
        ) {
            turn = json!({ "state": "completed" });
        }
        (permissions, denied, answer_session) = (run.allowed, run.denied, run.session_id);
        solution_source = json!(collect_from_worktrees(
            workspace,
            &profile.root().join("worktrees"),
            Duration::from_secs(30),
        ));
    }
    while !worker && Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = host.next_event(&[&topic, "approval"], left, |event| {
            let data = &event["data"];
            (event["type"] == "approval.requested" && data["source"]["session_id"] == session_id)
                || (event["type"] == "turn.updated"
                    && data["turn_id"] == turn_id
                    && turn_is_terminal(data))
        }) else {
            break;
        };
        let update = &message["data"];
        if message["type"] == "approval.requested" {
            // v4 coalesces the Bash notice with other command approvals.
            let allow = if update["category"] == "command" {
                session_records(&profile, &session_id).iter().any(|record| {
                    record["type"] == "permission_requested"
                        && record["payload"]["request_id"] == update["approval_id"]
                        && allowed(&record["payload"])
                })
            } else {
                allowed(update)
            };
            if allow {
                permissions += 1;
            } else {
                denied.push(update["summary"].clone());
            }
            host.reply(
                "approval.decide",
                json!({
                    "approval_id": update["approval_id"],
                    "decision": if allow { "allow" } else { "deny" },
                }),
            );
            continue;
        }
        if update["turn_id"].as_str() == Some(turn_id.as_str()) {
            turn = update.clone();
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    if turn["state"] == "timeout" {
        let _ = host.reply(
            "turn.cancel",
            json!({ "session_id": session_id, "turn_id": turn_id }),
        );
    }
    let _ = host.close_within(Duration::from_secs(20));
    let updates = if answer_session.is_empty() {
        Vec::new()
    } else {
        session_records(&profile, &answer_session)
    };
    let answer = final_answer(&updates);
    let turns = updates
        .iter()
        .filter(|params| params["type"] == "turn_completed")
        .count();

    std::fs::create_dir_all(out.join("sessions")).expect("out dir");
    for (index, entry) in walk(&profile.root().join("data-v4").join("sessions"))
        .into_iter()
        .filter(|entry| entry.extension().is_some_and(|e| e == "jsonl"))
        .enumerate()
    {
        std::fs::copy(&entry, out.join("sessions").join(format!("{index}.jsonl")))
            .expect("copy session");
    }
    let result = json!({
        "turn": turn,
        "answer": answer,
        "elapsed_secs": elapsed,
        "permissions_allowed": permissions,
        "permissions_denied": denied,
        "dispatch_state": dispatch_state,
        "dispatch_error": dispatch_error,
        "questions": questions,
        "turns": turns,
        "solution_source": solution_source,
    });
    std::fs::write(
        out.join("windagent.json"),
        serde_json::to_vec_pretty(&result).expect("encode result"),
    )
    .expect("write result");
    result
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The product code is in this executable, not in the test binary: `agent.py` asks for its path
/// and pins its hash.
#[test]
fn host_exe_path() {
    println!(
        "FWB_HOST_EXE={}",
        env!("CARGO_BIN_EXE_windagent-runtime-host")
    );
}

#[test]
#[ignore = "driven by tools/bench/fastworker/fw.py; calls a real model"]
fn fastworker_one_task() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}"));
    let prompt = std::fs::read_to_string(var("FWB_PROMPT_FILE")).expect("prompt file");
    let timeout = var("FWB_TIMEOUT_SECS").parse().expect("FWB_TIMEOUT_SECS");
    run_task(
        &var("FWB_BASE"),
        Path::new(&var("FWB_WS")),
        &prompt,
        timeout,
        Path::new(&var("FWB_OUT")),
        std::env::var_os("FWB_WORKER").is_some(),
    );
}

#[test]
fn an_unmerged_worktree_is_where_the_solution_comes_from() {
    let dir = tempfile::tempdir().expect("temp");
    let (workspace, worktrees) = (dir.path().join("ws"), dir.path().join("worktrees"));
    std::fs::create_dir_all(&workspace).expect("workspace");
    let collect = || collect_from_worktrees(&workspace, &worktrees, Duration::ZERO);
    assert_eq!(collect(), "workspace");
    std::fs::create_dir_all(worktrees.join("w1")).expect("worktree");
    std::fs::write(worktrees.join("w1/solution.py"), "print(2)\n").expect("solution");
    assert_eq!(collect(), "leftover_worktree");
    assert_eq!(
        std::fs::read(workspace.join("solution.py")).expect("copied"),
        b"print(2)\n"
    );
}

#[test]
fn runner_collects_solution_and_answer_from_a_mock_model() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![ToolCallSpec {
            name: "write_file".to_string(),
            arguments: json!({ "path": "solution.py", "content": "print(1)\n" }),
        }]),
        MockStep::Text("Đã viết solution.py.".to_string()),
    ]);
    let workspace = WorkspaceFixture::new(&[("PROBLEM.md", "Print 1.\n")]);
    let out = tempfile::tempdir().expect("out dir");
    let result = run_task(
        &format!("http://127.0.0.1:{}/v1", mock.port),
        workspace.path(),
        "Solve PROBLEM.md in solution.py.",
        120,
        out.path(),
        false,
    );
    assert_eq!(result["turn"]["state"], "completed", "{result}");
    assert_eq!(result["answer"], "Đã viết solution.py.");
    assert_eq!(workspace.read("solution.py"), b"print(1)\n");
    assert!(out.path().join("windagent.json").is_file());
    assert!(!walk(&out.path().join("sessions")).is_empty());
}

#[test]
fn only_delete_and_bash_requests_are_allowed() {
    for category in ["delete", "bash_job_only"] {
        assert!(allowed(&json!({ "category": category })), "{category}");
    }
    for category in [
        "outside_workspace",
        "secret_file",
        "external_agent",
        "install_or_download",
        "private_network",
        "git_remote_or_reset",
        "budget",
        "browser_submit",
        "browser_credential",
        "browser_download",
        "something_new",
    ] {
        assert!(!allowed(&json!({ "category": category })), "{category}");
    }
    assert!(!allowed(&json!({})));
}
