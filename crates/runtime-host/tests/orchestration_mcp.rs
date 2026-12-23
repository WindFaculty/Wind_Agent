//! PH12 (TASK-ORCH-012): `windagent-orch` MCP server child + loopback worker
//! bridge, exercised through the real host binary and a stdio MCP test client.

mod common;

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, error_code, tool, wait_until};
use serde_json::{Value, json};
use windagent_store::ProfileRoot;

/// Git workspace fixture: PH12 tests run their (stalled) workers with
/// `isolation=worktree` so a worker holding the model call does not hold the
/// shared workspace write lock (PH10) while the test drives MCP calls.
fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

// ---------------------------------------------------------------------------
// Host helpers (coordinator mock + orchestration setup)
// ---------------------------------------------------------------------------

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in ["mock-coord", "mock-worker"] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
}

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credentials(&mut host);
    enable_orchestration(&mut host);
    let workspace_id = host.open_workspace(workspace);
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert!(created.get("error").is_none(), "{created}");
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    (host, session_id)
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn task_ids_by_title(host: &mut HostProcess, run_id: &str) -> HashMap<String, String> {
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    detail["result"]["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| {
            (
                task["title"].as_str().expect("title").to_string(),
                task["id"].as_str().expect("task id").to_string(),
            )
        })
        .collect()
}

fn plan_turn(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    tasks: Value,
) -> String {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "PH12 MCP test", "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    single_run_id(host)
}

fn start_calls(ids: &[String]) -> Vec<MockStep> {
    vec![
        MockStep::ToolCalls(
            ids.iter()
                .map(|id| {
                    tool(
                        "orch_start",
                        json!({
                            "task_id": id,
                            "agent": "internal",
                            "model_ref": "mock-worker/mock-worker",
                            "isolation": "worktree"
                        }),
                    )
                })
                .collect(),
        ),
        MockStep::Text("started".to_string()),
    ]
}

