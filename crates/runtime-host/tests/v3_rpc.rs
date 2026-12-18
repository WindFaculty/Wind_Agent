use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use uuid::Uuid;

const MAX_FRAME_BYTES: usize = 1_048_576;
const OFFLINE_ACP_REGISTRY: &str = "http://127.0.0.1:9/registry.json";

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        for _ in 0..15 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

struct HostProcess {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
}

impl HostProcess {
    fn spawn(root: &Path) -> Self {
        Self::spawn_with_env(root, &[])
    }

    fn spawn_with_env(root: &Path, extra_env: &[(&str, &str)]) -> Self {
        let config = root.join("config");
        let data = root.join("data");
        let logs = root.join("logs");
        for directory in [&config, &data, &logs] {
            fs::create_dir_all(directory).expect("create host directories");
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"));
        command
            .args([
                "--profile",
                "dev",
                "--config-dir",
                &config.to_string_lossy(),
                "--data-dir",
                &data.to_string_lossy(),
                "--log-dir",
                &logs.to_string_lossy(),
            ])
            .env("WINDAGENT_TEST_OLLAMA_BASE", "http://127.0.0.1:1")
            .env("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1")
            .env("WINDAGENT_ACP_REGISTRY_URL", OFFLINE_ACP_REGISTRY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn runtime host");
        let input = child.stdin.take().expect("stdin");
        let output = child.stdout.take().expect("stdout");
        Self {
            child,
            input: Some(input),
            output,
        }
    }

    fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).expect("encode request");
        let input = self.input.as_mut().expect("host stdin is open");
        input
            .write_all(&(body.len() as u32).to_le_bytes())
            .expect("write frame length");
        input.write_all(&body).expect("write frame body");
        input.flush().expect("flush frame");
    }

    fn close_input(&mut self) {
        self.input = None;
    }

    fn receive(&mut self) -> Value {
        let mut length = [0u8; 4];
        self.output
            .read_exact(&mut length)
            .expect("read frame length");
        let size = u32::from_le_bytes(length) as usize;
        let mut body = vec![0u8; size];
        self.output.read_exact(&mut body).expect("read frame body");
        serde_json::from_slice(&body).expect("decode frame")
    }

    fn receive_matching(&mut self, id: u64) -> Value {
        loop {
            let message = self.receive();
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return message;
            }
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        self.receive_matching(id)
    }

    fn request_collecting(&mut self, id: u64, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        let mut notifications = Vec::new();
        loop {
            let message = self.receive();
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return (message, notifications);
            }
            notifications.push(message);
        }
    }

    fn initialize(&mut self) -> Value {
        self.initialize_with(&["workspace", "session"])
    }

    fn initialize_with(&mut self, capabilities: &[&str]) -> Value {
        self.request(
            1,
            "initialize",
            json!({
                "protocol_versions": [3],
                "client_info": { "name": "v3-rpc-test", "version": "0.1.0" },
                "requested_capabilities": capabilities,
            }),
        )
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll child") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn error_data_code(response: &Value) -> &str {
    response
        .pointer("/error/data/code")
        .and_then(Value::as_str)
        .unwrap_or("")
}

#[test]
fn initialize_negotiates_protocol_v3() {
    let temp = TempDirGuard::new("windagent-v3-init");
    let mut host = HostProcess::spawn(temp.path());

    let response = host.initialize();
    let result = &response["result"];
    assert_eq!(result["protocol_version"], 3);
    assert_eq!(result["max_frame_bytes"], MAX_FRAME_BYTES);
    assert_eq!(result["host_info"]["name"], "windagent-runtime-host");
    assert_eq!(result["profile"], "dev");
    // F4c registers every capability group; `initialize` returns the
    // intersection with the requested set.
    assert_eq!(result["capabilities"], json!(["workspace", "session"]));

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[test]
fn method_before_initialize_is_rejected() {
    let temp = TempDirGuard::new("windagent-v3-preinit");
    let mut host = HostProcess::spawn(temp.path());

    let rejected = host.request(1, "host/status", json!({}));
    assert_eq!(error_data_code(&rejected), "capability_not_negotiated");

    let initialized = host.initialize();
    assert_eq!(initialized["result"]["protocol_version"], 3);
}

#[test]
fn capability_not_negotiated_and_unknown_method_are_reported() {
    let temp = TempDirGuard::new("windagent-v3-capability");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize();

    let rejected = host.request(
        2,
        "fs/tree",
        json!({ "workspace_id": "x", "path": ".", "depth": 1 }),
    );
    assert_eq!(error_data_code(&rejected), "capability_not_negotiated");

    let unknown = host.request(3, "nope/nope", json!({}));
    assert_eq!(
        unknown.pointer("/error/code").and_then(Value::as_i64),
        Some(-32601)
    );
    assert!(unknown.pointer("/error/data").is_none());
}

#[test]
fn unknown_params_field_is_invalid_params() {
    let temp = TempDirGuard::new("windagent-v3-params");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize();

    let rejected = host.request(2, "host/status", json!({ "bogus": true }));
    assert_eq!(error_data_code(&rejected), "invalid_params");
}

#[test]
fn oversize_frame_is_rejected_without_closing_the_connection() {
    let temp = TempDirGuard::new("windagent-v3-oversize");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize();

    let oversized = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "host/status",
        "params": {},
        "pad": "x".repeat(MAX_FRAME_BYTES + 1),
    });
    host.send(&oversized);
    let rejected = host.receive_matching(7);
    assert_eq!(error_data_code(&rejected), "frame_too_large");

    let ok = host.request(8, "host/status", json!({}));
    let phase = ok["result"]["recovery"]["phase"]
        .as_str()
        .expect("recovery phase");
    assert!(
        ["idle", "journals", "done"].contains(&phase),
        "unexpected recovery phase {phase}"
    );
    let index_state = ok["result"]["index"]["state"]
        .as_str()
        .expect("index state");
    assert!(
        ["unknown", "rebuilding", "ready", "error"].contains(&index_state),
        "unexpected index state {index_state}"
    );
}

#[test]
fn concurrent_notifications_arrive_in_sequence_order_without_gaps() {
    let temp = TempDirGuard::new("windagent-v3-notifications");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize();

    host.send(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "debug/emit_host_updates",
        "params": { "count": 200 },
    }));

    let mut sequences = Vec::with_capacity(200);
    let mut response = None;
    while sequences.len() < 200 || response.is_none() {
        let message = host.receive();
        if message.get("method").and_then(Value::as_str) == Some("host/update") {
            if message["params"]["update"]["type"] != "catalog_changed" {
                // Recovery/index notifications are expected during startup.
                continue;
            }
            sequences.push(
                message["params"]["seq"]
                    .as_u64()
                    .expect("notification carries a seq"),
            );
        } else if message.get("id").and_then(Value::as_u64) == Some(2) {
            response = Some(message);
        }
    }

    // Seq is monotonic per scope (host updates from recovery may interleave).
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(sequences.len(), 200);
    assert!(response.expect("debug response")["result"].is_object());
}

#[test]
fn shutdown_completes_within_deadline_and_exits_zero() {
    let temp = TempDirGuard::new("windagent-v3-shutdown");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize();

    let started = Instant::now();
    let response = host.request(2, "shutdown", json!({}));
    assert!(response["result"].is_object());
    let status = host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after shutdown");
    let elapsed = started.elapsed();

    assert_eq!(status.code(), Some(0));
    assert!(
        elapsed < Duration::from_millis(2500),
        "shutdown took {elapsed:?}"
    );
}

