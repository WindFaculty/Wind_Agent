//! E2E thật trên WHP cho lệnh mà công cụ `gui_observe`/`gui_act` (P8) gửi vào
//! guest: dùng đúng `driver_call_command` (JSON base64) và `sanitize_driver_output`
//! của crate agent với cua-driver thật trong phiên GUI.
//!
//! Luồng: `launch_app` mở `zenity --entry` (có `additional_arguments`) →
//! `get_window_state` (tắt ảnh) lấy token ô nhập → `type_text` tiếng Việt bằng
//! `element_token` → đọc lại cây với `since` và thấy chữ vừa gõ.
//!
//! Chạy bằng:
//! `WINDAGENT_CUA_DRIVER_TARBALL=<cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz> cargo test -p windagent-runtime-host --test vm_gui_tools_e2e -- --ignored --nocapture`
//! (`WINDAGENT_VM_G6_PKG` mặc định `D:\data\agent-research\runtime-test\pkg-g8`;
//! nên đặt `TMP=TEMP=D:\wt`).

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windagent_agent::tools::gui::{
    driver_call_command, driver_session_label, foreground_retry_args, sanitize_driver_output,
    with_driver_session,
};
use windagent_vm::build_template;
use windagent_vm::gui_session::{
    GUI_ERROR_PREFIX, GUI_READY_LINE, GUI_SERVICE_NAME, gui_service_command, install_gui_script,
};
use windagent_vm::gui_template::template_ready;
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

struct CleanupGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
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

/// Nhãn session cua-driver như công cụ GUI dùng cho một phiên WindAgent.
fn label() -> String {
    driver_session_label("e2e-gui-tools-session")
}

/// Chạy lệnh cua-driver, không assert mã thoát: `(exit, JSON stdout hoặc chuỗi thô)`.
fn driver_raw(manager: &VmManager, sid: &str, tool: &str, args: &Value) -> (Option<i32>, Value) {
    let out = manager
        .exec(
            sid,
            &driver_call_command(tool, &with_driver_session(tool, args, &label())),
            "/",
            Duration::from_secs(60),
            &|| false,
        )
        .unwrap_or_else(|error| panic!("exec {tool}: {error}"));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let value = serde_json::from_str(stdout.trim()).unwrap_or(Value::String(stdout));
    (out.exit_code, sanitize_driver_output(value))
}

fn shell(manager: &VmManager, sid: &str, script: &str) -> String {
    let out = manager
        .exec(sid, script, "/", Duration::from_secs(60), &|| false)
        .expect("exec shell");
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

/// Chạy một lệnh cua-driver đúng như công cụ GUI; trả JSON stdout đã lọc ảnh.
fn driver(manager: &VmManager, sid: &str, tool: &str, args: &Value) -> Value {
    let command = driver_call_command(tool, &with_driver_session(tool, args, &label()));
    let out = manager
        .exec(sid, &command, "/", Duration::from_secs(60), &|| false)
        .unwrap_or_else(|error| panic!("exec {tool}: {error}"));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(
        out.exit_code,
        Some(0),
        "{tool} lỗi\n--- lệnh ---\n{command}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    let raw: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
        panic!("{tool}: stdout không phải JSON ({error}):\n{stdout}\n--- stderr ---\n{stderr}")
    });
    sanitize_driver_output(raw)
}

fn has_image_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, inner)| {
            let key = key.to_ascii_lowercase();
            key.contains("png") || key.ends_with("_b64") || has_image_key(inner)
        }),
        Value::Array(items) => items.iter().any(has_image_key),
        _ => false,
    }
}

/// Chỉ số `[N]` của ô nhập đầu tiên trong cây markdown.
fn entry_index(tree: &str) -> Option<u64> {
    tree.lines().find_map(|line| {
        let line = line.trim_start().trim_start_matches("- ");
        let rest = line.strip_prefix('[')?;
        let (index, role) = rest.split_once(']')?;
        let role = role.trim_start();
        (role.starts_with("text") || role.starts_with("entry") || role.starts_with("password"))
            .then(|| index.parse().ok())
            .flatten()
    })
}

