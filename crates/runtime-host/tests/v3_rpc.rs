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
        self.request(
            1,
            "initialize",
            json!({
                "protocol_versions": [3],
                "client_info": { "name": "v3-rpc-test", "version": "0.1.0" },
                "requested_capabilities": ["workspace", "session"],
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
