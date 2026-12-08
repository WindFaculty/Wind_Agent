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
        let config = root.join("config");
        let data = root.join("data");
        let logs = root.join("logs");
        for directory in [&config, &data, &logs] {
            fs::create_dir_all(directory).expect("create host directories");
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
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
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn runtime host");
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
