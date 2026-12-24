//! E2E thật trên WHP cho phiên GUI trong guest (G6 agent-vm, P6): build
//! template GUI, boot phiên `gui: true` (root), chạy dịch vụ `gui` (Xvfb +
//! D-Bus + AT-SPI + openbox + cua-driver), rồi kiểm agent điều khiển một cửa
//! sổ Zenity bằng cây accessibility (không gửi ảnh).
//!
//! Chạy bằng:
//! `WINDAGENT_CUA_DRIVER_TARBALL=<cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz> cargo test -p windagent-vm --test gui_session_e2e -- --ignored --nocapture`
//! (đặt `WINDAGENT_VM_G6_PKG` để ghi đè gói runtime khớp fork nvx, mặc định
//! `D:\data\agent-research\runtime-test\pkg-g6`; nên đặt `TMP=TEMP=D:\wt`).
//! Gốc dữ liệu luôn là thư mục tạm mới. Cần Hypervisor Platform + gói nvx đã
//! ghim trên máy thật.

use std::path::Path;
use std::time::{Duration, Instant};

use windagent_vm::build_template;
use windagent_vm::gui_session::{
    CUA_DRIVER_SOCKET, GUI_ERROR_PREFIX, GUI_READY_LINE, GUI_SERVICE_NAME, gui_service_command,
    install_gui_script,
};
use windagent_vm::gui_template::template_ready;
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

/// RAII dọn dẹp: kill/xóa phiên và gốc dữ liệu tạm kể cả khi test panic.
struct CleanupGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        // Giữ data_root khi test hỏng để đọc log build/dịch vụ.
        if std::thread::panicking() {
            eprintln!(
                "giữ data_root để điều tra: {}",
                self.root.data_root.display()
            );
        } else {
            let _ = std::fs::remove_dir_all(&self.root.data_root);
        }
    }
}

fn section<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = text.find(begin)? + begin.len();
    let rest = &text[start..];
    let stop = rest.find(end)?;
    Some(&rest[..stop])
}

#[test]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + tarball cua-driver — chạy với --ignored"]
fn phien_gui_dieu_khien_cua_so_zenity_bang_cay_accessibility() {
    let tarball = std::env::var("WINDAGENT_CUA_DRIVER_TARBALL")
        .expect("đặt WINDAGENT_CUA_DRIVER_TARBALL tới tệp cua-driver-*.tar.gz");
    let tarball = Path::new(&tarball);
    assert!(
        tarball.is_file(),
        "không thấy tarball cua-driver: {}",
        tarball.display()
    );
    let runtime_root = std::path::PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g6".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!(
        "windagent-gui-session-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, runtime_root);
    eprintln!(
        "gui-session e2e: data_root={}, runtime_root={}",
        root.data_root.display(),
        root.runtime_root.display()
    );
    let manager = VmManager::new(root.clone());
    match manager.probe() {
        windagent_vm::runtime::ProbeResult::Available => {}
        windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
            eprintln!("bỏ qua e2e WHP: {reason}");
            return;
        }
    }
    let sid = "g6guis";
    let _guard = CleanupGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    build_template(&manager, tarball, &|message| {
        eprintln!("[build] {message}");
    })
    .expect("build template GUI");
    assert!(template_ready(&root), "template phải sẵn sàng sau build");

    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("session dirs");
    let spec = VmSpec {
        gui: true,
        root_workload: true,
        scratch_gib: 16,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!("boot phiên GUI: state={}", status.state.as_str());
    assert_eq!(status.state.as_str(), "running");

    install_gui_script(&paths.work_dir(), 1280, 720).expect("ghi script GUI vào share");
    manager
        .start_service(sid, GUI_SERVICE_NAME, &gui_service_command())
        .expect("start_service gui");

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last_log = Vec::new();
    loop {
        match manager.service_log(sid, GUI_SERVICE_NAME, 64 * 1024) {
            Ok(log) => last_log = log,
            Err(error) => {
                eprintln!("service_log lỗi: {error}");
            }
        }
        let text = String::from_utf8_lossy(&last_log);
        if text.lines().any(|line| line.trim() == GUI_READY_LINE) {
            eprintln!("dịch vụ gui đã sẵn sàng:\n{text}");
            break;
        }
        if let Some(line) = text.lines().find(|line| line.contains(GUI_ERROR_PREFIX)) {
            panic!("phiên GUI lỗi khi khởi động: {line}\n--- log ---\n{text}");
        }
        if Instant::now() >= deadline {
            panic!("quá hạn 120 giây chờ @@gui-ready\n--- log ---\n{text}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    let exec_script = r#"set -u
zenity --info --text=xin-chao-windagent &
ZPID=$!
sleep 3
echo "ZPID=$ZPID"
echo "@@LIST_WINDOWS_BEGIN"
cua-driver call list_windows '{}' --socket @SOCKET@
echo "@@LIST_WINDOWS_END"
echo "@@GET_WINDOW_STATE_BEGIN"
cua-driver call get_window_state "{\"pid\":$ZPID}" --socket @SOCKET@
echo "@@GET_WINDOW_STATE_END"
kill "$ZPID" 2>/dev/null || true
sleep 1
"#
    .replace("@SOCKET@", CUA_DRIVER_SOCKET);

    let out = manager
        .exec(sid, &exec_script, "/", Duration::from_secs(120), &|| false)
        .expect("exec kiểm cua-driver");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!("exec kiểm GUI exit={:?}\n{text}", out.exit_code);
    assert_eq!(out.exit_code, Some(0), "{text}");

    let list_windows =
        section(&text, "@@LIST_WINDOWS_BEGIN", "@@LIST_WINDOWS_END").unwrap_or_default();
    assert!(
        list_windows.to_lowercase().contains("zenity"),
        "list_windows phải có cửa sổ zenity:\n{text}"
    );
    let window_state =
        section(&text, "@@GET_WINDOW_STATE_BEGIN", "@@GET_WINDOW_STATE_END").unwrap_or_default();
    assert!(
        window_state.contains("xin-chao-windagent")
            || window_state.contains("push button")
            || window_state.contains("OK"),
        "cây accessibility phải chứa chữ hoặc nút của zenity:\n{text}"
    );
    // Dịch vụ gui tự in env của tiến trình cua-driver (cùng PID namespace).
    let service_log = String::from_utf8_lossy(&last_log).into_owned();
    for wanted in [
        "@@cua-env DO_NOT_TRACK=1",
        "@@cua-env CUA_DRIVER_RS_TELEMETRY_ENABLED=false",
        "@@cua-env CUA_DRIVER_RS_UPDATE_CHECK=false",
    ] {
        assert!(
            service_log.contains(wanted),
            "env cua-driver phải có {wanted}:\n{service_log}"
        );
    }

    let stopped = manager.stop(sid, Duration::from_secs(120)).expect("stop");
    eprintln!("sau stop: state={}", stopped.state.as_str());
    manager.delete(sid, true).expect("delete phiên GUI");
    eprintln!("GUI_SESSION_E2E_OK");
}
