//! E2E WHP thật cho P0a (`TC-G7-001`): boot một microVM tạm bằng gói NVX,
//! chép binary `windagent-guest-runtime` (`x86_64-unknown-linux-musl`) vào thư
//! mục `work\` chia sẻ, chạy `--version` và `selftest` trong guest (có cả bước
//! gọi HTTP tới cổng gateway loopback giả lập trên host qua `reqwest`/rustls),
//! kiểm tra JSON từng bước đều `ok: true`, sau đó dừng và xóa sạch phiên tạm.
//!
//! Đường dẫn binary lấy từ biến môi trường `WINDAGENT_GUEST_RUNTIME_BIN`; nếu
//! chưa đặt thì test bỏ qua có thông báo. Chạy bằng:
//! ```powershell
//! $env:WINDAGENT_GUEST_RUNTIME_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guest-runtime"
//! cargo test -p windagent-vm --test guest_runtime_e2e -- --ignored --nocapture
//! ```

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

const BIN_ENV: &str = "WINDAGENT_GUEST_RUNTIME_BIN";

/// RAII dọn dẹp phiên tạm: dù test panic ở bước nào thì OpenVMM vẫn bị kill,
/// thư mục phiên tạm bị xóa và gốc dữ liệu tạm bị gỡ.
struct GuestE2eGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for GuestE2eGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        let _ = std::fs::remove_dir_all(&self.root.data_root);
    }
}

/// Server HTTP loopback tối giản trên host để xác minh guest gọi được cổng
/// gateway qua `reqwest` (rustls) khi `VmSpec::gateway_port` được mở.
struct LocalGatewayStub {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalGatewayStub {
    fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("guest-e2e-gateway-stub".to_string())
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 1024];
                            let _ = stream.read(&mut buf);
                            let response = "HTTP/1.1 200 OK\r\n\
                                Content-Type: application/json\r\n\
                                Content-Length: 11\r\n\
                                Connection: close\r\n\r\n\
                                {\"ok\":true}";
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            port,
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for LocalGatewayStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn assert_no_openvmm_for_dir(dir: &Path) {
    #[cfg(not(windows))]
    {
        let _ = dir;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let needle = dir.display().to_string().replace('/', "\\").to_lowercase();
        for _ in 0..20 {
            let mut cmd = std::process::Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process -Filter \"Name = 'openvmm.exe'\" | ForEach-Object { $_.CommandLine }",
            ]);
            cmd.creation_flags(0x0800_0000);
            let output = match cmd.output() {
                Ok(output) => output,
                Err(e) => {
                    eprintln!("bỏ qua kiểm tra openvmm.exe (không chạy được powershell): {e}");
                    return;
                }
            };
            let text = String::from_utf8_lossy(&output.stdout)
                .replace('/', "\\")
                .to_lowercase();
            if !text.contains(&needle) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        panic!(
            "vẫn còn openvmm.exe trỏ tới thư mục phiên đã xóa: {}",
            dir.display()
        );
    }
}

