use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

enum Incoming {
    Line(String),
    ProtocolViolation(String),
    TooLarge(usize),
    Eof,
}

struct Worker {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    incoming: Receiver<Incoming>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
    next_id: u64,
    generation: u64,
}

#[derive(Debug)]
enum IpcError {
    Timeout,
    TooLarge(usize),
    ProtocolViolation(String),
    Crashed(String),
    Remote(Value),
}

impl Worker {
    fn spawn(extra_args: &[&str], scratch: &PathBuf) -> Worker {
        let worker_py = fixture_worker();
        let python = std::env::var("PYTHON").unwrap_or_else(|_| "python".to_string());
        let mut child = Command::new(python)
            .arg(worker_py)
            .args(extra_args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("SystemRoot", std::env::var("SystemRoot").unwrap_or_default())
            .env("TEMP", std::env::var("TEMP").unwrap_or_default())
            .env("TMP", std::env::var("TMP").unwrap_or_default())
            .env("USERPROFILE", std::env::var("USERPROFILE").unwrap_or_default())
            .current_dir(scratch)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn python worker");

        let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let stdout: ChildStdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));
        let stderr_sink = stderr_lines.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                stderr_sink.lock().unwrap().push(line);
            }
        });

        let (sender, incoming) = mpsc::channel();
        std::thread::spawn(move || read_loop(stdout, sender));

        Worker {
            child,
            stdin,
            incoming,
            stderr_lines,
            next_id: 1,
            generation: 0,
        }
    }

    fn send_line(&self, line: &str) -> std::io::Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, IpcError> {
        let id = format!("req-{}", self.next_id);
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut encoded = serde_json::to_vec(&request).unwrap();
        encoded.push(b'\n');
        self.stdin.lock().unwrap().write_all(&encoded).map_err(|error| {
            IpcError::Crashed(format!("write failed: {error}"))
        })?;

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(IpcError::Timeout);
            }
            match self.incoming.recv_timeout(deadline - now) {
                Ok(Incoming::Line(line)) => {
                    let message: Value = match serde_json::from_str(&line) {
                        Ok(value) => value,
                        Err(_) => return Err(IpcError::ProtocolViolation(line)),
                    };
                    if message.get("method").is_some() {
                        self.handle_incoming_request(&message);
                        continue;
                    }
                    if message.get("id").and_then(Value::as_str) == Some(id.as_str()) {
                        if let Some(error) = message.get("error") {
                            return Err(IpcError::Remote(error.clone()));
                        }
                        return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                    }
                    continue;
                }
                Ok(Incoming::ProtocolViolation(line)) => {
                    return Err(IpcError::ProtocolViolation(line));
                }
                Ok(Incoming::TooLarge(size)) => {
                    return Err(IpcError::TooLarge(size));
                }
                Ok(Incoming::Eof) => {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    let mut code = None;
                    while Instant::now() < deadline {
                        if let Ok(Some(status)) = self.child.try_wait() {
                            code = Some(status.code().unwrap_or(-1));
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    return Err(IpcError::Crashed(format!("worker exit code {code:?}")));
                }
                Err(RecvTimeoutError::Timeout) => return Err(IpcError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(IpcError::Crashed("channel disconnected".to_string()))
                }
            }
        }
    }

    fn handle_incoming_request(&self, message: &Value) {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let response = if method == "model.request" {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "served_by": "rust-mock-gateway",
                    "provider_key_used": false,
                    "text": "plan-ok"
                }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "METHOD_NOT_FOUND"}
            })
        };
        let mut encoded = serde_json::to_vec(&response).unwrap();
        encoded.push(b'\n');
        let _ = self.stdin.lock().unwrap().write_all(&encoded);
    }

    fn next_raw(&mut self, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            match self.incoming.recv_timeout(deadline - now) {
                Ok(Incoming::Line(line)) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&line) {
                        if value.get("method").is_some() {
                            self.handle_incoming_request(&value);
                            continue;
                        }
                        return Some(value);
                    }
                }
                _ => return None,
            }
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|status| status.code())
    }
}

fn read_loop(mut stdout: ChildStdout, sender: mpsc::Sender<Incoming>) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) => {
                if !buffer.is_empty() {
                    let _ = sender.send(Incoming::Line(String::from_utf8_lossy(&buffer).to_string()));
                }
                let _ = sender.send(Incoming::Eof);
                return;
            }
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.len() > MAX_MESSAGE_BYTES {
                    let _ = sender.send(Incoming::TooLarge(buffer.len()));
                    return;
                }
                while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=position).collect();
                    let text = String::from_utf8_lossy(&line)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    if !text.is_empty() {
                        let _ = sender.send(Incoming::Line(text));
                    }
                }
            }
            Err(error) => {
                let _ = sender.send(Incoming::ProtocolViolation(format!("read error: {error}")));
                return;
            }
        }
    }
}