fn wait_for_run(
    host: &mut HostProcess,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let result = response["result"].clone();
        if predicate(&result) {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn debug_token(host: &mut HostProcess, dispatch_id: &str) -> (String, String) {
    let response = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert!(response.get("error").is_none(), "{response}");
    (
        response["result"]["endpoint"]
            .as_str()
            .expect("endpoint")
            .to_string(),
        response["result"]["token"]
            .as_str()
            .expect("token")
            .to_string(),
    )
}

fn host_log_text(profile: &ProfileFixture) -> String {
    let mut text = String::new();
    if let Ok(entries) = std::fs::read_dir(profile.root().join("logs")) {
        for entry in entries.flatten() {
            if let Ok(content) = std::fs::read_to_string(entry.path()) {
                text.push_str(&content);
            }
        }
    }
    text
}

// ---------------------------------------------------------------------------
// Stdio MCP test client for `windagent-runtime-host --mcp-orch`
// ---------------------------------------------------------------------------

struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    stderr_thread: Option<std::thread::JoinHandle<String>>,
    next_id: i64,
}

impl McpChild {
    fn command() -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        command
    }

    fn spawn(endpoint: &str, token: &str) -> Self {
        let mut command = Self::command();
        command
            .arg("--mcp-orch")
            .env("WINDAGENT_ORCH_URL", endpoint)
            .env("WINDAGENT_ORCH_TOKEN", token);
        Self::from_command(command)
    }

    fn from_command(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn --mcp-orch child");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("child stdout");
        let stderr = child.stderr.take().expect("child stderr");
        let (tx, rx) = mpsc::channel::<String>();
        let stdout_thread = std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let stderr_thread = std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut text = String::new();
            for line in reader.lines().map_while(Result::ok) {
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        Self {
            child,
            stdin,
            lines: rx,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            next_id: 1,
        }
    }

    fn write_line(&mut self, value: &Value) {
        let stdin = self.stdin.as_mut().expect("child stdin open");
        let line = serde_json::to_string(value).expect("encode json");
        stdin.write_all(line.as_bytes()).expect("write json");
        stdin.write_all(b"\n").expect("write newline");
        stdin.flush().expect("flush stdin");
    }

    fn request_with_id(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.write_line(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "no response for {method} id {id}");
            let line = self
                .lines
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("timed out waiting for response to {method} id {id}"));
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if value.get("id").and_then(Value::as_i64) == Some(id) {
                return value;
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.request_with_id(id, method, params)
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write_line(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn initialize(&mut self) {
        let response = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ph12-test", "version": "0.1.0" }
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(
            response["result"]["serverInfo"]["name"], "windagent-orch",
            "{response}"
        );
        self.notify("notifications/initialized", json!({}));
    }

    fn list_tools(&mut self) -> Vec<String> {
        let response = self.request("tools/list", json!({}));
        assert!(response.get("error").is_none(), "{response}");
        response["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|tool| tool["name"].as_str().unwrap_or("").to_string())
            .collect()
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn call_tool_with_id(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        self.request_with_id(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn finish(mut self) -> (Option<i32>, String) {
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {}
                Err(_) => break None,
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        let stderr = self
            .stderr_thread
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        (status, stderr)
    }
}

fn tool_text(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn tool_is_error(response: &Value) -> bool {
    response["result"]["isError"].as_bool().unwrap_or(false)
}

fn parse_tool_json(response: &Value) -> Value {
    serde_json::from_str(&tool_text(response)).unwrap_or(Value::Null)
}

fn assert_tool_error(response: &Value, expected_codes: &[&str]) {
    assert!(
        tool_is_error(response),
        "expected tool error, got {response}"
    );
    let text = tool_text(response);
    assert!(
        expected_codes
            .iter()
            .any(|code| text.starts_with(&format!("{code}:"))),
        "expected one of {expected_codes:?}, got {text}"
    );
}

fn stalled_worker() -> MockProvider {
    MockProvider::start(vec![MockStep::WaitFor(
        Arc::new(AtomicBool::new(false)),
        "never released".to_string(),
    )])
}

// ---------------------------------------------------------------------------
// F12-1: main MCP bridge flow (note, ask, done) + U12-3 unknown tools + leaks
// ---------------------------------------------------------------------------

#[test]
fn f12_1_mcp_bridge_note_ask_done_and_unknown_tools() {
    let mock_coord = MockProvider::start(vec![]);
    // The worker edits its worktree then stalls: `done` merges the worktree
    // (worktree isolation, PH10) and reports the merged file.
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "a.txt", "content": "from worker\n" }),
        )]),
        MockStep::Stall,
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_a)));
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    // The second request arrives only after the write_file tool finished, so
    // `a.txt` exists in the worktree before the MCP child is told to finish.
    assert!(
        wait_until(Duration::from_secs(30), || {
            mock_worker.requests().len() >= 2
        }),
        "worker never called the model again after write_file"
    );

    let (endpoint, token) = debug_token(&mut host, &dispatch_id);
    assert!(endpoint.starts_with("http://127.0.0.1:"), "{endpoint}");
    assert!(token.starts_with("wao_"), "{token}");
    assert_eq!(token.len(), 4 + 64);
    // While the raw token is cached in memory the debug seam returns it again.
    assert_eq!(
        debug_token(&mut host, &dispatch_id),
        (endpoint.clone(), token.clone())
    );
    // The debug seam rejects unknown and inactive dispatches.
    let missing = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": "disp_missing" }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");

    let mut child = McpChild::spawn(&endpoint, &token);
    child.initialize();
    assert_eq!(child.list_tools(), vec!["ask", "note", "done"]);

    // U12-3: unknown tools are JSON-RPC errors and never reach the host.
    for name in ["read_file", "orch_done", "shell"] {
        let response = child.call_tool(name, json!({}));
        assert_eq!(response["error"]["code"], -32602, "{name}: {response}");
        assert!(response.get("result").is_none(), "{response}");
    }

    // note
    let note = child.call_tool("note", json!({ "note": "đang chạy" }));
    assert!(!tool_is_error(&note), "{note}");
    let note_json = parse_tool_json(&note);
    assert_eq!(note_json["task_id"], task_a.as_str());
    assert_eq!(note_json["note"], "đang chạy");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let task = detail["result"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == task_a.as_str())
        .expect("task A");
    assert_eq!(task["note"], "đang chạy");

    // ask
    let ask = child.call_tool(
        "ask",
        json!({ "question": "dùng A hay B?", "options": ["A", "B"] }),
    );
    assert!(!tool_is_error(&ask), "{ask}");
    let ask_json = parse_tool_json(&ask);
    assert!(
        ask_json["message_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_")),
        "{ask_json}"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let question = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("question message")
        .clone();
    assert_eq!(question["from"], "agent:internal");
    assert_eq!(question["dispatch_id"], dispatch_id.as_str());
    assert_eq!(question["to"], format!("run:{run_id}"));
    assert!(
        question["body"]
            .as_str()
            .unwrap_or("")
            .contains("dùng A hay B?\n\nOptions:\n- A\n- B"),
        "{question}"
    );
    // Coordinator wake turn for the question: plan 2 + start 2 + wake 1.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator not woken by question: {}",
        mock_coord.requests().len()
    );

    // done
    let done = child.call_tool(
        "done",
        json!({ "outcome": "succeeded", "summary": "xong", "files_modified": ["a.txt"] }),
    );
    assert!(!tool_is_error(&done), "{done}");
    let done_json = parse_tool_json(&done);
    assert_eq!(done_json["dispatch_id"], dispatch_id.as_str());
    assert_eq!(done_json["outcome"], "succeeded");
    assert_eq!(done_json["state"], "completed");
    assert!(
        done_json["message_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_")),
        "{done_json}"
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["result"]["dispatches"][0]["state"], "completed");
    assert_eq!(
        detail["result"]["dispatches"][0]["worker"]["state"],
        "succeeded"
    );
    assert_eq!(
        detail["result"]["dispatches"][0]["files_modified"],
        json!(["a.txt"])
    );
    assert_eq!(detail["result"]["tasks"][0]["state"], "completed");
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let worker_done = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["kind"] == "worker_done")
        .expect("worker_done message")
        .clone();
    assert_eq!(worker_done["from"], "agent:internal");
    assert_eq!(worker_done["dispatch_id"], dispatch_id.as_str());
    assert_eq!(worker_done["to"], format!("run:{run_id}"));
    // Coordinator wake turn for worker_done.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 6),
        "coordinator not woken by worker_done: {}",
        mock_coord.requests().len()
    );

    // Token is revoked once the dispatch is terminal.
    let after = child.call_tool("note", json!({ "note": "after done" }));
    assert_tool_error(&after, &["policy_denied", "stale_dispatch"]);
    let debug_after = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert_eq!(error_code(&debug_after), "stale_dispatch", "{debug_after}");

    // No token or token hash in DTO responses or host log.
    let run_json = serde_json::to_string(&detail).unwrap();
    let messages_json = serde_json::to_string(&messages).unwrap();
    assert!(!run_json.contains(&token));
    assert!(!messages_json.contains(&token));
    let log_text = host_log_text(&profile);
    assert!(!log_text.contains(&token), "token leaked into host log");
    assert!(
        log_text.contains("\"event\":\"orch_worker_bridge_call\""),
        "missing bridge call log: {log_text}"
    );
    assert!(!log_text.contains("\"tool\":\"read_file\""), "{log_text}");
    let db_path = ProfileRoot::new(profile.root().to_path_buf()).schedules_path();
    for suffix in ["", "-wal"] {
        let mut path = db_path.clone().into_os_string();
        path.push(suffix);
        if let Ok(bytes) = std::fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(&token), "token leaked into db{suffix}");
        }
    }

    let (status, stderr) = child.finish();
    assert_eq!(
        status,
        Some(0),
        "child exit status: {status:?}; stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&token),
        "token leaked into child stderr: {stderr}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// U12-1 / U12-2(b)(d) / U12-4: token isolation, extra fields, stop revocation
// ---------------------------------------------------------------------------

#[test]
fn u12_1_token_isolation_extra_fields_and_stop_revocation() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = stalled_worker();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Task A", "spec": "Do A." },
            { "key": "b", "title": "Task B", "spec": "Do B." },
            { "key": "c", "title": "Task C", "spec": "Do C." }
        ]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    let task_b = ids["Task B"].clone();
    let task_c = ids["Task C"].clone();
    script_from(
        &mock_coord,
        start_calls(&[task_a.clone(), task_b.clone(), task_c.clone()]),
    );
    host.prompt(&coord, "start all");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 3
                && dispatches.iter().all(|dispatch| {
                    dispatch["state"] == "dispatched" && dispatch["worker"]["state"] == "ready"
                })
        })
    });
    let dispatch_by_task: HashMap<String, String> = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|dispatch| {
            (
                dispatch["task_id"].as_str().unwrap().to_string(),
                dispatch["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let dispatch_a = dispatch_by_task[&task_a].clone();
    let dispatch_b = dispatch_by_task[&task_b].clone();
    let dispatch_c = dispatch_by_task[&task_c].clone();
    assert!(
        wait_until(Duration::from_secs(30), || mock_worker.requests().len()
            >= 3),
        "workers did not start: {}",
        mock_worker.requests().len()
    );

    let (endpoint_a, token_a) = debug_token(&mut host, &dispatch_a);
    let (endpoint_b, token_b) = debug_token(&mut host, &dispatch_b);
    let (endpoint_c, token_c) = debug_token(&mut host, &dispatch_c);
    assert_eq!(endpoint_a, endpoint_b);
    assert_eq!(endpoint_a, endpoint_c);
    assert_ne!(token_a, token_b);

    let mut child_a = McpChild::spawn(&endpoint_a, &token_a);
    child_a.initialize();

    // U12-4: extra id fields are rejected and change nothing.
    for arguments in [
        json!({ "outcome": "succeeded", "summary": "x", "dispatch_id": dispatch_b }),
        json!({ "outcome": "succeeded", "summary": "x", "task_id": task_b }),
        json!({ "outcome": "succeeded", "summary": "x", "run_id": run_id }),
    ] {
        let response = child_a.call_tool("done", arguments);
        assert_tool_error(&response, &["invalid_params"]);
    }
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert!(
        detail["result"]["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|dispatch| dispatch["state"] == "dispatched"),
        "{detail}"
    );

    // U12-1: token A completes only dispatch A.
    let done_a = child_a.call_tool(
        "done",
        json!({ "outcome": "succeeded", "summary": "A xong" }),
    );
    assert!(!tool_is_error(&done_a), "{done_a}");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let by_id = |detail: &Value, id: &str| -> Value {
        detail["result"]["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|dispatch| dispatch["id"] == id)
            .cloned()
            .expect("dispatch")
    };
    assert_eq!(by_id(&detail, &dispatch_a)["state"], "completed");
    assert_eq!(by_id(&detail, &dispatch_b)["state"], "dispatched");
    assert_eq!(by_id(&detail, &dispatch_b)["worker"]["state"], "ready");
    assert_eq!(by_id(&detail, &dispatch_c)["state"], "dispatched");
    // Token A is dead after done.
    let after_a = child_a.call_tool("note", json!({ "note": "late" }));
    assert_tool_error(&after_a, &["policy_denied", "stale_dispatch"]);
    let _ = child_a.finish();

    // Token B still works: note then done.
    let mut child_b = McpChild::spawn(&endpoint_b, &token_b);
    child_b.initialize();
    let note_b = child_b.call_tool("note", json!({ "note": "B đang làm" }));
    assert!(!tool_is_error(&note_b), "{note_b}");
    let done_b = child_b.call_tool("done", json!({ "outcome": "failed", "summary": "B lỗi" }));
    assert!(!tool_is_error(&done_b), "{done_b}");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(by_id(&detail, &dispatch_b)["state"], "failed");
    assert_eq!(by_id(&detail, &dispatch_b)["worker"]["state"], "failed");
    assert_eq!(by_id(&detail, &dispatch_c)["state"], "dispatched");
    let _ = child_b.finish();

    // U12-2(d): garbage token is rejected with policy_denied.
    let mut child_garbage = McpChild::spawn(&endpoint_c, "wao_deadbeef");
    child_garbage.initialize();
    let garbage = child_garbage.call_tool("note", json!({ "note": "x" }));
    assert_tool_error(&garbage, &["policy_denied"]);
    let _ = child_garbage.finish();

    // U12-2(b): stopping dispatch C revokes its token immediately.
    let mut child_c = McpChild::spawn(&endpoint_c, &token_c);
    child_c.initialize();
    let stopped = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": dispatch_c, "request_id": "stop-c-1" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert!(
        matches!(
            stopped["result"]["dispatch"]["state"].as_str(),
            Some("failed" | "circuit_broken")
        ),
        "{stopped}"
    );
    let after_stop = child_c.call_tool("note", json!({ "note": "late" }));
    assert_tool_error(&after_stop, &["policy_denied", "stale_dispatch"]);
    let _ = child_c.finish();

    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// U12-2(c): restart reconcile marks start_unknown and revokes the token;
// abandon keeps it dead.
// ---------------------------------------------------------------------------

#[test]
fn u12_2c_restart_marks_unknown_and_abandon_keeps_token_dead() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = stalled_worker();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_a)));
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            !mock_worker.requests().is_empty()
        }),
        "worker never called the model"
    );
    let (endpoint, token) = debug_token(&mut host, &dispatch_id);

    // Kill the host mid-turn and restart on the same profile.
    host.kill();
    drop(host);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_mock_credentials(&mut host);
    script_from(
        &mock_coord,
        vec![MockStep::Text("noted unknown".to_string())],
    );
    assert!(
        wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 5),
        "coordinator was not woken after restart: {}",
        mock_coord.requests().len()
    );
    // Let the restart wake turn finish before prompting the coordinator again.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(30), |detail| {
        detail["dispatches"][0]["worker"]["state"] == "start_unknown"
    });
    assert_eq!(detail["dispatches"][0]["state"], "dispatched");

    // Start a second dispatch on the restarted host so the lazily started
    // bridge listener gives us the new endpoint (the old host's port is dead).
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({
                    "objective": "PH12 MCP test",
                    "tasks": [{ "key": "b", "title": "Task B", "spec": "Do B." }]
                }),
            )]),
            MockStep::Text("planned B".to_string()),
        ],
    );
    host.prompt(&coord, "plan B");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_b = ids["Task B"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_b)));
    host.prompt(&coord, "start B");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"]
            .as_array()
            .is_some_and(|dispatches| dispatches.len() == 2)
    });
    let dispatch_b = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["task_id"] == task_b.as_str())
        .and_then(|dispatch| dispatch["id"].as_str())
        .expect("dispatch B id")
        .to_string();
    wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|dispatch| {
                dispatch["id"] == dispatch_b.as_str()
                    && dispatch["state"] == "dispatched"
                    && dispatch["worker"]["state"] == "ready"
            })
    });
    let (new_endpoint, _token_b) = debug_token(&mut host, &dispatch_b);
    assert_ne!(
        new_endpoint, endpoint,
        "restarted host uses a new ephemeral port"
    );

    // The token of the unknown worker A was revoked during reconcile and is
    // rejected by the restarted host's bridge.
    let mut child = McpChild::spawn(&new_endpoint, &token);
    child.initialize();
    let before_abandon = child.call_tool("note", json!({ "note": "after restart" }));
    assert_tool_error(&before_abandon, &["policy_denied", "stale_dispatch"]);

    let abandon = host.request(
        "orch/worker.abandon",
        json!({ "dispatch_id": dispatch_id, "request_id": "abandon-c-1" }),
    );
    assert!(abandon.get("error").is_none(), "{abandon}");
    assert_eq!(abandon["result"]["dispatch"]["state"], "failed");

    let late = child.call_tool("note", json!({ "note": "after abandon" }));
    assert_tool_error(&late, &["policy_denied", "stale_dispatch"]);
    let _ = child.finish();
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// U12-5: child rejects missing/bad env and profile flags
// ---------------------------------------------------------------------------