#[test]
#[ignore = "E2E WHP thật (TC-G7-001): cần Hypervisor Platform, gói nvx và WINDAGENT_GUEST_RUNTIME_BIN"]
fn guest_runtime_selftest_in_vm() {
    let bin_raw = match std::env::var(BIN_ENV) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            eprintln!(
                "bỏ qua guest_runtime_e2e: chưa đặt biến môi trường {BIN_ENV} trỏ tới binary Linux musl."
            );
            return;
        }
    };
    let bin_path = PathBuf::from(bin_raw.trim());
    assert!(
        bin_path.is_file(),
        "không tìm thấy binary {BIN_ENV} tại {}",
        bin_path.display()
    );

    let smoke_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
    let runtime_root = VmRoot::resolve_package_root(Path::new(&smoke_root));
    let data_root = std::env::temp_dir().join(format!(
        "windagent-g7-p0a-data-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, runtime_root);
    eprintln!(
        "guest_runtime_e2e: bin = {}, data_root = {}, runtime_root = {}",
        bin_path.display(),
        root.data_root.display(),
        root.runtime_root.display()
    );

    let manager = VmManager::new(root.clone());
    match manager.probe() {
        windagent_vm::runtime::ProbeResult::Available => {}
        windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
            eprintln!("bỏ qua guest_runtime_e2e (WHP/NVX không sẵn sàng): {reason}");
            return;
        }
    }

    let sid = "g7p0a";
    let _guard = GuestE2eGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    let gateway_stub = LocalGatewayStub::start().expect("khởi động gateway stub loopback");
    let gateway_url = format!("http://10.0.0.1:{}/health", gateway_stub.port);
    eprintln!("guest_runtime_e2e: gateway stub = {gateway_url}");

    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("tạo thư mục phiên tạm");
    let staged_bin = paths.work_dir().join("windagent-guest-runtime");
    std::fs::copy(&bin_path, &staged_bin).expect("chép binary vào thư mục work chia sẻ");

    let spec = VmSpec {
        gateway_port: Some(gateway_stub.port),
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let started = std::time::Instant::now();
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!(
        "boot+ready: {:?} state={} pid={:?}",
        started.elapsed(),
        status.state.as_str(),
        status.pid
    );
    assert_eq!(status.state.as_str(), "running");

    // 1) Kiểm tra `--version` trong guest.
    let ver = manager
        .exec(
            sid,
            "chmod +x /tmp/work/windagent-guest-runtime && /tmp/work/windagent-guest-runtime --version",
            "/tmp/work",
            Duration::from_secs(120),
            &|| false,
        )
        .expect("exec --version");
    let ver_stdout = String::from_utf8_lossy(&ver.stdout).into_owned();
    let ver_stderr = String::from_utf8_lossy(&ver.stderr).into_owned();
    eprintln!(
        "exec[--version] exit={:?} stdout={ver_stdout:?} stderr={ver_stderr:?}",
        ver.exit_code
    );
    assert_eq!(ver.exit_code, Some(0), "stderr: {ver_stderr}");
    assert!(
        ver_stdout.contains("windagent-guest-runtime "),
        "đầu ra --version không đúng: {ver_stdout:?}"
    );

    // 2) Chạy `selftest --gateway-url ...` trong guest và xác minh mọi bước JSON đều `ok: true`.
    let cmd = format!("/tmp/work/windagent-guest-runtime selftest --gateway-url {gateway_url}");
    let out = manager
        .exec(sid, &cmd, "/tmp/work", Duration::from_secs(120), &|| false)
        .expect("exec selftest");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    eprintln!(
        "exec[selftest] exit={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.exit_code
    );
    assert_eq!(
        out.exit_code,
        Some(0),
        "selftest thoát lỗi: stdout={stdout} stderr={stderr}"
    );

    let steps: Vec<Value> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|err| panic!("dòng không phải JSON hợp lệ ({err}): {line}"))
        })
        .collect();
    assert!(
        !steps.is_empty(),
        "selftest không in bước JSON nào: {stdout:?}"
    );

    let mut seen = Vec::new();
    for step in &steps {
        let name = step["step"]
            .as_str()
            .unwrap_or_else(|| panic!("thiếu trường step: {step}"));
        let ok = step["ok"]
            .as_bool()
            .unwrap_or_else(|| panic!("thiếu trường ok: {step}"));
        let detail = step["detail"]
            .as_str()
            .unwrap_or_else(|| panic!("thiếu trường detail: {step}"));
        assert!(ok, "bước `{name}` thất bại trong guest: {detail}");
        seen.push(name.to_string());
    }
    for required in ["version", "sqlite", "workspace", "agent", "gateway"] {
        assert!(
            seen.iter().any(|s| s == required),
            "thiếu bước bắt buộc `{required}` trong kết quả selftest: {seen:?}"
        );
    }
    let gateway_step = steps
        .iter()
        .find(|s| s["step"].as_str() == Some("gateway"))
        .expect("gateway step");
    assert!(
        gateway_step["detail"]
            .as_str()
            .is_some_and(|d| d.contains("HTTP 200")),
        "bước gateway không nhận HTTP 200: {gateway_step}"
    );

    // 3) Dừng êm và xóa sạch phiên tạm.
    let stopped = manager.stop(sid, Duration::from_secs(120)).expect("stop");
    eprintln!("sau stop: state={}", stopped.state.as_str());
    manager.delete(sid, true).expect("delete phiên tạm");
    assert!(!paths.dir().exists(), "thư mục phiên tạm phải bị xóa");
    assert_no_openvmm_for_dir(&paths.dir());
    eprintln!("GUEST_RUNTIME_E2E_OK");
}