#[test]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + tarball cua-driver — chạy với --ignored"]
fn cong_cu_gui_go_tieng_viet_vao_zenity_bang_element_token() {
    let tarball = std::env::var("WINDAGENT_CUA_DRIVER_TARBALL")
        .expect("đặt WINDAGENT_CUA_DRIVER_TARBALL tới tệp cua-driver-*.tar.gz");
    let tarball = Path::new(&tarball);
    assert!(
        tarball.is_file(),
        "không thấy tarball: {}",
        tarball.display()
    );
    let runtime_root = std::path::PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!(
        "windagent-gui-tools-e2e-{}-{}",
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
            eprintln!("bỏ qua e2e WHP: {reason}");
            return;
        }
    }
    let sid = "g6guitools";
    let _guard = CleanupGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    build_template(&manager, tarball, &|message| eprintln!("[build] {message}"))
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
    assert_eq!(status.state.as_str(), "running");

    install_gui_script(&paths.work_dir(), 1280, 720).expect("ghi script GUI");
    manager
        .start_service(sid, GUI_SERVICE_NAME, &gui_service_command())
        .expect("start_service gui");
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let log = manager
            .service_log(sid, GUI_SERVICE_NAME, 64 * 1024)
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&log);
        if text.lines().any(|line| line.trim() == GUI_READY_LINE) {
            break;
        }
        if let Some(line) = text.lines().find(|line| line.contains(GUI_ERROR_PREFIX)) {
            panic!("phiên GUI lỗi: {line}\n{text}");
        }
        assert!(Instant::now() < deadline, "quá hạn chờ @@gui-ready\n{text}");
        std::thread::sleep(Duration::from_millis(500));
    }

    // 1. launch_app với đối số (gui_act action=launch_app, args).
    let (launch_exit, launched) = driver_raw(
        &manager,
        sid,
        "launch_app",
        &json!({"name": "zenity", "additional_arguments": ["--entry", "--text=Nhập tên"]}),
    );
    eprintln!("launch_app exit={launch_exit:?}: {launched}");
    eprintln!(
        "tiến trình zenity: {}",
        shell(
            &manager,
            sid,
            "ps -eo pid,ppid,args | grep -i [z]enity || true"
        )
    );
    // launch_app có thể không xác nhận được cửa sổ (launch_handoff_timeout):
    // giống gui_act, kiểm lại bằng list_windows.
    let pid = match launched["pid"].as_u64() {
        Some(pid) => pid,
        None => {
            let windows = driver(&manager, sid, "list_windows", &json!({}));
            eprintln!("list_windows sau launch_app: {windows}");
            windows["windows"]
                .as_array()
                .and_then(|list| {
                    list.iter().find(|window| {
                        window["app_name"]
                            .as_str()
                            .is_some_and(|name| name.to_lowercase().contains("zenity"))
                    })
                })
                .and_then(|window| window["pid"].as_u64())
                .unwrap_or_else(|| panic!("không thấy cửa sổ zenity: {windows}"))
        }
    };

    // 2. gui_observe: cây accessibility, không ảnh.
    let mut state = Value::Null;
    let mut index = None;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500));
        state = driver(
            &manager,
            sid,
            "get_window_state",
            &json!({"pid": pid, "include_screenshot": false, "tree_format": "markdown"}),
        );
        index = state["tree_markdown"].as_str().and_then(entry_index);
        if index.is_some() {
            break;
        }
    }
    assert!(
        !has_image_key(&state),
        "kết quả quan sát còn trường ảnh: {state}"
    );
    let tree = state["tree_markdown"].as_str().unwrap_or_default();
    eprintln!("cây zenity --entry:\n{tree}");
    let index = index.unwrap_or_else(|| panic!("không thấy ô nhập trong cây:\n{state}"));
    let snapshot = state["snapshot_id"]
        .as_str()
        .unwrap_or_else(|| panic!("thiếu snapshot_id: {state}"))
        .to_string();

    // 3. gui_act type_text bằng element_token, chữ tiếng Việt có dấu.
    let typed_text = "Xin chào WindAgent — đã gõ";
    let typed = driver(
        &manager,
        sid,
        "type_text",
        &json!({"pid": pid, "element_token": format!("{snapshot}:{index}"), "text": typed_text}),
    );
    eprintln!("type_text: {typed}");

    // 4. Kiểm: đọc lại với since (diff) rồi đọc đầy đủ thấy giá trị mới.
    let diff = driver(
        &manager,
        sid,
        "get_window_state",
        &json!({"pid": pid, "include_screenshot": false, "tree_format": "markdown", "since": snapshot}),
    );
    eprintln!("diff sau type_text: {diff}");
    let full = driver(
        &manager,
        sid,
        "get_window_state",
        &json!({"pid": pid, "include_screenshot": false, "tree_format": "markdown"}),
    );
    let text = full.to_string();
    assert!(
        text.contains(typed_text) || diff.to_string().contains(typed_text),
        "không thấy chữ vừa gõ trong cây:\n{full}\n--- diff ---\n{diff}"
    );
    assert!(!has_image_key(&full), "kết quả còn trường ảnh: {full}");

    // gui_act press_key: thử nền trước, driver từ chối trên Xvfb thì thử lại
    // foreground đúng như công cụ (foreground_retry_args).
    let escape = json!({"pid": pid, "key": "Escape"});
    let (exit, refused) = driver_raw(&manager, sid, "press_key", &escape);
    if exit != Some(0) {
        let retry = foreground_retry_args("press_key", &escape, &refused.to_string())
            .unwrap_or_else(|| panic!("press_key lỗi không thử lại được: {refused}"));
        let pressed = driver(&manager, sid, "press_key", &retry);
        eprintln!("press_key foreground: {pressed}");
    }
    std::thread::sleep(Duration::from_secs(1));
    let after = driver(&manager, sid, "list_windows", &json!({}));
    assert!(
        !after.to_string().contains("Add a new entry"),
        "Escape phải đóng hộp thoại zenity: {after}"
    );
    eprintln!("GUI_TOOLS_E2E_OK");
}