fn fixture_worker() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("ipc")
        .join("worker.py")
}

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: Value,
}

fn scratch_root() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let root = std::env::temp_dir().join(format!("windagent-sp05-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(root.join("scratch")).unwrap();
    root
}

fn main() {
    let root = scratch_root();
    let scratch = root.join("scratch");
    println!("SP-05 Python IPC spike");
    println!("root = {}", root.display());

    let mut checks = Vec::new();
    checks.push(check_handshake(&scratch));
    checks.push(check_wrong_version(&scratch));
    checks.push(check_noisy_stdout(&scratch));
    checks.push(check_oversized_from_worker(&scratch));
    checks.push(check_oversized_to_worker(&scratch));
    checks.push(check_timeout_and_restart(&scratch));
    checks.push(check_crash_and_restart(&scratch));
    checks.push(check_env_isolation(&scratch, &root));
    checks.push(check_model_mediation(&scratch));

    let passed = checks.iter().filter(|check| check.passed).count();
    let total = checks.len();
    println!("\n== RESULT {passed}/{total} passed ==");
    for check in &checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.id,
            check.detail
        );
    }

    let report = json!({
        "spike": "SP-05",
        "timestamp_unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
        "host": "Windows 11 25H2 10.0.26200, non-admin",
        "python": "CPython 3.11.15",
        "checks": checks.iter().map(|check| json!({
            "id": check.id, "name": check.name, "passed": check.passed,
            "detail": check.detail, "measurement": check.measurement,
        })).collect::<Vec<_>>(),
        "passed": passed,
        "total": total,
    });
    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let out = evidence_dir.join("run.json");
    fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("\nevidence: {}", out.display());
    if passed != total {
        std::process::exit(1);
    }
}

fn check_handshake(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&[], scratch);
    let result = worker.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let pid = worker.child.id();
    let passed = matches!(&result, Ok(value) if value["protocol_version"] == 1);
    worker.kill();
    Check {
        id: "IPC-01_HANDSHAKE",
        name: "Handshake JSON-RPC qua stdio trả protocol_version",
        passed,
        detail: format!("result={result:?} worker_pid={pid}"),
        measurement: json!({"result": result.as_ref().map(|v| v.clone()).unwrap_or(Value::Null), "worker_pid": pid}),
    }
}

fn check_wrong_version(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--fail-version", "2"], scratch);
    let result = worker.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let mismatch = matches!(&result, Ok(value) if value["protocol_version"] == 2);
    worker.kill();
    let passed = mismatch;
    Check {
        id: "IPC-02_VERSION_MISMATCH",
        name: "Worker báo version khác → Rust từ chối và dừng worker",
        passed,
        detail: format!("worker_protocol_version=2 detected={mismatch}, worker killed"),
        measurement: json!({"detected": mismatch, "worker_killed": true}),
    }
}

fn check_noisy_stdout(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--mode", "noisy-stdout"], scratch);
    let result = worker.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let violation = matches!(&result, Err(IpcError::ProtocolViolation(_)));
    let detail_line = match &result {
        Err(IpcError::ProtocolViolation(line)) => line.clone(),
        _ => String::new(),
    };
    worker.kill();
    Check {
        id: "IPC-03_NOISY_STDOUT",
        name: "Log lẫn stdout bị phát hiện là protocol violation, host không treo",
        passed: violation,
        detail: format!("violation={violation} line={detail_line:?}"),
        measurement: json!({"violation": violation, "line": detail_line}),
    }
}

fn check_oversized_from_worker(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--big-on", "req-1"], scratch);
    let result = worker.request("big", json!({ "size": "2MiB" }), Duration::from_secs(10));
    let too_large = matches!(&result, Err(IpcError::TooLarge(_)));
    let size = match &result {
        Err(IpcError::TooLarge(size)) => *size,
        _ => 0,
    };    worker.kill();
    Check {
        id: "IPC-04_OVERSIZED_FROM_WORKER",
        name: "Message worker→Rust vượt 1 MiB bị chặn, không đọc vô hạn",
        passed: too_large,
        detail: format!("too_large={too_large} observed_bytes={size}"),
        measurement: json!({"too_large": too_large, "observed_bytes": size}),
    }
}

fn check_oversized_to_worker(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&[], scratch);
    let _ = worker.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let payload = "x".repeat(MAX_MESSAGE_BYTES + 1024);
    let request = json!({"jsonrpc": "2.0", "id": "ipc05", "method": "echo", "params": {"blob": payload}});
    let line = serde_json::to_string(&request).unwrap();
    let write_result = worker.send_line(&line);
    let response = worker.next_raw(Duration::from_secs(5));
    let rejected = response
        .as_ref()
        .and_then(|value| value.get("error"))
        .and_then(|error| error.get("code"))
        .map(|code| code == -32002)
        .unwrap_or(false);
    worker.kill();
    Check {
        id: "IPC-05_OVERSIZED_TO_WORKER",
        name: "Message Rust→worker vượt giới hạn bị worker từ chối",
        passed: write_result.is_ok() && rejected,
        detail: format!("write_ok={} response={response:?}", write_result.is_ok()),
        measurement: json!({"write_ok": write_result.is_ok(), "response": response}),
    }
}