#[test]
fn m2_stub_methods_return_the_documented_defaults() {
    let temp = TempDirGuard::new("windagent-v3-m2-stubs");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize_with(&["models", "usage", "browser"]);

    let ollama = host.request(3, "ollama/status", json!({}));
    assert_eq!(
        ollama["result"],
        json!({ "running": false, "loaded": [] }),
        "{ollama}"
    );

    let budgets = host.request(4, "budgets/status", json!({}));
    assert_eq!(budgets["result"], json!({ "budgets": [] }), "{budgets}");

    let browser = host.request(5, "browser/status", json!({}));
    let browser_result = browser["result"]
        .as_object()
        .expect("browser status object");
    assert!(
        browser_result
            .get("installed")
            .and_then(Value::as_bool)
            .is_some(),
        "{browser}"
    );
    assert_eq!(
        browser_result
            .get("profile_exists")
            .and_then(Value::as_bool),
        Some(false),
        "{browser}"
    );
    assert_eq!(
        browser_result.get("running").and_then(Value::as_bool),
        Some(false),
        "{browser}"
    );
    assert_eq!(
        browser_result.get("runs").and_then(Value::as_array),
        Some(&Vec::new()),
        "{browser}"
    );
    if browser_result.get("installed").and_then(Value::as_bool) == Some(true) {
        assert!(
            browser_result
                .get("edge_path")
                .and_then(Value::as_str)
                .is_some_and(|path| !path.is_empty()),
            "{browser}"
        );
    }

    let listed = host.request(6, "providers/list", json!({}));
    let providers = listed["result"]["providers"]
        .as_array()
        .expect("providers array");
    let ollama = providers
        .iter()
        .find(|provider| provider["id"] == "ollama")
        .expect("built-in ollama provider");
    assert_eq!(ollama["protocol"], "ollama");
    assert_eq!(ollama["base_url"], "http://127.0.0.1:11434");
    assert_eq!(ollama["auth"], "none");
    assert_eq!(ollama["builtin"], true);

    // Implemented browser run controls reject unknown run ids with not_found.
    for (id, method, params) in [
        (8, "browser/takeover", json!({ "run_id": "run-1" })),
        (9, "browser/resume", json!({ "run_id": "run-1" })),
        (10, "browser/stop", json!({ "run_id": "run-1" })),
    ] {
        let response = host.request(id, method, params);
        assert_eq!(
            error_data_code(&response),
            "not_found",
            "{method}: {response}"
        );
    }

    // ollama/pull is implemented (F4); the test host points Ollama at an
    // unreachable port, so the pull fails as a provider error.
    let response = host.request(11, "ollama/pull", json!({ "model": "qwen3:4b" }));
    assert_eq!(
        error_data_code(&response),
        "provider_error",
        "ollama/pull: {response}"
    );

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[test]
fn m2_settings_validation_rejects_out_of_range_values() {
    let temp = TempDirGuard::new("windagent-v3-m2-settings");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize_with(&["settings"]);
    let initial = host.request(2, "settings/get", json!({}));
    let settings = initial["result"]["settings"].clone();

    let mut oversized = settings.clone();
    oversized["ui_layout"] = json!("x".repeat(64 * 1024 + 1));
    let rejected = host.request(3, "settings/update", json!({ "settings": oversized }));
    assert_eq!(error_data_code(&rejected), "invalid_params", "{rejected}");

    let mut negative_budget = settings.clone();
    negative_budget["budgets"] = json!([{
        "id": "daily",
        "scope": "total",
        "period": "day",
        "limit_usd": "-1"
    }]);
    let rejected = host.request(4, "settings/update", json!({ "settings": negative_budget }));
    assert_eq!(error_data_code(&rejected), "invalid_params", "{rejected}");

    let mut scoped_without_scope_id = settings.clone();
    scoped_without_scope_id["budgets"] = json!([{
        "id": "eng",
        "scope": "department",
        "period": "day",
        "limit_usd": "5"
    }]);
    let rejected = host.request(
        8,
        "settings/update",
        json!({ "settings": scoped_without_scope_id }),
    );
    assert_eq!(error_data_code(&rejected), "invalid_params", "{rejected}");
    assert!(
        rejected
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains("scope_id")),
        "{rejected}"
    );

    let mut quick_deadline = settings.clone();
    quick_deadline["auto_model"] = json!({
        "deadline_ms": 49,
        "tiers": { "light": [], "standard": [], "strong": [] }
    });
    let rejected = host.request(5, "settings/update", json!({ "settings": quick_deadline }));
    assert_eq!(error_data_code(&rejected), "invalid_params", "{rejected}");

    let mut many_steps = settings.clone();
    many_steps["browser"] = json!({ "enabled": true, "max_steps": 201 });
    let rejected = host.request(6, "settings/update", json!({ "settings": many_steps }));
    assert_eq!(error_data_code(&rejected), "invalid_params", "{rejected}");

    let mut acceptable = settings;
    acceptable["budgets"] = json!([{
        "id": "daily",
        "scope": "total",
        "period": "day",
        "limit_usd": "5.25"
    }]);
    acceptable["auto_model"] = json!({
        "deadline_ms": 500,
        "tiers": { "light": [], "standard": [], "strong": [] }
    });
    acceptable["browser"] = json!({ "enabled": true, "max_steps": 40 });
    acceptable["ui_layout"] = json!("x".repeat(64 * 1024));
    let accepted = host.request(7, "settings/update", json!({ "settings": acceptable }));
    assert!(accepted.get("error").is_none(), "{accepted}");
}

#[test]
fn m1_settings_file_on_disk_loads_with_defaults() {
    let temp = TempDirGuard::new("windagent-v3-m1-settings");
    let config = temp.path().join("config");
    fs::create_dir_all(&config).expect("create config dir");
    fs::write(
        config.join("settings.json"),
        r#"{
            "default_model": { "provider_id": "nvidia", "model_id": "minimax" },
            "summary_model": { "provider_id": "nvidia", "model_id": "minimax" },
            "max_steps": 120,
            "command_timeout_s": 90,
            "external_agents": [{ "agent": "codex", "enabled": true }],
            "acp_agents": []
        }"#,
    )
    .expect("write M1 settings");

    let mut host = HostProcess::spawn(temp.path());
    host.initialize_with(&["settings"]);
    let response = host.request(2, "settings/get", json!({}));
    let settings = &response["result"]["settings"];
    assert_eq!(settings["max_steps"], 120, "{response}");
    assert_eq!(settings["command_timeout_s"], 90, "{response}");
    assert_eq!(settings["budgets"], json!([]), "{response}");
    assert!(settings.get("routing").is_none(), "{response}");
    assert!(settings.get("auto_model").is_none(), "{response}");
    assert!(settings.get("web_search").is_none(), "{response}");
    assert!(settings.get("browser").is_none(), "{response}");
    assert!(settings.get("sandbox").is_none(), "{response}");
    assert!(settings.get("ui_layout").is_none(), "{response}");
    assert!(settings.get("skills").is_none(), "{response}");
    assert!(settings.get("mcp_servers").is_none(), "{response}");
    assert!(settings.get("hooks").is_none(), "{response}");
    assert!(settings.get("memory").is_none(), "{response}");
    assert!(settings.get("lsp").is_none(), "{response}");
    assert!(settings.get("checkpoints").is_none(), "{response}");
    assert!(settings.get("background").is_none(), "{response}");
    assert!(settings.get("tray").is_none(), "{response}");
    assert!(
        settings["external_agents"][0].get("model").is_none(),
        "{response}"
    );
}

#[test]
fn credentials_status_includes_search_keys_and_needs_no_ollama_lookup() {
    let temp = TempDirGuard::new("windagent-v3-credentials");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize_with(&["models", "credentials"]);
    let response = host.request(2, "credentials/status", json!({}));
    let statuses = response["result"].as_array().expect("statuses array");
    for id in ["gemini", "exa"] {
        assert!(
            statuses.iter().any(|status| status["provider_id"] == id),
            "missing {id}: {response}"
        );
    }
    let ollama = statuses
        .iter()
        .find(|status| status["provider_id"] == "ollama")
        .expect("ollama status");
    assert_eq!(ollama["has_key"], true);
}