#[test]
fn u12_5_child_rejects_bad_env_and_profile_flags() {
    // Missing URL and token.
    let mut command = McpChild::command();
    command
        .arg("--mcp-orch")
        .env_remove("WINDAGENT_ORCH_URL")
        .env_remove("WINDAGENT_ORCH_TOKEN");
    let child = McpChild::from_command(command);
    let (status, stderr) = child.finish();
    assert_ne!(status, Some(0), "stderr: {stderr}");
    assert!(stderr.contains("WINDAGENT_ORCH_URL"), "{stderr}");

    // Non-loopback URL: rejected before any network call; token not echoed.
    let secret = "wao_do_not_echo_this_token";
    let mut command = McpChild::command();
    command
        .arg("--mcp-orch")
        .env("WINDAGENT_ORCH_URL", "http://example.com:1234")
        .env("WINDAGENT_ORCH_TOKEN", secret);
    let child = McpChild::from_command(command);
    let (status, stderr) = child.finish();
    assert_ne!(status, Some(0), "stderr: {stderr}");
    assert!(!stderr.contains(secret), "{stderr}");

    // Missing token with a loopback URL.
    let mut command = McpChild::command();
    command
        .arg("--mcp-orch")
        .env("WINDAGENT_ORCH_URL", "http://127.0.0.1:1")
        .env_remove("WINDAGENT_ORCH_TOKEN");
    let child = McpChild::from_command(command);
    let (status, stderr) = child.finish();
    assert_ne!(status, Some(0), "stderr: {stderr}");
    assert!(stderr.contains("WINDAGENT_ORCH_TOKEN"), "{stderr}");

    // --mcp-orch cannot be combined with profile flags.
    let mut command = McpChild::command();
    command.args(["--mcp-orch", "--profile", "dev"]);
    let child = McpChild::from_command(command);
    let (status, stderr) = child.finish();
    assert_ne!(status, Some(0), "stderr: {stderr}");
    assert!(stderr.contains("--mcp-orch"), "{stderr}");
}

