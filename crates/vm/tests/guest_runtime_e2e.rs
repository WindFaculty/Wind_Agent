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
