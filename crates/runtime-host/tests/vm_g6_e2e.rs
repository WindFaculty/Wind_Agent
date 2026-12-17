//! G6 D3 · E2E WHP qua `VmService`: boot phiên root có capacity RAM, tăng
//! RAM khi đang chạy, mở màn hình (guest service + reverse VNC) qua relay
//! WebSocket loopback có token, nhận handshake `RFB 003.008`, rồi đóng.
//!
//! Chạy bằng:
//! `cargo test -p windagent-runtime-host --test vm_g6_e2e -- --ignored --nocapture`
//! Gói runtime lấy từ `WINDAGENT_VM_G6_PKG` (mặc định
//! `D:\data\agent-research\runtime-test\pkg-g6`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use windagent_runtime_host::vm::VmService;
use windagent_runtime_host::vm_display::{DISPLAY_SERVICE_NAME, display_guest_script};
use windagent_vm::{ShareSpec, VmRoot, VmSpec};

struct Guard {
    root: VmRoot,
    sid: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let manager = windagent_vm::VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        let _ = std::fs::remove_dir_all(&self.root.data_root);
    }
}

fn run(manager: &windagent_vm::VmManager, sid: &str, cmd: &str, secs: u64) -> String {
    let out = manager
        .exec(sid, cmd, "/", Duration::from_secs(secs), &|| false)
        .expect("exec");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!("$ {cmd}\n  exit={:?}\n{text}", out.exit_code);
    assert_eq!(out.exit_code, Some(0), "{text}");
    text
}

#[tokio::test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform + gói runtime pkg-g6"]
async fn vm_g6_root_capacity_memory_va_man_hinh_reverse_vnc() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g6".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!(
        "windagent-vm-g6-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let service = VmService::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = service.manager().probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let sid = "g6d3e2e";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let manager = Arc::clone(service.manager());
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let screen_port = service
        .display()
        .bind_session(sid, None, true)
        .await
        .expect("bind screen");
    let spec = VmSpec {
        processors: 2,
        memory_mib: 2048,
        memory_capacity_mib: Some(4096),
        scratch_gib: 4,
        root_workload: true,
        screen_port: Some(screen_port),
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let boot_mgr = Arc::clone(&manager);
    let boot_sid = sid.to_string();
    let started = std::time::Instant::now();
    tokio::task::spawn_blocking(move || boot_mgr.ensure_vm(&boot_sid, &spec, &shares))
        .await
        .expect("join boot")
        .expect("ensure_vm");
    eprintln!(
        "boot phiên root + capacity 4096 MiB: {:?}",
        started.elapsed()
    );

    // Workload là root trong guest.
    let probe_mgr = Arc::clone(&manager);
    let probe_sid = sid.to_string();
    let who = tokio::task::spawn_blocking(move || {
        run(
            &probe_mgr,
            &probe_sid,
            "id -u; grep MemTotal /proc/meminfo",
            60,
        )
    })
    .await
    .expect("join id");
    assert!(
        who.lines().next().unwrap_or("").trim() == "0",
        "phiên phải chạy root: {who}"
    );

    // Tăng RAM 2048 -> 3072 MiB qua định tuyến VmService.
    let t = std::time::Instant::now();
    service
        .set_memory(sid, 3072)
        .await
        .expect("VmService::set_memory tăng");
    eprintln!("set_memory 3072 MiB: {:?}", t.elapsed());
    let mem_mgr = Arc::clone(&manager);
    let mem_sid = sid.to_string();
    let memory = tokio::task::spawn_blocking(move || {
        mem_mgr
            .query_memory(&mem_sid, Duration::from_secs(20))
            .expect("query_memory")
    })
    .await
    .expect("join query_memory");
    assert_eq!(
        memory.active_bytes + memory.plugged_bytes,
        3072 << 20,
        "RAM mục tiêu phải là 3072 MiB"
    );
    let mem_mgr = Arc::clone(&manager);
    let mem_sid = sid.to_string();
    let meminfo = tokio::task::spawn_blocking(move || {
        run(&mem_mgr, &mem_sid, "grep MemTotal /proc/meminfo", 60)
    })
    .await
    .expect("join meminfo");
    let kib: u64 = meminfo
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(
        kib > (3072 - 200) * 1024,
        "guest chưa thấy RAM mới: MemTotal {kib} kB"
    );

    // Mở màn hình: dịch vụ guest + relay WebSocket loopback có token.
    let script = display_guest_script(1280, 720, screen_port, false);
    service
        .start_service(sid, DISPLAY_SERVICE_NAME, &script)
        .await
        .expect("start service màn hình");
    let opened = service
        .display()
        .open(sid)
        .await
        .expect("mở relay màn hình");
    assert!(
        opened.ws_url.starts_with("ws://127.0.0.1:") && opened.ws_url.contains("/?token="),
        "ws_url phải là loopback kèm token: {}",
        opened.ws_url
    );
    let (mut ws, _) = connect_async(&opened.ws_url)
        .await
        .expect("kết nối WebSocket với token");
    let mut banner = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let mut saw_rfb = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match timeout(remaining, ws.next()).await {
            Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                banner.extend_from_slice(&bytes);
                if banner
                    .windows(b"RFB 003.008".len())
                    .any(|w| w == b"RFB 003.008")
                {
                    saw_rfb = true;
                    break;
                }
            }
            Ok(Some(Ok(WsMessage::Close(frame)))) => {
                panic!("relay đóng trước khi nhận RFB: {frame:?}");
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => panic!("WebSocket lỗi: {error}"),
            Ok(None) => panic!("WebSocket đóng trước khi nhận RFB"),
            Err(_) => break,
        }
    }
    assert!(
        saw_rfb,
        "không nhận được handshake RFB 003.008 từ reverse VNC; banner={:?}",
        String::from_utf8_lossy(&banner)
    );
    eprintln!(
        "nhận reverse VNC: {:?}",
        String::from_utf8_lossy(&banner).trim_end()
    );

    // Đóng màn hình rồi dừng dịch vụ qua định tuyến VmService.
    service.display().close(sid).await;
    let _ = ws.close(None).await;
    service
        .stop_service(sid, DISPLAY_SERVICE_NAME)
        .await
        .expect("stop service màn hình");
    service.display().unregister_session(sid).await;
}
