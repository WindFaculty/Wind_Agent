//! G6 D3 · E2E WHP qua `VmService`: boot phiên root có capacity RAM, tăng
//! RAM khi đang chạy, mở màn hình (guest service + reverse VNC) qua relay
//! WebSocket loopback có token, nhận handshake `RFB 003.008`, rồi đóng.
//!
//! Chạy bằng:
//! `cargo test -p windagent-runtime-host --test vm_g6_e2e -- --ignored --nocapture`
//! Gói runtime lấy từ `WINDAGENT_VM_G6_PKG` (mặc định
//! `D:\data\agent-research\runtime-test\pkg-g6`); binary guestd Linux lấy từ
//! `WINDAGENT_GUESTD_BIN` (mặc định `<pkg>/guest/windagent-guestd`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use windagent_guestd_proto::SHARE_BINARY_REL;
use windagent_runtime_host::vm::display::{
    DISPLAY_SERVICE_NAME, DisplayLeaseHolder, display_guest_script,
};
use windagent_runtime_host::vm::service::VmService;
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
    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| pkg.join("guest").join("windagent-guestd"));
    assert!(
        guestd_bin.is_file(),
        "cần binary windagent-guestd Linux (đặt WINDAGENT_GUESTD_BIN): {}",
        guestd_bin.display()
    );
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
    // Dịch vụ màn hình dùng binary guestd đã chép vào share để chạy `tunnel`.
    let shared_guestd = paths.work_dir().join(SHARE_BINARY_REL);
    if let Some(parent) = shared_guestd.parent() {
        std::fs::create_dir_all(parent).expect("tạo thư mục share guestd");
    }
    std::fs::copy(&guestd_bin, &shared_guestd).expect("chép binary guestd vào share");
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

    // Mở màn hình: relay WebSocket loopback có vé một lần + dịch vụ guest
    // chạy tunnel xác thực preface về cổng màn hình.
    let opened = service
        .display()
        .open(sid)
        .await
        .expect("mở relay màn hình");
    assert!(
        opened.ws_url.starts_with("ws://127.0.0.1:") && opened.ws_url.contains("/?token="),
        "ws_url phải là loopback kèm vé: {}",
        opened.ws_url
    );
    let script = display_guest_script(1280, 720, screen_port, false);
    service
        .start_service_with_env(
            sid,
            DISPLAY_SERVICE_NAME,
            &script,
            &[(
                "WINDAGENT_DISPLAY_TOKEN".to_string(),
                opened.guest_token.clone(),
            )],
        )
        .await
        .expect("start service màn hình");
    let (mut ws, _) = connect_async(&opened.ws_url)
        .await
        .expect("kết nối WebSocket với vé");
    // Vé dùng một lần: nối lại bằng URL cũ bị từ chối 403.
    let reused = connect_async(&opened.ws_url).await.expect_err("vé một lần");
    match reused {
        WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
        other => panic!("mong đợi HTTP 403, nhận {other:?}"),
    }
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

    // Bắt tay RFB 3.8 đầy đủ qua relay để kiểm bộ lọc input đếm đúng 14 byte
    // handshake: chế độ mặc định (agent giữ quyền) PointerEvent bị bỏ nhưng
    // FramebufferUpdateRequest vẫn qua; sau khi người dùng giữ quyền vẫn chạy.
    let start = banner
        .windows(12)
        .position(|w| w == b"RFB 003.008\n")
        .expect("banner đủ 12 byte");
    let mut rfb = RfbReader {
        pending: banner[start + 12..].to_vec(),
    };
    ws_send(&mut ws, b"RFB 003.008\n").await;
    let count = rfb.read(&mut ws, 1).await[0];
    let types = rfb.read(&mut ws, usize::from(count)).await;
    assert!(
        types.contains(&1),
        "x11vnc phải mời security None: {types:?}"
    );
    ws_send(&mut ws, &[1]).await;
    let result = rfb.read(&mut ws, 4).await;
    assert_eq!(result, vec![0, 0, 0, 0], "SecurityResult phải OK");
    ws_send(&mut ws, &[1]).await;
    let init = rfb.read(&mut ws, 24).await;
    let width = u16::from_be_bytes([init[0], init[1]]);
    let height = u16::from_be_bytes([init[2], init[3]]);
    let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]);
    let _name = rfb.read(&mut ws, name_len as usize).await;
    assert_eq!(
        (width, height),
        (1280, 720),
        "ServerInit đúng kích thước Xvfb"
    );
    // SetEncodings: chỉ Raw.
    ws_send(&mut ws, &[2, 0, 0, 1, 0, 0, 0, 0]).await;
    for holder in [DisplayLeaseHolder::Agent, DisplayLeaseHolder::Human] {
        service
            .display()
            .set_lease(sid, holder)
            .await
            .expect("đặt lease màn hình");
        // PointerEvent (bị lọc khi agent giữ quyền) rồi FramebufferUpdateRequest 16x16.
        ws_send(&mut ws, &[5, 0, 0, 10, 0, 10]).await;
        ws_send(&mut ws, &[3, 0, 0, 0, 0, 0, 0, 16, 0, 16]).await;
        let header = rfb.read(&mut ws, 4).await;
        assert_eq!(header[0], 0, "phải nhận FramebufferUpdate ({holder:?})");
        let rects = u16::from_be_bytes([header[2], header[3]]);
        let bpp = usize::from(init[4] / 8);
        for _ in 0..rects {
            let rect = rfb.read(&mut ws, 12).await;
            let w = usize::from(u16::from_be_bytes([rect[4], rect[5]]));
            let h = usize::from(u16::from_be_bytes([rect[6], rect[7]]));
            let enc = i32::from_be_bytes([rect[8], rect[9], rect[10], rect[11]]);
            assert_eq!(enc, 0, "chỉ xin Raw");
            let _ = rfb.read(&mut ws, w * h * bpp).await;
        }
        eprintln!("FramebufferUpdate qua relay OK ({holder:?}, {rects} rect)");
    }

    // Đóng màn hình rồi dừng dịch vụ qua định tuyến VmService.
    service.display().close(sid).await;
    let _ = ws.close(None).await;
    service
        .stop_service(sid, DISPLAY_SERVICE_NAME)
        .await
        .expect("stop service màn hình");
    service.display().unregister_session(sid).await;
}

type E2eWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_send(ws: &mut E2eWs, bytes: &[u8]) {
    use futures_util::SinkExt;
    ws.send(WsMessage::Binary(bytes.to_vec().into()))
        .await
        .expect("gửi byte RFB qua WebSocket");
}

/// Đọc đúng `n` byte RFB từ WebSocket (gom nhiều frame, giữ phần dư).
struct RfbReader {
    pending: Vec<u8>,
}

impl RfbReader {
    async fn read(&mut self, ws: &mut E2eWs, n: usize) -> Vec<u8> {
        while self.pending.len() < n {
            match timeout(Duration::from_secs(30), ws.next()).await {
                Ok(Some(Ok(WsMessage::Binary(bytes)))) => self.pending.extend_from_slice(&bytes),
                Ok(Some(Ok(WsMessage::Close(frame)))) => panic!("relay đóng giữa RFB: {frame:?}"),
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(error))) => panic!("WebSocket lỗi giữa RFB: {error}"),
                Ok(None) => panic!("WebSocket đóng giữa RFB"),
                Err(_) => panic!("hết 30 s chờ {n} byte RFB (có {})", self.pending.len()),
            }
        }
        self.pending.drain(..n).collect()
    }
}