/// Server HTTP loopback giả lập OpenAI `/v1/chat/completions` (SSE) cho E2E P4.
/// Yêu cầu mọi call từ guest phải mang đúng `Bearer <expected_token>`, tuần tự
/// trả về các SSE script đã chuẩn bị và lưu lại toàn bộ request body để test kiểm tra.
struct LocalOpenAiMockServer {
    port: u16,
    stop: Arc<AtomicBool>,
    bodies: Arc<std::sync::Mutex<Vec<String>>>,
    auth_failures: Arc<std::sync::atomic::AtomicUsize>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalOpenAiMockServer {
    fn start(expected_token: &str, scripts: Vec<String>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let bodies_bg = Arc::clone(&bodies);
        let auth_failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let auth_failures_bg = Arc::clone(&auth_failures);
        let expected = format!("bearer {}", expected_token.to_ascii_lowercase());
        let handle = std::thread::Builder::new()
            .name("guest-e2e-openai-mock".to_string())
            .spawn(move || {
                let mut call_index = 0usize;
                while !flag.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            let raw = read_http_request(&mut stream);
                            let (head, body) = split_http_request(&raw);
                            let authorized = head.lines().any(|line| {
                                line.split_once(':').is_some_and(|(k, v)| {
                                    k.trim().eq_ignore_ascii_case("authorization")
                                        && v.trim().to_ascii_lowercase() == expected
                                })
                            });
                            if !authorized {
                                auth_failures_bg.fetch_add(1, Ordering::SeqCst);
                                let resp = "HTTP/1.1 401 Unauthorized\r\n\
                                    Content-Length: 12\r\n\
                                    Connection: close\r\n\r\n\
                                    unauthorized";
                                let _ = stream.write_all(resp.as_bytes());
                                let _ = stream.flush();
                                continue;
                            }
                            if let Ok(mut guard) = bodies_bg.lock() {
                                guard.push(body);
                            }
                            let sse = scripts
                                .get(call_index)
                                .cloned()
                                .unwrap_or_else(|| sse_text_chunk("Hoan tat mac dinh."));
                            call_index += 1;
                            let header = format!(
                                "HTTP/1.1 200 OK\r\n\
                                 Content-Type: text/event-stream\r\n\
                                 Cache-Control: no-cache\r\n\
                                 Content-Length: {}\r\n\
                                 Connection: close\r\n\r\n",
                                sse.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(sse.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            port,
            stop,
            bodies,
            auth_failures,
            handle: Some(handle),
        })
    }
}

impl Drop for LocalOpenAiMockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                data.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let head = String::from_utf8_lossy(&data[..pos]);
                    for line in head.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && data.len() >= end + content_len
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    data
}

fn split_http_request(raw: &[u8]) -> (String, String) {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        let head = String::from_utf8_lossy(&raw[..pos]).into_owned();
        let body = String::from_utf8_lossy(&raw[pos + 4..]).into_owned();
        (head, body)
    } else {
        (String::from_utf8_lossy(raw).into_owned(), String::new())
    }
}

fn sse_tool_chunk(call_id: &str, tool: &str, args_json: &str) -> String {
    let c1 = serde_json::json!({
        "id": "cmpl-e2e-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": tool,
                        "arguments": args_json
                    }
                }]
            },
            "finish_reason": null
        }]
    });
    let c2 = serde_json::json!({
        "id": "cmpl-e2e-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

fn sse_text_chunk(text: &str) -> String {
    let c1 = serde_json::json!({
        "id": "cmpl-e2e-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "content": text
            },
            "finish_reason": null
        }]
    });
    let c2 = serde_json::json!({
        "id": "cmpl-e2e-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

#[test]
#[ignore = "E2E WHP thật (P4 / TC-G7-010): cần Hypervisor Platform, gói nvx và WINDAGENT_GUEST_RUNTIME_BIN"]
fn guest_runtime_serve_full_turn_in_vm() {
    let bin_raw = match std::env::var(BIN_ENV) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            eprintln!(
                "bỏ qua guest_runtime_serve_full_turn_in_vm: chưa đặt {BIN_ENV} trỏ tới binary Linux musl."
            );
            return;
        }
    };
    let bin_path = PathBuf::from(bin_raw.trim());
    assert!(
        bin_path.is_file(),
        "không tìm thấy binary {BIN_ENV} tại {}",
        bin_path.display()
    );

    let smoke_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
    let runtime_root = VmRoot::resolve_package_root(Path::new(&smoke_root));
    let data_root = std::env::temp_dir().join(format!(
        "windagent-g7-p4-data-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, runtime_root);
    let manager = VmManager::new(root.clone());
    match manager.probe() {
        windagent_vm::runtime::ProbeResult::Available => {}
        windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
            eprintln!(
                "bỏ qua guest_runtime_serve_full_turn_in_vm (WHP/NVX không sẵn sàng): {reason}"
            );
            return;
        }
    }

    let sid = "g7p4";
    let _guard = GuestE2eGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    let lease_token = "g7p4-ephemeral-lease-token-only";
    let write_args = serde_json::to_string(&serde_json::json!({
        "path": "guest_note.txt",
        "content": "tao tu guest-runtime trong VM\n",
    }))
    .expect("write_file args");
    let cmd_args = serde_json::to_string(&serde_json::json!({
        "command": "apt-get --version | head -n 1 && printf 'GUEST_UID=%s\\n' \"$(id -u)\" && cat guest_note.txt",
    }))
    .expect("run_command args");
    let pwsh_args = serde_json::to_string(&serde_json::json!({
        "command": "Write-Output nope",
        "shell": "pwsh",
    }))
    .expect("pwsh args");

    let mock = LocalOpenAiMockServer::start(
        lease_token,
        vec![
            sse_tool_chunk("call_write_1", "write_file", &write_args),
            sse_tool_chunk("call_cmd_1", "run_command", &cmd_args),
            sse_tool_chunk("call_pwsh_1", "run_command", &pwsh_args),
            sse_text_chunk("Da tao guest_note.txt, chay bash va xac nhan tu choi pwsh thanh cong."),
        ],
    )
    .expect("start mock OpenAI server");

    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("tạo thư mục phiên tạm");
    let staged_bin = paths.work_dir().join("windagent-guest-runtime");
    std::fs::copy(&bin_path, &staged_bin).expect("chép binary vào thư mục work chia sẻ");

    let spec = VmSpec {
        gateway_port: Some(mock.port),
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    assert_eq!(status.state.as_str(), "running");

    // Chép binary sang `/tmp/windagent-guest-runtime` trong guest để chạy độc lập khỏi share,
    // và chọn thư mục gốc phiên (`/agents/<sid>` nếu rootfs ghi được như P3, ngược lại
    // dự phòng `/tmp/agents/<sid>` trên image G6 có `/` chỉ đọc).
    let prep = manager
        .exec(
            sid,
            &format!(
                "cp /tmp/work/windagent-guest-runtime /tmp/windagent-guest-runtime && \
                 chmod +x /tmp/windagent-guest-runtime && \
                 if mkdir -p /agents/{sid} 2>/dev/null; then echo /agents/{sid}; else mkdir -p /tmp/agents/{sid} && echo /tmp/agents/{sid}; fi"
            ),
            "/",
            Duration::from_secs(60),
            &|| false,
        )
        .expect("prep binary");
    assert_eq!(
        prep.exit_code,
        Some(0),
        "prep lỗi: {}",
        String::from_utf8_lossy(&prep.stderr)
    );
    let guest_root = String::from_utf8_lossy(&prep.stdout).trim().to_string();
    assert!(!guest_root.is_empty(), "không xác định được guest_root");
    eprintln!("guest_runtime_serve_full_turn_in_vm: guest_root = {guest_root}");

    // Chạy `windagent-guest-runtime serve --session g7p4 --root /agents/g7p4`
    // qua `exec_with` có stdin tương tác JSON-RPC từng bước.
    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocol_version": 1,
            "session_id": sid,
            "model_ref": { "provider_id": "openai", "model_id": "mock-e2e" },
            "title": "E2E P4 Guest Runtime",
            "mode": "normal",
            "settings": { "max_steps": 10, "command_timeout_s": 60 },
            "gateway": {
                "base_url": format!("http://10.0.0.1:{}/v1", mock.port),
                "token": lease_token,
                "protocol": "openai_chat"
            },
            "context_files": [
                { "path": "AGENTS.md", "content": "# Guest E2E\n" }
            ],
            "resume": false
        }
    });
    let turn_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "turn/start",
        "params": {
            "prompt": "Tạo tệp guest_note.txt rồi chạy lệnh kiểm tra id -u"
        }
    });
    let events_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "events/since",
        "params": { "seq": 0 }
    });
    let shutdown_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "shutdown",
        "params": { "graceful": true }
    });

    let pending_stdin =
        std::cell::RefCell::new(std::collections::VecDeque::<(Vec<u8>, bool)>::new());
    pending_stdin
        .borrow_mut()
        .push_back((format!("{init_req}\n").into_bytes(), false));
    let mut control_seq = 0u64;
    let mut stdout_buf = String::new();
    let mut stderr_buf = String::new();
    let mut received_updates: Vec<Value> = Vec::new();
    let mut replay_events: Option<Vec<Value>> = None;
    let mut turn_completed_state: Option<String> = None;
    let mut init_ok = false;
    let mut shutdown_ok = false;

    let mut on_output = |is_stderr: bool, chunk: &[u8]| {
        if is_stderr {
            stderr_buf.push_str(&String::from_utf8_lossy(chunk));
            return;
        }
        stdout_buf.push_str(&String::from_utf8_lossy(chunk));
        while let Some(pos) = stdout_buf.find('\n') {
            let line = stdout_buf[..pos].trim().to_string();
            stdout_buf.drain(..=pos);
            if line.is_empty() {
                continue;
            }
            let frame: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("dòng stdout không phải JSON ({e}): {line:?}"));
            if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                assert!(frame.get("error").is_none(), "RPC id={id} trả lỗi: {frame}");
                match id {
                    1 => {
                        init_ok = true;
                        pending_stdin
                            .borrow_mut()
                            .push_back((format!("{turn_req}\n").into_bytes(), false));
                    }
                    2 => {
                        assert!(frame["result"]["turn_id"].as_str().is_some());
                    }
                    3 => {
                        replay_events = frame["result"]["events"].as_array().cloned();
                        pending_stdin
                            .borrow_mut()
                            .push_back((format!("{shutdown_req}\n").into_bytes(), true));
                    }
                    4 => {
                        shutdown_ok = frame["result"]["ok"].as_bool() == Some(true);
                    }
                    _ => {}
                }
            } else if let Some(method) = frame.get("method").and_then(Value::as_str)
                && matches!(method, "session/update" | "workspace/update")
            {
                received_updates.push(frame.clone());
                if method == "session/update"
                    && frame["params"]["notification"]["update"]["type"].as_str()
                        == Some("turn_completed")
                {
                    turn_completed_state = frame["params"]["notification"]["update"]["state"]
                        .as_str()
                        .map(str::to_string);
                    pending_stdin
                        .borrow_mut()
                        .push_back((format!("{events_req}\n").into_bytes(), false));
                }
            }
        }
    };
    let mut on_tick = || {};
    let mut poll_control = || -> Option<(u64, windagent_vm::ExecCommand)> {
        let (data, close) = pending_stdin.borrow_mut().pop_front()?;
        control_seq += 1;
        Some((
            control_seq,
            windagent_vm::ExecCommand::Stdin {
                data,
                close,
                deadline: std::time::Instant::now() + Duration::from_secs(10),
            },
        ))
    };
    let mut on_control_result = |id: u64, res: windagent_vm::ExecCommandResult| {
        if let windagent_vm::ExecCommandResult::Stdin { result: Err(err) } = res {
            panic!("ghi stdin thất bại cho control id={id}: {err}");
        }
    };
    let mut hooks = windagent_vm::ExecHooks {
        cancelled: &|| false,
        on_output: &mut on_output,
        on_tick: &mut on_tick,
        poll_control: &mut poll_control,
        on_control_result: &mut on_control_result,
    };

    let serve_cmd =
        format!("/tmp/windagent-guest-runtime serve --session {sid} --root {guest_root}");
    let serve_out = manager
        .exec_with(sid, &serve_cmd, "/", Duration::from_secs(180), &mut hooks)
        .expect("exec_with serve");
    eprintln!(
        "exec[serve] exit={:?} updates={} stderr={stderr_buf}",
        serve_out.exit_code,
        received_updates.len()
    );
    assert_eq!(
        serve_out.exit_code,
        Some(0),
        "serve thoát lỗi: {stderr_buf}"
    );
    assert!(init_ok, "initialize chưa thành công");
    assert_eq!(turn_completed_state.as_deref(), Some("completed"));
    assert!(shutdown_ok, "shutdown chưa trả ok=true");
    assert_eq!(
        mock.auth_failures.load(Ordering::SeqCst),
        0,
        "có request từ guest không gửi đúng lease token"
    );

    // Kiểm tra dãy seq tăng nghiêm ngặt và khớp với `events/since { seq: 0 }`.
    let mut prev_seq = 0u64;
    for ev in &received_updates {
        let seq = ev["params"]["seq"].as_u64().expect("seq");
        assert!(
            seq > prev_seq,
            "seq không tăng nghiêm ngặt: {prev_seq} -> {seq}"
        );
        prev_seq = seq;
    }
    let replay = replay_events.expect("events/since result");
    assert_eq!(replay.len(), received_updates.len());

    // Kiểm tra kết quả tool `run_command` gửi về model chứa đầu ra `apt-get --version`,
    // `GUEST_UID=...`, nội dung `guest_note.txt`, và `pwsh` bị từ chối rõ bằng tiếng Việt.
    let recorded_bodies = mock.bodies.lock().expect("bodies").clone();
    assert!(
        recorded_bodies.len() >= 4,
        "kỳ vọng >= 4 model calls (write_file, run_command bash, run_command pwsh, final), thực tế {}",
        recorded_bodies.len()
    );
    let final_body = &recorded_bodies[3];
    assert!(
        final_body.contains("apt "),
        "kết quả run_command phải chứa đầu ra `apt-get --version`, body={final_body}"
    );
    assert!(
        final_body.contains("GUEST_UID="),
        "kết quả run_command phải chứa `GUEST_UID=`, body={final_body}"
    );
    if !final_body.contains("GUEST_UID=0") {
        eprintln!(
            "lưu ý: image NVX G6 hiện chạy VmManager::exec dưới uid non-root (P3 sẽ cấp root cho guestd)."
        );
    }
    assert!(
        final_body.contains("tao tu guest-runtime trong VM"),
        "run_command phải đọc được tệp write_file vừa tạo"
    );
    assert!(
        final_body.contains("không hỗ trợ pwsh"),
        "run_command với shell=pwsh phải trả lỗi tiếng Việt rõ ràng"
    );

    // Xác minh tệp trên đĩa guest và kiểm tra KHÔNG rò rỉ khóa provider thật trong env hoặc `<guest_root>`.
    let verify_cmd = format!(
        "cat {guest_root}/work/guest_note.txt && \
         test -s {guest_root}/journal/rpc_events.jsonl && \
         test -s {guest_root}/journal/{sid}.jsonl && \
         if env | grep -Eq '^(OPENAI|ANTHROPIC|OPENROUTER|GEMINI|NVIDIA)_API_KEY='; then echo LEAK_ENV; exit 42; fi && \
         if grep -rnE 'sk-ant-|sk-or-v1-|nvapi-|AIza[0-9A-Za-z_-]{{20}}' {guest_root} 2>/dev/null; then echo LEAK_FILE; exit 43; fi && \
         echo VERIFY_GUEST_OK"
    );
    let verify = manager
        .exec(sid, &verify_cmd, "/", Duration::from_secs(60), &|| false)
        .expect("exec verify");
    let verify_stdout = String::from_utf8_lossy(&verify.stdout);
    let verify_stderr = String::from_utf8_lossy(&verify.stderr);
    eprintln!(
        "exec[verify] exit={:?} stdout={verify_stdout:?} stderr={verify_stderr:?}",
        verify.exit_code
    );
    assert_eq!(
        verify.exit_code,
        Some(0),
        "verify thất bại: {verify_stderr}"
    );
    assert!(verify_stdout.contains("tao tu guest-runtime trong VM"));
    assert!(verify_stdout.contains("VERIFY_GUEST_OK"));

    let stopped = manager.stop(sid, Duration::from_secs(120)).expect("stop");
    eprintln!("sau stop: state={}", stopped.state.as_str());
    manager.delete(sid, true).expect("delete phiên tạm");
    assert!(!paths.dir().exists(), "thư mục phiên tạm phải bị xóa");
    assert_no_openvmm_for_dir(&paths.dir());
    eprintln!("GUEST_RUNTIME_SERVE_E2E_OK");
}