// ---------------------------------------------------------------------------
// U12-6: per-child nonce in request_id (restart does not replay/conflict)
// ---------------------------------------------------------------------------

#[test]
fn u12_6_child_nonce_isolates_mcp_request_ids() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = stalled_worker();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_a)));
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            !mock_worker.requests().is_empty()
        }),
        "worker never called the model"
    );
    let (endpoint, token) = debug_token(&mut host, &dispatch_id);

    // Child 1: note id 1 payload P -> ok.
    let mut child1 = McpChild::spawn(&endpoint, &token);
    child1.initialize();
    let first = child1.call_tool_with_id(1, "note", json!({ "note": "P" }));
    assert!(!tool_is_error(&first), "{first}");
    let _ = child1.finish();

    // Child 2 (new nonce): same MCP id 1 + same payload -> fresh call, ok.
    let mut child2 = McpChild::spawn(&endpoint, &token);
    child2.initialize();
    let fresh = child2.call_tool_with_id(1, "note", json!({ "note": "P" }));
    assert!(!tool_is_error(&fresh), "{fresh}");
    // Same child, same id 1, same payload -> replayed result, ok.
    let replay = child2.call_tool_with_id(1, "note", json!({ "note": "P" }));
    assert!(!tool_is_error(&replay), "{replay}");
    assert_eq!(tool_text(&replay), tool_text(&fresh));
    // Same child, same id 1, different payload -> request_conflict.
    let conflict = child2.call_tool_with_id(1, "note", json!({ "note": "P2" }));
    assert_tool_error(&conflict, &["request_conflict"]);
    // done with id 2 succeeds.
    let done = child2.call_tool_with_id(
        2,
        "done",
        json!({ "outcome": "succeeded", "summary": "xong" }),
    );
    assert!(!tool_is_error(&done), "{done}");
    let _ = child2.finish();

    // Child 3 (new nonce) tries done id 1 after completion: never a second
    // worker_done (token revoked -> policy_denied; fencing would yield
    // stale_dispatch if the token were still active).
    let mut child3 = McpChild::spawn(&endpoint, &token);
    child3.initialize();
    let second_done = child3.call_tool_with_id(
        1,
        "done",
        json!({ "outcome": "succeeded", "summary": "lần hai" }),
    );
    assert_tool_error(&second_done, &["policy_denied", "stale_dispatch"]);
    let _ = child3.finish();

    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done_count = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 1, "{messages}");

    // Receipt request ids follow "<dispatch_id>:<32 hex nonce>:<mcp id>".
    let db_path = ProfileRoot::new(profile.root().to_path_buf()).schedules_path();
    let conn = rusqlite::Connection::open(db_path).expect("open scheduler db");
    let mut stmt = conn
        .prepare(
            "SELECT request_id FROM orch_receipts WHERE method='orch_note' ORDER BY request_id",
        )
        .unwrap();
    let ids: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    // Receipt result_json never contains the raw token.
    let receipt_rows: Vec<String> = conn
        .prepare("SELECT result_json FROM orch_receipts")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!receipt_rows.is_empty());
    for result_json in &receipt_rows {
        assert!(!result_json.contains(&token), "{result_json}");
    }
    assert!(!ids.is_empty(), "no orch_note receipts");
    for request_id in &ids {
        let rest = request_id
            .strip_prefix(&format!("{dispatch_id}:"))
            .unwrap_or_else(|| panic!("bad request_id {request_id}"));
        let (nonce, mcp_id) = rest
            .split_once(':')
            .unwrap_or_else(|| panic!("bad request_id {request_id}"));
        assert_eq!(nonce.len(), 32, "{request_id}");
        assert!(
            nonce
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{request_id}"
        );
        assert_eq!(mcp_id, "1", "{request_id}");
    }
    let distinct_nonces: std::collections::HashSet<&str> = ids
        .iter()
        .map(|id| {
            id.strip_prefix(&format!("{dispatch_id}:"))
                .unwrap()
                .split_once(':')
                .unwrap()
                .0
        })
        .collect();
    assert_eq!(
        distinct_nonces.len(),
        2,
        "child 1 and child 2 have distinct nonces: {ids:?}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// Revoked token: matching receipt replay only (done retry after lost HTTP)
// ---------------------------------------------------------------------------

#[test]
fn u12_7_revoked_token_replays_only_matching_receipt() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = stalled_worker();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_a)));
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            !mock_worker.requests().is_empty()
        }),
        "worker never called the model"
    );
    let (endpoint, token) = debug_token(&mut host, &dispatch_id);

    let mut child = McpChild::spawn(&endpoint, &token);
    child.initialize();

    let note_args = json!({ "note": "tiến độ" });
    let ask_args = json!({ "question": "dùng A hay B?", "options": ["A", "B"] });
    let done_args = json!({
        "outcome": "succeeded",
        "summary": "xong",
        "files_modified": ["a.txt"]
    });
    let note = child.call_tool_with_id(1, "note", note_args.clone());
    assert!(!tool_is_error(&note), "{note}");
    let note_result = parse_tool_json(&note);
    let ask = child.call_tool_with_id(2, "ask", ask_args.clone());
    assert!(!tool_is_error(&ask), "{ask}");
    let ask_result = parse_tool_json(&ask);
    let done = child.call_tool_with_id(3, "done", done_args.clone());
    assert!(!tool_is_error(&done), "{done}");
    let done_result = parse_tool_json(&done);
    assert_eq!(done_result["state"], "completed");

    // Wait for the question + worker_done wake turns before snapshotting.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 6),
        "coordinator wake turns missing: {}",
        mock_coord.requests().len()
    );
    let messages_before = host.request("orch/message.list", json!({ "run_id": run_id }));
    let message_count_before = messages_before["result"]["messages"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);

    // Token is revoked now. Resending the exact done call (same MCP id, same
    // payload) replays the stored result instead of 401.
    let done_replay = child.call_tool_with_id(3, "done", done_args.clone());
    assert!(!tool_is_error(&done_replay), "{done_replay}");
    assert_eq!(parse_tool_json(&done_replay), done_result);
    // Same id with a different payload is not a matching replay.
    let done_conflict = child.call_tool_with_id(
        3,
        "done",
        json!({ "outcome": "succeeded", "summary": "khác" }),
    );
    assert_tool_error(&done_conflict, &["policy_denied"]);
    // A new done (new request_id) with the revoked token is denied.
    let done_new = child.call_tool_with_id(4, "done", done_args);
    assert_tool_error(&done_new, &["policy_denied"]);
    // New ask/note with the revoked token are denied.
    let ask_new = child.call_tool_with_id(5, "ask", json!({ "question": "câu hỏi mới" }));
    assert_tool_error(&ask_new, &["policy_denied"]);
    let note_new = child.call_tool_with_id(6, "note", json!({ "note": "mới" }));
    assert_tool_error(&note_new, &["policy_denied"]);
    // Matching replays of earlier ask/note receipts are allowed; different
    // payloads are not.
    let note_replay = child.call_tool_with_id(1, "note", note_args);
    assert!(!tool_is_error(&note_replay), "{note_replay}");
    assert_eq!(parse_tool_json(&note_replay), note_result);
    let note_conflict = child.call_tool_with_id(1, "note", json!({ "note": "payload khác" }));
    assert_tool_error(&note_conflict, &["policy_denied"]);
    let ask_replay = child.call_tool_with_id(2, "ask", ask_args);
    assert!(!tool_is_error(&ask_replay), "{ask_replay}");
    assert_eq!(parse_tool_json(&ask_replay), ask_result);
    let ask_conflict = child.call_tool_with_id(2, "ask", json!({ "question": "câu hỏi khác" }));
    assert_tool_error(&ask_conflict, &["policy_denied"]);

    // Replays produce no new messages, wakes or state changes.
    std::thread::sleep(Duration::from_millis(300));
    let messages_after = host.request("orch/message.list", json!({ "run_id": run_id }));
    let message_count_after = messages_after["result"]["messages"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(
        message_count_after, message_count_before,
        "{messages_after}"
    );
    let done_count = messages_after["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 1, "{messages_after}");
    assert_eq!(mock_coord.requests().len(), 6);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["result"]["dispatches"][0]["state"], "completed");
    assert_eq!(detail["result"]["tasks"][0]["state"], "completed");

    let _ = child.finish();
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// HTTP bridge: auth, body limit, JSON errors, call_id/tool/argument checks
// ---------------------------------------------------------------------------

#[test]
fn u12_http_bridge_enforces_auth_limits_and_schema() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = stalled_worker();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let task_a = ids["Task A"].clone();
    script_from(&mock_coord, start_calls(std::slice::from_ref(&task_a)));
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            !mock_worker.requests().is_empty()
        }),
        "worker never called the model"
    );
    let (endpoint, token) = debug_token(&mut host, &dispatch_id);
    let url = format!("{endpoint}/v1/worker/call");
    let nonce = "0123456789abcdef0123456789abcdef";
    let call_id = format!("{nonce}:1");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let (
        missing_auth,
        garbage_auth,
        bad_json,
        too_large,
        unknown_tool,
        bad_call_id,
        extra_args,
        ok_note,
    ) = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        let post = |auth: Option<String>, body: Vec<u8>| {
            let client = client.clone();
            let url = url.clone();
            async move {
                let mut request = client
                    .post(&url)
                    .header("content-type", "application/json")
                    .body(body);
                if let Some(token) = auth {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.expect("bridge request");
                let status = response.status().as_u16();
                let value: Value = response.json().await.unwrap_or(Value::Null);
                (status, value)
            }
        };
        let body = |value: Value| serde_json::to_vec(&value).unwrap();
        let valid = || Some(token.clone());
        let missing = post(
            None,
            body(json!({"tool":"note","call_id":call_id,"arguments":{"note":"x"}})),
        )
        .await;
        let garbage = post(
            Some("wao_deadbeef".to_string()),
            body(json!({"tool":"note","call_id":call_id,"arguments":{"note":"x"}})),
        )
        .await;
        let bad_json = post(valid(), b"{not json".to_vec()).await;
        let huge = json!({"tool":"note","call_id":call_id,"arguments":{"note":"x".repeat(70_000)}});
        let too_large = post(valid(), body(huge)).await;
        let unknown = post(
            valid(),
            body(json!({"tool":"shell","call_id":call_id,"arguments":{}})),
        )
        .await;
        let bad_call = post(
            valid(),
            body(json!({"tool":"note","call_id":"short:1","arguments":{"note":"x"}})),
        )
        .await;
        let extra = post(
            valid(),
            body(json!({"tool":"note","call_id":call_id,"arguments":{"note":"x","task_id":"t"}})),
        )
        .await;
        let ok = post(
            valid(),
            body(json!({"tool":"note","call_id":call_id,"arguments":{"note":"qua http"}})),
        )
        .await;
        (
            missing, garbage, bad_json, too_large, unknown, bad_call, extra, ok,
        )
    });

    assert_eq!(missing_auth.0, 401, "{missing_auth:?}");
    assert_eq!(garbage_auth.0, 401, "{garbage_auth:?}");
    assert_eq!(missing_auth.1, garbage_auth.1, "same auth failure message");
    assert_eq!(missing_auth.1["error"]["code"], "policy_denied");
    assert_eq!(
        missing_auth.1["error"]["message"],
        "invalid or revoked worker token"
    );
    assert_eq!(bad_json.0, 400, "{bad_json:?}");
    assert_eq!(too_large.0, 413, "{too_large:?}");
    for (status, value) in [unknown_tool, bad_call_id, extra_args] {
        assert_eq!(status, 200, "{value}");
        assert_eq!(value["ok"], false, "{value}");
        assert_eq!(value["error"]["code"], "invalid_params", "{value}");
    }
    assert_eq!(ok_note.0, 200, "{ok_note:?}");
    assert_eq!(ok_note.1["ok"], true, "{ok_note:?}");
    assert_eq!(ok_note.1["result"]["task_id"], task_a.as_str());
    assert_eq!(ok_note.1["result"]["note"], "qua http");
    let wrong_type = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("http client");
        let response = client
            .post(&url)
            .bearer_auth(&token)
            .header("content-type", "text/plain")
            .body("{}")
            .send()
            .await
            .expect("bridge request");
        let status = response.status().as_u16();
        let value: Value = response.json().await.unwrap_or(Value::Null);
        (status, value)
    });
    assert_eq!(wrong_type.0, 415, "{wrong_type:?}");
    assert_eq!(wrong_type.1["error"]["code"], "invalid_params");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["result"]["tasks"][0]["note"], "qua http");
    assert_eq!(host.shutdown().code(), Some(0));
}