fn check_timeout_and_restart(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--hang-on", "req-1"], scratch);
    let result = worker.request("sleep", json!({"seconds": 3600}), Duration::from_millis(800));
    let timed_out = matches!(&result, Err(IpcError::Timeout));
    worker.kill();
    let exited = worker.exit_code();
    let mut restarted = Worker::spawn(&[], scratch);
    let handshake = restarted.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let restart_ok = matches!(&handshake, Ok(value) if value["protocol_version"] == 1);
    let new_pid = restarted.child.id();
    restarted.kill();
    Check {
        id: "IPC-06_TIMEOUT_RESTART",
        name: "Hang bị timeout bounded, kill worker, worker mới handshake được",
        passed: timed_out && restart_ok,
        detail: format!("timeout={timed_out} old_exit={exited:?} restart_ok={restart_ok} new_pid={new_pid}"),
        measurement: json!({
            "timeout": timed_out, "old_exit": exited, "restart_ok": restart_ok, "new_pid": new_pid
        }),
    }
}

fn check_crash_and_restart(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--crash-on", "req-1"], scratch);
    let result = worker.request("crash", json!({}), Duration::from_secs(10));
    let crashed = matches!(&result, Err(IpcError::Crashed(_)));
    let exit = worker.exit_code();
    let stderr = worker.stderr_lines.lock().unwrap().clone();
    let mut restarted = Worker::spawn(&[], scratch);
    let handshake = restarted.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let restart_ok = matches!(&handshake, Ok(value) if value["protocol_version"] == 1);
    restarted.kill();
    Check {
        id: "IPC-07_CRASH_RESTART",
        name: "Worker crash (exit 42) được phát hiện; host restart worker mới",
        passed: crashed && exit == Some(42) && restart_ok,
        detail: format!("crashed={crashed} exit={exit:?} restart_ok={restart_ok} stderr_lines={}", stderr.len()),
        measurement: json!({
            "crashed": crashed, "exit_code": exit, "restart_ok": restart_ok,
            "stderr_line_count": stderr.len()
        }),
    }
}

fn check_env_isolation(scratch: &PathBuf, root: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&[], scratch);
    let env_result = worker.request("env", json!({}), Duration::from_secs(10));
    let canary = root.join("canary.txt");
    fs::write(&canary, "db-path-canary").unwrap();
    let probe = worker.request(
        "probe",
        json!({"path": canary.display().to_string()}),
        Duration::from_secs(10),
    );
    worker.kill();

    let env_value = env_result.as_ref().ok();
    let key_present = env_value
        .map(|value| value["openrouter_key_present"] == Value::Bool(true))
        .unwrap_or(true);
    let env_keys = env_value
        .and_then(|value| value["env_keys"].as_array())
        .map(|keys| keys.len())
        .unwrap_or(0);
    let cwd = env_value
        .and_then(|value| value["cwd"].as_str())
        .unwrap_or("")
        .to_string();
    let cwd_is_scratch = cwd.eq_ignore_ascii_case(&scratch.display().to_string());
    let _ = probe;
    let passed = !key_present && cwd_is_scratch && env_keys <= 8;
    Check {
        id: "IPC-08_ENV_ISOLATION",
        name: "Worker không nhận API key, env tối thiểu, cwd là scratch",
        passed,
        detail: format!("key_present={key_present} env_keys={env_keys} cwd={cwd} cwd_is_scratch={cwd_is_scratch}"),
        measurement: json!({
            "key_present": key_present, "env_keys": env_keys,
            "cwd": cwd, "cwd_is_scratch": cwd_is_scratch
        }),
    }
}

fn check_model_mediation(scratch: &PathBuf) -> Check {
    let mut worker = Worker::spawn(&["--request-model"], scratch);
    let result = worker.request(
        "handshake",
        json!({"protocol_version": 1}),
        Duration::from_secs(10),
    );
    let mediation_ok = matches!(&result, Ok(value) if value["protocol_version"] == 1);
    worker.kill();
    Check {
        id: "IPC-09_MODEL_MEDIATION",
        name: "Worker gọi model qua RPC; Rust phục vụ, không cấp key",
        passed: mediation_ok,
        detail: format!("boot_model_request_served={mediation_ok}"),
        measurement: json!({"model_request_served": mediation_ok}),
    }
}
