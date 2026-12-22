//! Fast-worker benchmark runner (FW0): one task through the real WindAgent host and agent loop.
//! Driven by `tools/bench/fastworker/fw.py agent`, which owns the model endpoint: the host only
//! ever talks to the loopback URL in `FWB_BASE` and holds no provider key.
//!
//! Env: FWB_WS (workspace), FWB_PROMPT_FILE, FWB_OUT (output dir), FWB_BASE (base URL of the
//! OpenAI-chat endpoint), FWB_TIMEOUT_SECS.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, WorkspaceFixture};
use serde_json::{Value, json};

const PROVIDER: &str = "fwbench";
const MODEL: &str = "recursive/flint-v1.1:free";
const CONTEXT_WINDOW: u64 = 262_144;
const MAX_OUTPUT_TOKENS: u64 = 32_768;

/// Per-session model call options. FW1 adds `set_model_call_options`; once it is merged, send
/// `max_output_tokens = MAX_OUTPUT_TOKENS` and no tool cap from here.
fn apply_call_options(_host: &mut HostProcess, _session_id: &str) {}

fn write_catalog(profile: &ProfileFixture, base_url: &str) {
    let catalog = json!({
        "providers": [{
            "id": PROVIDER, "name": PROVIDER, "protocol": "openai_chat",
            "base_url": base_url, "auth": "none", "include_usage": true,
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

/// Text of the last assistant message of the turn.
fn final_answer(updates: &[Value]) -> String {
    let mut item = None;
    let mut text = String::new();
    for params in updates {
        let update = &params["update"];
        if update["type"] != "agent_message_chunk" {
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

fn run_task(base_url: &str, workspace: &Path, prompt: &str, timeout: u64, out: &Path) -> Value {
    let profile = ProfileFixture::new();
    write_catalog(&profile, base_url);
    // In-memory credentials: the host cannot reach any paid or unrelated provider. The test
    // settings run tools on the host in `ask` mode, so every risky call comes through here.
    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[("WINDAGENT_DISABLE_WEB_TOOLS", "1".to_string())],
    );
    host.initialize();
    let workspace_id = host.open_workspace(workspace);
    let session_id = host.new_session_with(
        &workspace_id,
        json!({ "provider_id": PROVIDER, "model_id": MODEL }),
    );
    apply_call_options(&mut host, &session_id);
    let started = Instant::now();
    let turn_id = host.prompt(&session_id, prompt);
    let deadline = started + Duration::from_secs(timeout);
    let mut turn = json!({ "state": "timeout" });
    let (mut permissions, mut denied) = (0u32, Vec::new());
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = host.wait_for_session_update(&session_id, left, |update| {
            update["type"] == "permission_requested" || update["type"] == "turn_completed"
        }) else {
            break;
        };
        let update = &message["params"]["update"];
        if update["type"] == "permission_requested" {
            let allow = allowed(update);
            if allow {
                permissions += 1;
            } else {
                denied.push(update["summary"].clone());
            }
            host.request(
                "permission/respond",
                json!({
                    "request_id": update["request_id"],
                    "approval_token": update["approval_token"],
                    "decision": if allow { "allow_once" } else { "deny" },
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
        let _ = host.request("session/cancel", json!({ "session_id": session_id }));
    }
    let answer = final_answer(&host.session_updates(&session_id));
    let _ = host.shutdown_with_timeout(Duration::from_secs(20));

    std::fs::create_dir_all(out.join("sessions")).expect("out dir");
    for (index, entry) in walk(&profile.root().join("sessions"))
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