#[test]
fn m3a_rpc_methods_return_documented_defaults_and_reject_unknown_fields() {
    let temp = TempDirGuard::new("windagent-v3-m3a-router");
    let mut host = HostProcess::spawn(temp.path());
    let init = host.initialize_with(&[
        "workspace",
        "session",
        "settings",
        "skills",
        "mcp",
        "hooks",
        "memory",
        "checkpoint",
        "lsp",
    ]);
    let negotiated = init["result"]["capabilities"]
        .as_array()
        .expect("capabilities array");
    for cap in ["skills", "mcp", "hooks", "memory", "checkpoint", "lsp"] {
        assert!(
            negotiated.iter().any(|item| item == cap),
            "missing capability {cap} in {init}"
        );
    }

    // Table-driven check for every M3a RPC method.
    let list_cases: &[(&str, Value, &str)] = &[
        ("skills/list", json!({ "workspace_id": "ws-1" }), "skills"),
        ("mcp/list", json!({}), "servers"),
        ("hooks/list", json!({ "workspace_id": "ws-1" }), "hooks"),
        ("memory/list", json!({ "workspace_id": "ws-1" }), "entries"),
    ];

    let mut id = 10u64;
    for (method, params, array_field) in list_cases {
        let ok = host.request(id, method, params.clone());
        id += 1;
        if *method == "skills/list" {
            // A fresh profile lists only the skills bundled with WindAgent.
            let skills = ok["result"][*array_field].as_array().expect("skills array");
            assert!(
                skills.iter().all(|s| s["source"] == "bundled"),
                "{method} should list only bundled skills: {ok}"
            );
        } else {
            assert_eq!(
                ok["result"][*array_field],
                json!([]),
                "{method} should return empty {array_field}: {ok}"
            );
        }

        let mut bad_params = params.clone();
        bad_params
            .as_object_mut()
            .expect("object")
            .insert("unexpected_field".to_string(), json!(1));
        let bad = host.request(id, method, bad_params);
        id += 1;
        assert_eq!(
            error_data_code(&bad),
            "invalid_params",
            "{method} must reject unknown fields: {bad}"
        );
    }

    let not_found_cases: &[(&str, Value)] = &[
        // checkpoint/list resolves the workspace first (F9 review fix).
        ("checkpoint/list", json!({ "workspace_id": "ws-1" })),
        (
            "session/set_mode",
            json!({ "session_id": "ses-1", "mode": "plan" }),
        ),
        (
            "plan/execute",
            json!({
                "session_id": "ses-1",
                "target": { "kind": "plan", "id": "plan-1" },
                "place": "here"
            }),
        ),
        (
            "spec/get",
            json!({ "workspace_id": "ws-1", "spec_id": "spec-1" }),
        ),
        (
            "spec/update_task",
            json!({
                "workspace_id": "ws-1",
                "spec_id": "spec-1",
                "task_id": "T1",
                "status": "done"
            }),
        ),
        (
            "skills/confirm_install",
            json!({ "staging_id": "stg-1", "replace": false }),
        ),
        ("skills/remove", json!({ "name": "s" })),
        (
            "skills/set_enabled",
            json!({ "name": "s", "source": "profile", "enabled": false }),
        ),
        ("mcp/remove", json!({ "server_id": "demo" })),
        ("mcp/login", json!({ "server_id": "demo" })),
        ("mcp/logout", json!({ "server_id": "demo" })),
        ("mcp/restart", json!({ "server_id": "demo" })),
        (
            "hooks/approve",
            json!({ "hook_id": "h-1", "approved_hash": "abc" }),
        ),
        (
            "hooks/set_enabled",
            json!({ "hook_id": "h-1", "enabled": false }),
        ),
        (
            "memory/update",
            json!({ "scope": "user", "memory_id": "m-1", "text": "prefer terse output" }),
        ),
        (
            "memory/delete",
            json!({ "scope": "user", "memory_id": "m-1" }),
        ),
        ("memory/undo", json!({ "scope": "user", "batch_id": "b-1" })),
        (
            "checkpoint/diff",
            json!({ "workspace_id": "ws-1", "checkpoint_id": "cp-1" }),
        ),
        (
            "checkpoint/restore",
            json!({
                "workspace_id": "ws-1",
                "checkpoint_id": "cp-1",
                "scope": "files"
            }),
        ),
        ("workspace/revoke_write", json!({ "workspace_id": "ws-1" })),
        ("workspace/grant_write", json!({ "workspace_id": "ws-1" })),
    ];
    // mcp/upsert, mcp/import (F5), lsp/install (F8) and skills/install,
    // skills/upsert (F4) are implemented and tested below.
    assert_eq!(list_cases.len() + not_found_cases.len() + 5, 30);

    for (method, params) in not_found_cases {
        let res = host.request(id, method, params.clone());
        id += 1;
        assert_eq!(
            error_data_code(&res),
            "not_found",
            "{method} should return not_found for unknown id: {res}"
        );

        let mut bad_params = params.clone();
        bad_params
            .as_object_mut()
            .expect("object")
            .insert("unexpected_field".to_string(), json!(true));
        let bad = host.request(id, method, bad_params);
        id += 1;
        assert_eq!(
            error_data_code(&bad),
            "invalid_params",
            "{method} must reject unknown fields: {bad}"
        );
    }

    // Rust discovery works on machines both with and without the component.
    // Unlike the npm entries, this request can never download a server.
    let lsp = host.request(id, "lsp/install", json!({ "language": "rust" }));
    id += 1;
    if lsp.get("error").is_some() {
        assert_eq!(error_data_code(&lsp), "not_found", "{lsp}");
        assert!(
            lsp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("rust-analyzer"),
            "{lsp}"
        );
    } else {
        assert_eq!(lsp["result"]["language"], "rust", "{lsp}");
        assert_eq!(lsp["result"]["downloaded"], false, "{lsp}");
        assert_eq!(lsp["result"]["artifacts"], json!([]), "{lsp}");
        let settings = host.request(id, "settings/get", json!({}));
        id += 1;
        let entry = &settings["result"]["settings"]["lsp"]["installed"][0];
        for field in ["language", "path", "version", "artifacts"] {
            assert_eq!(entry[field], lsp["result"][field], "{settings}");
        }
    }
    let invalid = host.request(
        id,
        "lsp/install",
        json!({ "language": "rust", "url": "ignored" }),
    );
    id += 1;
    assert_eq!(error_data_code(&invalid), "invalid_params", "{invalid}");

    // F4 implemented skills/install (non-https rejected offline) and skills/upsert.
    let bad_scheme = host.request(
        id,
        "skills/install",
        json!({ "source_url": "http://example.invalid/skill.git" }),
    );
    id += 1;
    assert_eq!(error_data_code(&bad_scheme), "invalid_params");
    let bad_install_field = host.request(
        id,
        "skills/install",
        json!({ "source_url": "https://example.invalid/skill.git", "unexpected_field": true }),
    );
    id += 1;
    assert_eq!(error_data_code(&bad_install_field), "invalid_params");

    let bad_upsert_field = host.request(
        id,
        "skills/upsert",
        json!({ "name": "s", "description": "d", "body": "b", "unexpected_field": true }),
    );
    id += 1;
    assert_eq!(error_data_code(&bad_upsert_field), "invalid_params");
    let upserted = host.request(
        id,
        "skills/upsert",
        json!({ "name": "demo-s", "description": "demo", "body": "# Body" }),
    );
    id += 1;
    assert_eq!(upserted["result"], json!({}));
    let removed = host.request(id, "skills/remove", json!({ "name": "demo-s" }));
    id += 1;
    assert_eq!(removed["result"], json!({}));

    // F5 implemented mcp/upsert and mcp/import: verify live behavior + strict DTO validation.
    let bad_import = host.request(id, "mcp/import", json!({ "config_json": "{}" }));
    id += 1;
    assert_eq!(error_data_code(&bad_import), "invalid_params");
    let bad_import_field = host.request(
        id,
        "mcp/import",
        json!({ "config_json": "{}", "unexpected_field": true }),
    );
    id += 1;
    assert_eq!(error_data_code(&bad_import_field), "invalid_params");

    let upsert_params = json!({
        "server": {
            "id": "demo",
            "transport": { "type": "stdio", "command": "node", "args": [], "env": [] },
            "enabled": false
        }
    });
    let upserted = host.request(id, "mcp/upsert", upsert_params.clone());
    id += 1;
    assert_eq!(upserted["result"]["server_id"], json!("demo"), "{upserted}");
    let mut bad_upsert = upsert_params;
    bad_upsert
        .as_object_mut()
        .expect("object")
        .insert("unexpected_field".to_string(), json!(true));
    let bad_upsert_res = host.request(id, "mcp/upsert", bad_upsert);
    id += 1;
    assert_eq!(error_data_code(&bad_upsert_res), "invalid_params");
    let removed = host.request(id, "mcp/remove", json!({ "server_id": "demo" }));
    id += 1;
    assert_eq!(removed["result"], json!({}), "{removed}");

    // workspace/list fills write_grant: "granted" in restricted mode (default)
    // and "not_applicable" in job_only mode.
    let ws_dir = temp.path().join("demo-ws");
    fs::create_dir_all(&ws_dir).expect("create workspace dir");
    let opened = host.request(
        id,
        "workspace/open",
        json!({ "path": ws_dir.to_string_lossy() }),
    );
    id += 1;
    assert!(opened.get("error").is_none(), "{opened}");

    let listed = host.request(id, "workspace/list", json!({}));
    id += 1;
    assert_eq!(
        listed["result"]["workspaces"][0]["write_grant"], "granted",
        "default sandbox mode is restricted -> granted: {listed}"
    );

    let ws_id = listed["result"]["workspaces"][0]["workspace_id"]
        .as_str()
        .expect("workspace_id")
        .to_string();

    let revoked = host.request(
        id,
        "workspace/revoke_write",
        json!({ "workspace_id": ws_id }),
    );
    id += 1;
    assert!(revoked.get("error").is_none(), "{revoked}");
    assert_eq!(revoked["result"]["workspace_id"], ws_id);
    assert_eq!(revoked["result"]["active_runs"], 0);

    let listed_revoked = host.request(id, "workspace/list", json!({}));
    id += 1;
    assert_eq!(
        listed_revoked["result"]["workspaces"][0]["write_grant"], "revoked",
        "revoked workspace must report revoked: {listed_revoked}"
    );

    // Closing a workspace must NOT auto-revoke or auto-grant.
    let closed = host.request(id, "workspace/close", json!({ "workspace_id": ws_id }));
    id += 1;
    assert!(closed.get("error").is_none(), "{closed}");
    let listed_after_close = host.request(id, "workspace/list", json!({}));
    id += 1;
    assert_eq!(
        listed_after_close["result"]["workspaces"][0]["write_grant"], "revoked",
        "closing workspace must preserve revoked write_grant: {listed_after_close}"
    );

    let granted = host.request(
        id,
        "workspace/grant_write",
        json!({ "workspace_id": ws_id }),
    );
    id += 1;
    assert!(granted.get("error").is_none(), "{granted}");
    let listed_granted = host.request(id, "workspace/list", json!({}));
    id += 1;
    assert_eq!(
        listed_granted["result"]["workspaces"][0]["write_grant"], "granted",
        "grant_write must restore granted: {listed_granted}"
    );

    let current = host.request(id, "settings/get", json!({}));
    id += 1;
    let mut updated = current["result"]["settings"].clone();
    updated["sandbox"] = json!({ "mode": "job_only" });
    let saved = host.request(id, "settings/update", json!({ "settings": updated }));
    id += 1;
    assert!(saved.get("error").is_none(), "{saved}");

    let listed_job_only = host.request(id, "workspace/list", json!({}));
    assert_eq!(
        listed_job_only["result"]["workspaces"][0]["write_grant"], "not_applicable",
        "job_only sandbox mode -> not_applicable: {listed_job_only}"
    );

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[test]
fn session_new_optional_mode_round_trips_and_defaults_to_normal() {
    let temp = TempDirGuard::new("windagent-v3-session-mode");
    let ws_dir = temp.path().join("mode-ws");
    fs::create_dir_all(&ws_dir).expect("create workspace dir");
    let auto_model = json!({ "provider_id": "auto", "model_id": "auto" });

    let (default_id, normal_id, plan_id, spec_id) = {
        let mut host = HostProcess::spawn(temp.path());
        host.initialize();

        let opened = host.request(
            2,
            "workspace/open",
            json!({ "path": ws_dir.to_string_lossy() }),
        );
        let ws_id = opened["result"]["workspace_id"]
            .as_str()
            .expect("workspace_id")
            .to_string();

        // 1. Omitted mode -> defaults to normal, emits no mode_changed.
        let (res, notifs) = host.request_collecting(
            3,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model }),
        );
        assert!(res.get("error").is_none(), "{res}");
        let default_id = res["result"]["session_id"]
            .as_str()
            .expect("default session_id")
            .to_string();
        assert!(
            !notifs.iter().any(|n| {
                n["method"] == "session/update"
                    && n["params"]["session_id"] == default_id
                    && n["params"]["update"]["type"] == "mode_changed"
            }),
            "default session should not emit mode_changed: {notifs:?}"
        );
        let loaded = host.request(4, "session/load", json!({ "session_id": default_id }));
        assert_eq!(loaded["result"]["items"], json!([]), "{loaded}");

        // 2. Explicit mode = "normal" -> same default behaviour.
        let (res, notifs) = host.request_collecting(
            5,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "normal" }),
        );
        assert!(res.get("error").is_none(), "{res}");
        let normal_id = res["result"]["session_id"]
            .as_str()
            .expect("normal session_id")
            .to_string();
        assert!(
            !notifs.iter().any(|n| {
                n["method"] == "session/update"
                    && n["params"]["session_id"] == normal_id
                    && n["params"]["update"]["type"] == "mode_changed"
            }),
            "explicit normal session should not emit mode_changed: {notifs:?}"
        );
        let loaded = host.request(6, "session/load", json!({ "session_id": normal_id }));
        assert_eq!(loaded["result"]["items"], json!([]), "{loaded}");

        // 3. mode = "plan" -> emits and persists mode_changed (normal -> plan, user).
        let (res, notifs) = host.request_collecting(
            7,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "plan" }),
        );
        assert!(res.get("error").is_none(), "{res}");
        let plan_id = res["result"]["session_id"]
            .as_str()
            .expect("plan session_id")
            .to_string();
        let plan_notif = notifs
            .iter()
            .find(|n| {
                n["method"] == "session/update"
                    && n["params"]["session_id"] == plan_id
                    && n["params"]["update"]["type"] == "mode_changed"
            })
            .unwrap_or_else(|| panic!("expected mode_changed for plan session: {notifs:?}"));
        assert_eq!(
            plan_notif["params"]["update"],
            json!({
                "type": "mode_changed",
                "mode": "plan",
                "previous_mode": "normal",
                "source": "user",
            })
        );
        let loaded = host.request(8, "session/load", json!({ "session_id": plan_id }));
        assert_eq!(
            loaded["result"]["items"][0]["update"],
            json!({
                "type": "mode_changed",
                "mode": "plan",
                "previous_mode": "normal",
                "source": "user",
            }),
            "{loaded}"
        );

        // 4. mode = "spec" -> emits and persists mode_changed (normal -> spec, user).
        let (res, notifs) = host.request_collecting(
            9,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "spec" }),
        );
        assert!(res.get("error").is_none(), "{res}");
        let spec_id = res["result"]["session_id"]
            .as_str()
            .expect("spec session_id")
            .to_string();
        let spec_notif = notifs
            .iter()
            .find(|n| {
                n["method"] == "session/update"
                    && n["params"]["session_id"] == spec_id
                    && n["params"]["update"]["type"] == "mode_changed"
            })
            .unwrap_or_else(|| panic!("expected mode_changed for spec session: {notifs:?}"));
        assert_eq!(
            spec_notif["params"]["update"],
            json!({
                "type": "mode_changed",
                "mode": "spec",
                "previous_mode": "normal",
                "source": "user",
            })
        );

        // 5. Invalid mode is rejected with invalid_params.
        let bad = host.request(
            10,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "bogus" }),
        );
        assert_eq!(error_data_code(&bad), "invalid_params", "{bad}");

        let shut = host.request(11, "shutdown", json!({}));
        assert!(shut.get("error").is_none(), "{shut}");
        assert!(host.wait_for_exit(Duration::from_secs(5)).is_some());
        (default_id, normal_id, plan_id, spec_id)
    };

    // Restart the host and verify persisted modes survive reload.
    let mut restarted = HostProcess::spawn(temp.path());
    restarted.initialize();
    let opened = restarted.request(
        2,
        "workspace/open",
        json!({ "path": ws_dir.to_string_lossy() }),
    );
    assert!(opened.get("error").is_none(), "{opened}");

    let reloaded_default =
        restarted.request(3, "session/load", json!({ "session_id": default_id }));
    assert_eq!(
        reloaded_default["result"]["items"],
        json!([]),
        "{reloaded_default}"
    );

    let reloaded_normal = restarted.request(4, "session/load", json!({ "session_id": normal_id }));
    assert_eq!(
        reloaded_normal["result"]["items"],
        json!([]),
        "{reloaded_normal}"
    );

    let reloaded_plan = restarted.request(5, "session/load", json!({ "session_id": plan_id }));
    assert_eq!(
        reloaded_plan["result"]["items"][0]["update"],
        json!({
            "type": "mode_changed",
            "mode": "plan",
            "previous_mode": "normal",
            "source": "user",
        }),
        "{reloaded_plan}"
    );

    let reloaded_spec = restarted.request(6, "session/load", json!({ "session_id": spec_id }));
    assert_eq!(
        reloaded_spec["result"]["items"][0]["update"],
        json!({
            "type": "mode_changed",
            "mode": "spec",
            "previous_mode": "normal",
            "source": "user",
        }),
        "{reloaded_spec}"
    );

    restarted.close_input();
    assert!(restarted.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[test]
fn workspace_open_returns_before_slow_index_rebuild_while_session_callers_wait() {
    let temp = TempDirGuard::new("windagent-v3-slow-index");
    let ws_dir = temp.path().join("ws");
    fs::create_dir_all(&ws_dir).expect("create workspace dir");
    fs::write(ws_dir.join("hello.txt"), "hi\n").expect("write hello.txt");
    let auto_model = json!({ "provider_id": "auto", "model_id": "auto" });

    // Seed one persisted session on disk and shut down cleanly.
    let session_id = {
        let mut host = HostProcess::spawn(temp.path());
        host.initialize();
        let opened = host.request(
            2,
            "workspace/open",
            json!({ "path": ws_dir.to_string_lossy() }),
        );
        let ws_id = opened["result"]["workspace_id"]
            .as_str()
            .expect("workspace_id")
            .to_string();
        let created = host.request(
            3,
            "session/new",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "title": "Persisted" }),
        );
        let sid = created["result"]["session_id"]
            .as_str()
            .expect("session_id")
            .to_string();
        let shut = host.request(4, "shutdown", json!({}));
        assert!(shut.get("error").is_none(), "{shut}");
        assert!(host.wait_for_exit(Duration::from_secs(5)).is_some());
        sid
    };

    // Delete the index database so the relaunched host must run a full index
    // rebuild from the persisted session log (with an injected 1,500 ms delay).
    let _ = fs::remove_dir_all(temp.path().join("index"));

    // Relaunch with an injected slow index rebuild (1,500 ms).
    let mut slow =
        HostProcess::spawn_with_env(temp.path(), &[("WINDAGENT_TEST_INDEX_DELAY_MS", "1500")]);
    slow.initialize_with(&["workspace", "fs", "session"]);

    let open_started = Instant::now();
    let opened = slow.request(
        2,
        "workspace/open",
        json!({ "path": ws_dir.to_string_lossy() }),
    );
    let open_elapsed = open_started.elapsed();
    assert!(opened.get("error").is_none(), "{opened}");
    let ws_id = opened["result"]["workspace_id"]
        .as_str()
        .expect("workspace_id")
        .to_string();
    assert!(
        open_elapsed < Duration::from_millis(900),
        "workspace/open waited on slow index: {open_elapsed:?}"
    );

    // fs/tree also returns without waiting for the index.
    let tree = slow.request(
        3,
        "fs/tree",
        json!({ "workspace_id": ws_id, "path": "", "depth": 1 }),
    );
    assert!(tree.get("error").is_none(), "{tree}");
    assert!(
        open_started.elapsed() < Duration::from_millis(1000),
        "fs/tree waited on slow index: {:?}",
        open_started.elapsed()
    );

    let status = slow.request(4, "host/status", json!({}));
    let index_state = status["result"]["index"]["state"]
        .as_str()
        .expect("index state");
    assert!(
        matches!(index_state, "rebuilding" | "running"),
        "expected index still rebuilding right after workspace/open, got: {status}"
    );

    // Callers that must wait on the index still wait until it is ready:
    // 1) ensure_session (via session/load on an unloaded session)
    let loaded = slow.request(5, "session/load", json!({ "session_id": session_id }));
    assert!(loaded.get("error").is_none(), "{loaded}");
    assert!(
        open_started.elapsed() >= Duration::from_millis(1400),
        "session/load (ensure_session) returned before slow index completed: {:?}",
        open_started.elapsed()
    );

    // 2) session/list
    let list = slow.request(6, "session/list", json!({ "workspace_id": ws_id }));
    assert!(list.get("error").is_none(), "{list}");
    assert_eq!(list["result"]["sessions"].as_array().map(Vec::len), Some(1));

    // 3) session/delete
    let deleted = slow.request(7, "session/delete", json!({ "session_id": session_id }));
    assert!(deleted.get("error").is_none(), "{deleted}");

    let list_after = slow.request(8, "session/list", json!({ "workspace_id": ws_id }));
    assert_eq!(
        list_after["result"]["sessions"].as_array().map(Vec::len),
        Some(0)
    );

    slow.close_input();
    assert!(slow.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[test]
fn workspace_open_keeps_watcher_running_for_external_edits() {
    let temp = TempDirGuard::new("windagent-v3-watcher");
    let ws_dir = temp.path().join("ws");
    fs::create_dir_all(&ws_dir).expect("create workspace dir");
    fs::write(ws_dir.join("watch.txt"), "v1\n").expect("write watch.txt");

    let mut host = HostProcess::spawn(temp.path());
    host.initialize();
    let opened = host.request(
        2,
        "workspace/open",
        json!({ "path": ws_dir.to_string_lossy() }),
    );
    assert!(opened.get("error").is_none(), "{opened}");
    let ws_id = opened["result"]["workspace_id"]
        .as_str()
        .expect("workspace_id")
        .to_string();

    // External edits right after open must produce workspace/update
    // notifications: the watcher started by open must still be running once
    // open returns (it must not be stopped by a not-yet-inserted actor).
    // Rewrite each round so an edit landing before the watcher attaches is
    // retried; one reported edit within the deadline proves it is alive.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seq = 10u64;
    let mut found = false;
    let mut round = 0;
    while Instant::now() < deadline && !found {
        round += 1;
        fs::write(ws_dir.join("watch.txt"), format!("v{round}\n")).expect("rewrite watch.txt");
        seq += 1;
        let (_status, notifications) = host.request_collecting(seq, "host/status", json!({}));
        found = notifications.iter().any(|n| {
            n.get("method").and_then(Value::as_str) == Some("workspace/update")
                && n.pointer("/params/workspace_id").and_then(Value::as_str) == Some(ws_id.as_str())
                && n.pointer("/params/update/type").and_then(Value::as_str)
                    == Some("external_change_detected")
                && n.pointer("/params/update/paths")
                    .and_then(Value::as_array)
                    .is_some_and(|paths| paths.iter().any(|p| p.as_str() == Some("watch.txt")))
        });
        if !found {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    assert!(
        found,
        "watcher never reported an external edit after workspace/open"
    );

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}

/// TASK-G5-011 "workspace ready" measurement: time from `workspace/open` to
/// the first `fs/tree` answer on a real repository, 5 runs each with a fresh
/// profile (cold) and with a restarted host on an existing profile (warm).
/// Run alone: `cargo test -p windagent-runtime-host --test v3_rpc
/// workspace_ready_timing -- --ignored --nocapture` (repo from WA_READY_REPO,
/// default this checkout).
#[test]
#[ignore = "performance test; run alone with --ignored"]
fn workspace_ready_timing() {
    let repo = std::env::var("WA_READY_REPO").map_or_else(
        |_| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .canonicalize()
                .expect("repo root")
        },
        PathBuf::from,
    );
    let repo_arg = repo
        .to_string_lossy()
        .trim_start_matches(r"\?\")
        .to_string();

    let measure = |host: &mut HostProcess| -> f64 {
        let started = Instant::now();
        let opened = host.request(2, "workspace/open", json!({ "path": repo_arg }));
        assert!(opened.get("error").is_none(), "{opened}");
        let ws_id = opened["result"]["workspace_id"]
            .as_str()
            .expect("workspace_id")
            .to_string();
        let tree = host.request(
            3,
            "fs/tree",
            json!({ "workspace_id": ws_id, "path": "", "depth": 1 }),
        );
        assert!(tree.get("error").is_none(), "{tree}");
        started.elapsed().as_secs_f64() * 1000.0
    };
    let stats = |label: &str, mut runs: Vec<f64>| {
        let raw = runs.clone();
        runs.sort_by(f64::total_cmp);
        eprintln!(
            "workspace ready {label} (5 runs): raw={raw:.1?} min={:.1} ms median={:.1} ms max={:.1} ms",
            runs[0], runs[2], runs[4]
        );
        runs[2]
    };

    let mut cold = Vec::new();
    for _ in 0..5 {
        let temp = TempDirGuard::new("windagent-ready-cold");
        let mut host = HostProcess::spawn(temp.path());
        host.initialize_with(&["workspace", "fs", "session"]);
        cold.push(measure(&mut host));
        host.close_input();
        let _ = host.wait_for_exit(Duration::from_secs(10));
    }

    let warm_profile = TempDirGuard::new("windagent-ready-warm");
    {
        let mut host = HostProcess::spawn(warm_profile.path());
        host.initialize_with(&["workspace", "fs", "session"]);
        measure(&mut host);
        host.close_input();
        let _ = host.wait_for_exit(Duration::from_secs(30));
    }
    let mut warm = Vec::new();
    for _ in 0..5 {
        let mut host = HostProcess::spawn(warm_profile.path());
        host.initialize_with(&["workspace", "fs", "session"]);
        warm.push(measure(&mut host));
        host.close_input();
        let _ = host.wait_for_exit(Duration::from_secs(30));
    }

    let cold_median = stats("cold profile", cold);
    let warm_median = stats("existing profile", warm);
    assert!(cold_median <= 3500.0 && warm_median <= 3500.0);
}

#[test]
fn m3b_rpc_methods_answer_stubs_under_capability_and_are_refused_without_it() {
    let temp = TempDirGuard::new("windagent-v3-m3b-router");
    let local_only = temp.path().to_str().expect("UTF-8 test directory");
    let mut host = HostProcess::spawn_with_env(
        temp.path(),
        &[("PATH", local_only), ("APPDATA", local_only)],
    );
    let init = host.initialize_with(&["schedules", "runs", "acp", "settings"]);
    let negotiated = init["result"]["capabilities"]
        .as_array()
        .expect("capabilities array");
    for cap in ["schedules", "runs", "acp"] {
        assert!(
            negotiated.iter().any(|item| item == cap),
            "missing capability {cap} in {init}"
        );
    }

    let schedule = json!({
        "name": "Nightly",
        "enabled": true,
        "paused": false,
        "trigger": { "type": "every", "every_seconds": 3600 },
        "workspace_id": "ws-1",
        "prompt": "Fix the failing tests"
    });

    let mut id = 10u64;
    let mut call = |host: &mut HostProcess, method: &str, params: Value| {
        let current = id;
        id += 1;
        host.request(current, method, params)
    };

    // On a fresh DB the real schedule/run lists are empty; approvals,
    // manager summary and ACP lists are still H0 stub defaults.
    for (method, params, field) in [
        ("schedule/list", json!({}), "schedules"),
        ("run/list", json!({}), "runs"),
        ("approvals/list", json!({}), "approvals"),
    ] {
        let res = call(&mut host, method, params);
        assert_eq!(res["result"][field], json!([]), "{method}: {res}");
    }

    // H3: acp/agents/list merges presets/registry/user configs. On a fresh
    // profile nothing is probed yet, and the agy preset stays disabled.
    let agents_res = call(&mut host, "acp/agents/list", json!({}));
    let agents = agents_res["result"]["agents"]
        .as_array()
        .expect("agents array");
    let by_id = |id: &str| {
        agents
            .iter()
            .find(|agent| agent["id"] == id)
            .unwrap_or_else(|| panic!("agent {id} missing from {agents_res}"))
    };
    let opencode = by_id("opencode").clone();
    assert_eq!(opencode["source"], "preset", "{opencode}");
    assert_eq!(opencode["enabled"], true, "{opencode}");
    assert_eq!(opencode["probed"], false, "{opencode}");
    let agy = by_id("agy").clone();
    assert_eq!(agy["source"], "preset", "{agy}");
    assert_eq!(agy["enabled"], false, "{agy}");
    assert_eq!(agy["probed"], false, "{agy}");

    // The delegation gate itself (schedule/upsert -> acp_not_probed) is asserted
    // with a real workspace in the schedule round-trip test below; here we only
    // check that the unprobed agy preset stays unprobed and disabled.
    let agents_after = call(&mut host, "acp/agents/list", json!({}));
    let agents_after = agents_after["result"]["agents"]
        .as_array()
        .expect("agents array after gate rejection");
    let agy_after = agents_after
        .iter()
        .find(|agent| agent["id"] == "agy")
        .expect("agy still listed");
    assert_eq!(agy_after["probed"], false, "{agy_after}");
    assert_eq!(agy_after["enabled"], false, "{agy_after}");

    let summary = call(&mut host, "manager/summary", json!({}));
    assert_eq!(summary["result"]["counts_by_state"], json!({}), "{summary}");
    assert!(
        summary["result"].get("background_budget").is_none(),
        "{summary}"
    );
    assert!(
        summary["result"].get("next_due_at_ms").is_none(),
        "{summary}"
    );

    // H3: acp/registry really fetches (or falls back to cache); with no
    // network and no cache the honest answer is registry_unavailable.
    let registry = call(&mut host, "acp/registry", json!({ "force_refresh": true }));
    assert_eq!(
        error_data_code(&registry),
        "registry_unavailable",
        "{registry}"
    );

    // H3: probing agy runs a real initialize handshake; reachability is
    // machine-dependent (R7 found no source evidence for `agy acp`).
    let probe = call(&mut host, "acp/agents/probe", json!({ "agent_id": "agy" }));
    assert_eq!(probe["result"]["agent_id"], "agy", "{probe}");
    let reachable = probe["result"]["reachable"]
        .as_bool()
        .expect("reachable flag");
    if reachable {
        assert!(probe["result"]["protocol_version"].is_number(), "{probe}");
    } else {
        assert!(
            probe["result"]["error"]
                .as_str()
                .is_some_and(|e| !e.is_empty()),
            "{probe}"
        );
    }

    // Unknown workspace/id lookups report not_found from the real H1
    // handlers (ws-1 was never opened); valid-workspace success paths
    // are covered by m3b_schedule_rpc_round_trip_with_known_workspace.
    for (method, params) in [
        ("schedule/upsert", json!({ "schedule": schedule.clone() })),
        ("schedule/remove", json!({ "schedule_id": "sched-1" })),
        ("schedule/run_now", json!({ "schedule_id": "sched-1" })),
        (
            "schedule/pause",
            json!({ "schedule_id": "sched-1", "paused": true }),
        ),
        ("run/get", json!({ "run_id": "run-1" })),
        ("run/cancel", json!({ "run_id": "run-1" })),
        ("run/retry", json!({ "run_id": "run-1" })),
        (
            "approvals/decide",
            json!({ "run_id": "run-1", "action_key": "k-1", "decision": "allow" }),
        ),
    ] {
        let res = call(&mut host, method, params);
        assert_eq!(
            error_data_code(&res),
            "not_found",
            "{method} stub should be not_found: {res}"
        );
    }

    // DTO + trigger validation: interval below one minute and unknown
    // run-state values are invalid_params.
    let mut too_fast = schedule.clone();
    too_fast["trigger"] = json!({ "type": "every", "every_seconds": 30 });
    let res = call(
        &mut host,
        "schedule/upsert",
        json!({ "schedule": too_fast }),
    );
    assert_eq!(error_data_code(&res), "invalid_params", "{res}");

    let res = call(&mut host, "run/list", json!({ "state": "bogus" }));
    assert_eq!(error_data_code(&res), "invalid_params", "{res}");

    let mut bad_params = json!({});
    bad_params
        .as_object_mut()
        .expect("object")
        .insert("unexpected_field".to_string(), json!(true));
    let res = call(&mut host, "schedule/list", bad_params);
    assert_eq!(error_data_code(&res), "invalid_params", "{res}");

    // background/set_enabled is the real narrow write (DES-G5-313).
    let res = call(
        &mut host,
        "background/set_enabled",
        json!({ "enabled": false }),
    );
    assert_eq!(res["result"], json!({ "enabled": false }), "{res}");
    let settings = call(&mut host, "settings/get", json!({}));
    assert_eq!(
        settings["result"]["settings"]["background"]["enabled"], false,
        "{settings}"
    );
    assert_eq!(
        settings["result"]["settings"]["background"]["max_parallel_runs"], 6,
        "{settings}"
    );
    assert_eq!(
        settings["result"]["settings"]["background"]["per_run_max_tokens"], 2_000_000,
        "{settings}"
    );
    let res = call(
        &mut host,
        "background/set_enabled",
        json!({ "enabled": true }),
    );
    assert_eq!(res["result"], json!({ "enabled": true }), "{res}");

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());

    // Without the negotiated capabilities every M3b method is refused.
    let mut bare = HostProcess::spawn(temp.path());
    bare.initialize_with(&["settings"]);
    for (bare_id, (method, params)) in (10u64..).zip([
        ("schedule/list", json!({})),
        ("run/list", json!({})),
        ("approvals/list", json!({})),
        ("manager/summary", json!({})),
        ("background/set_enabled", json!({ "enabled": true })),
        ("acp/registry", json!({})),
        ("acp/agents/list", json!({})),
        ("acp/agents/probe", json!({ "agent_id": "agy" })),
    ]) {
        let res = bare.request(bare_id, method, params);
        assert_eq!(
            error_data_code(&res),
            "capability_not_negotiated",
            "{method} without capability: {res}"
        );
    }
    bare.close_input();
    assert!(bare.wait_for_exit(Duration::from_secs(2)).is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_registry_fixture_is_exposed_in_registry_and_agent_list() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let temp = TempDirGuard::new("windagent-v3-acp-registry");
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).expect("create fixture PATH directory");
    fs::write(bin.join("fixture-local-acp.exe"), []).expect("local executable marker");
    fs::write(bin.join("npx.cmd"), "@echo off\r\n").expect("local runner marker");

    let platform = format!("windows-{}", std::env::consts::ARCH);
    let binary = |cmd: &str| {
        json!({"binary": {(&platform): {
            "archive": "https://example.invalid/fixture.zip",
            "sha256": "0072544b2a8bc9c8abbd866c7989bf41e70e8ff003b077acec8edbe63e7fe430",
            "cmd": cmd, "args": ["acp"]
        }}})
    };
    let fixture = json!({"version":"1.0.0", "extensions":[], "agents":[
        {"id":"fixture-local", "name":"Fixture Local", "distribution":binary("./fixture-local-acp.exe")},
        {"id":"antigravity-acp", "name":"Antigravity ACP", "distribution":binary("./agy_acp_server.exe")},
        {"id":"fixture-npx", "name":"Fixture Npx", "distribution":{"npx":{"package":"fixture-acp@1.2.3", "args":["--acp"]}}},
        {"id":"fixture-floating", "name":"Fixture Floating", "distribution":{"npx":{"package":"fixture-unpinned", "args":[]}}}
    ]}).to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture HTTP server");
    let url = format!("http://{}/registry.json", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), async move {
            let (stream, _) = listener.accept().await.expect("receive registry request");
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.expect("read request line");
            assert_eq!(line, "GET /registry.json HTTP/1.1\r\n");
            loop {
                line.clear();
                let count = stream.read_line(&mut line).await.expect("read request header");
                assert_ne!(count, 0, "truncated HTTP headers");
                if line == "\r\n" {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{fixture}",
                fixture.len()
            );
            stream.get_mut().write_all(response.as_bytes()).await.expect("send registry fixture");
        }).await.expect("serve registry fixture within timeout");
    });

    let mut host = HostProcess::spawn_with_env(
        temp.path(),
        &[
            ("WINDAGENT_ACP_REGISTRY_URL", &url),
            ("PATH", bin.to_str().unwrap()),
            ("APPDATA", temp.path().to_str().unwrap()),
        ],
    );
    host.initialize_with(&["acp"]);
    let registry = host.request(2, "acp/registry", json!({"force_refresh":true}));
    server.await.expect("fixture server finished");
    let agents = registry["result"]["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("{registry}"));
    assert_eq!(registry["result"]["stale"], false);
    assert!(registry["result"]["fetched_at_ms"].is_number());
    assert_eq!(agents.len(), 4);
    assert_eq!(agents[0]["id"], "fixture-local");
    assert_eq!(agents[0]["command"], "./fixture-local-acp.exe");
    assert!(
        agents[0]["description"]
            .as_str()
            .unwrap()
            .starts_with("available")
    );
    assert_eq!(agents[1]["id"], "antigravity-acp");
    assert_eq!(agents[1]["install_method"], "binary");
    let reason = agents[1]["description"].as_str().unwrap();
    assert!(reason.starts_with("needs_install"), "{reason}");
    assert!(reason.contains("https://example.invalid/fixture.zip") && reason.contains("SHA-256"));
    assert_eq!(agents[2]["command"], "npx");
    assert_eq!(agents[2]["args"], json!(["fixture-acp@1.2.3", "--acp"]));
    assert!(
        agents[3]["description"]
            .as_str()
            .unwrap()
            .contains("chưa ghim phiên bản chính xác")
    );

    // The single HTTP response has been consumed. The list uses the saved cache.
    let list = host.request(3, "acp/agents/list", json!({}));
    let listed = list["result"]["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"));
    for (id, available, reason) in [
        ("fixture-local", true, "available"),
        ("antigravity-acp", false, "needs_install"),
        ("fixture-npx", true, "available"),
        ("fixture-floating", false, "chưa ghim phiên bản chính xác"),
    ] {
        let agent = listed
            .iter()
            .find(|agent| agent["id"] == id)
            .unwrap_or_else(|| panic!("{id}: {list}"));
        assert_eq!(agent["source"], "registry");
        assert_eq!(agent["enabled"], available, "{agent}");
        assert_eq!(agent["probed"], false, "{agent}");
        assert!(agent["name"].as_str().unwrap().contains(reason), "{agent}");
    }
    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}

/// Finding 8: drive the real H1 schedule/run handlers over the wire
/// against a known workspace. H2 wired the executor, so background is
/// switched off here to keep deterministic store-level semantics (runs
/// stay queued until cancelled); retry-success is covered at scheduler
/// level by `retry_failed_run_resets_attempt_and_conflicts_on_queued`,
/// and real execution by the background_runs tests.
#[test]
fn m3b_schedule_rpc_round_trip_with_known_workspace() {
    let temp = TempDirGuard::new("windagent-v3-m3b-schedule");
    let mut host = HostProcess::spawn(temp.path());
    host.initialize_with(&["workspace", "schedules", "runs", "settings"]);

    let mut id = 10u64;
    let mut call = |host: &mut HostProcess, method: &str, params: Value| {
        let current = id;
        id += 1;
        host.request(current, method, params)
    };

    let disabled = call(
        &mut host,
        "background/set_enabled",
        json!({ "enabled": false }),
    );
    assert!(disabled.get("error").is_none(), "{disabled}");

    let ws_dir = temp.path().join("sched-ws");
    fs::create_dir_all(&ws_dir).expect("create workspace dir");
    let opened = call(
        &mut host,
        "workspace/open",
        json!({ "path": ws_dir.to_string_lossy() }),
    );
    assert!(opened.get("error").is_none(), "{opened}");
    let ws_id = opened["result"]["workspace_id"]
        .as_str()
        .expect("workspace_id")
        .to_string();

    let base_schedule = |prompt: &str| {
        json!({
            "name": "Nightly",
            "enabled": true,
            "paused": false,
            "trigger": { "type": "every", "every_seconds": 3600 },
            "workspace_id": ws_id,
            "prompt": prompt,
        })
    };

    // Invalid cron is invalid_params, checked before workspace lookup.
    let mut bad_cron = base_schedule("Fix the failing tests");
    bad_cron["trigger"] = json!({ "type": "cron", "expr": "61 * * * *", "timezone": "UTC" });
    let res = call(
        &mut host,
        "schedule/upsert",
        json!({ "schedule": bad_cron }),
    );
    assert_eq!(error_data_code(&res), "invalid_params", "{res}");

    // Delegation is refused until H3 probes agents (DES-G5-315).
    let mut delegated = base_schedule("Fix the failing tests");
    delegated["delegate_agents"] = json!(["agy"]);
    let res = call(
        &mut host,
        "schedule/upsert",
        json!({ "schedule": delegated }),
    );
    assert_eq!(error_data_code(&res), "acp_not_probed", "{res}");

    // Unknown workspace is not_found.
    let mut ghost = base_schedule("Fix the failing tests");
    ghost["workspace_id"] = json!("ws-unknown");
    let res = call(&mut host, "schedule/upsert", json!({ "schedule": ghost }));
    assert_eq!(error_data_code(&res), "not_found", "{res}");

    // A secret-shaped prompt upserts fine but carries a server warning.
    let saved = call(
        &mut host,
        "schedule/upsert",
        json!({ "schedule": base_schedule("deploy using api_key=my_secret_99") }),
    );
    assert!(saved.get("error").is_none(), "{saved}");
    let schedule_id = saved["result"]["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let warnings = saved["result"]["schedule"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|text| !text.is_empty())),
        "secret-shaped prompt must warn: {saved}"
    );
    assert!(
        saved["result"]["schedule"]["next_run_at_ms"].is_number(),
        "{saved}"
    );

    let listed = call(&mut host, "schedule/list", json!({ "workspace_id": ws_id }));
    assert_eq!(
        listed["result"]["schedules"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(
        listed["result"]["schedules"][0]["id"], schedule_id,
        "{listed}"
    );

    // run_now materializes one queued run; a second conflicts.
    let now = call(
        &mut host,
        "schedule/run_now",
        json!({ "schedule_id": schedule_id }),
    );
    assert!(now.get("error").is_none(), "{now}");
    assert_eq!(now["result"]["state"], "queued", "{now}");
    let run_id = now["result"]["run_id"]
        .as_str()
        .expect("run_id")
        .to_string();

    let again = call(
        &mut host,
        "schedule/run_now",
        json!({ "schedule_id": schedule_id }),
    );
    assert_eq!(error_data_code(&again), "run_state_conflict", "{again}");

    let runs = call(&mut host, "run/list", json!({ "schedule_id": schedule_id }));
    assert_eq!(
        runs["result"]["runs"].as_array().map(Vec::len),
        Some(1),
        "{runs}"
    );
    assert_eq!(runs["result"]["runs"][0]["id"], run_id, "{runs}");
    assert_eq!(runs["result"]["runs"][0]["state"], "queued", "{runs}");

    let detail = call(&mut host, "run/get", json!({ "run_id": run_id }));
    assert!(detail.get("error").is_none(), "{detail}");
    assert_eq!(detail["result"]["run"]["id"], run_id, "{detail}");
    assert_eq!(detail["result"]["run"]["state"], "queued", "{detail}");

    // Retry requires failed/interrupted; a queued run conflicts.
    let retry = call(&mut host, "run/retry", json!({ "run_id": run_id }));
    assert_eq!(error_data_code(&retry), "run_state_conflict", "{retry}");

    // Pause flips only the paused flag.
    let paused = call(
        &mut host,
        "schedule/pause",
        json!({ "schedule_id": schedule_id, "paused": true }),
    );
    assert!(paused.get("error").is_none(), "{paused}");
    assert_eq!(paused["result"]["paused"], true, "{paused}");
    let listed = call(&mut host, "schedule/list", json!({ "workspace_id": ws_id }));
    assert_eq!(listed["result"]["schedules"][0]["paused"], true, "{listed}");

    // Cancel terminates the run; cancel/retry afterwards conflict.
    let cancelled = call(&mut host, "run/cancel", json!({ "run_id": run_id }));
    assert!(cancelled.get("error").is_none(), "{cancelled}");
    assert_eq!(cancelled["result"]["state"], "cancelled", "{cancelled}");

    let recancel = call(&mut host, "run/cancel", json!({ "run_id": run_id }));
    assert_eq!(
        error_data_code(&recancel),
        "run_state_conflict",
        "{recancel}"
    );
    let retry = call(&mut host, "run/retry", json!({ "run_id": run_id }));
    assert_eq!(error_data_code(&retry), "run_state_conflict", "{retry}");

    let cancelled_runs = call(
        &mut host,
        "run/list",
        json!({ "schedule_id": schedule_id, "state": "cancelled" }),
    );
    assert_eq!(
        cancelled_runs["result"]["runs"].as_array().map(Vec::len),
        Some(1),
        "{cancelled_runs}"
    );

    // Removing the schedule empties the workspace list.
    let removed = call(
        &mut host,
        "schedule/remove",
        json!({ "schedule_id": schedule_id }),
    );
    assert!(removed.get("error").is_none(), "{removed}");
    let listed = call(&mut host, "schedule/list", json!({ "workspace_id": ws_id }));
    assert_eq!(listed["result"]["schedules"], json!([]), "{listed}");

    host.close_input();
    assert!(host.wait_for_exit(Duration::from_secs(2)).is_some());
}
