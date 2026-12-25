//! E2E thật trên WHP cho lệnh mà công cụ `gui_observe`/`gui_act` (P8) gửi vào
//! guest: dùng đúng `driver_call_command` (JSON base64) và `sanitize_driver_output`
//! của crate agent với cua-driver thật trong phiên GUI.
//!
//! Luồng: `launch_app` mở `zenity --entry` (có `additional_arguments`) →
//! `get_window_state` (tắt ảnh) lấy token ô nhập → `type_text` tiếng Việt bằng
//! `element_token` → đọc lại cây với `since` và thấy chữ vừa gõ.
//!
//! Chạy bằng:
//! `WINDAGENT_CUA_DRIVER_TARBALL=<cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz> cargo test -p windagent-runtime-host --test it vm_gui_tools_e2e:: -- --ignored --nocapture`
//! `WINDAGENT_GUI_TEMPLATE_DIR` trỏ tới một thư mục template đã dựng
//! thì bỏ qua bước dựng.
//! (`WINDAGENT_VM_G6_PKG` mặc định `D:\data\agent-research\runtime-test\pkg-g8`;
//! nên đặt `TMP=TEMP=D:\wt`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent::session::SessionParams;
use windagent_agent_api::sink::{MemorySink, MemoryWorkspaceSink};
use windagent_agent_api::tool::session::GuiRecorder;
use windagent_agent_api::tool::{Tool, ToolContext};
use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_agent_api::{GuiAction, GuiStep};
use windagent_disk::ProfileRoot;
use windagent_session_api::log::SessionKind;
use windagent_text::decode_base64;
use windagent_tools_gui::gui::{
    GuiAct, GuiObserve, driver_call_command, driver_session_label, foreground_retry_args,
    sanitize_driver_output, with_driver_session,
};
use windagent_types::ModelRef;
use windagent_vm::build_template;
use windagent_vm::gui_session::{
    GUI_ERROR_PREFIX, GUI_READY_LINE, GUI_SERVICE_NAME, gui_service_command, install_gui_script,
};
use windagent_vm::gui_template::{manifest_path, template_path, template_ready, templates_dir};
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};
use windagent_workspace::WorkspaceRegistry;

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

/// Máy ảo có màn hình đã sẵn sàng; `None` khi máy này không chạy được máy ảo.
fn boot(sid: &str) -> Option<(VmManager, CleanupGuard)> {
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
            return None;
        }
    }
    let guard = CleanupGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    if let Some(ready) = std::env::var_os("WINDAGENT_GUI_TEMPLATE_DIR") {
        let ready = Path::new(&ready);
        std::fs::create_dir_all(templates_dir(&root)).expect("mkdir templates");
        for path in [template_path(&root), manifest_path(&root)] {
            let name = path.file_name().expect("tên tệp");
            windagent_vm::sparse::copy_sparse(&ready.join(name), &path)
                .expect("chép template có sẵn");
        }
    } else {
        build_template(&manager, tarball, &|message| eprintln!("[build] {message}"))
            .expect("build template GUI");
    }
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
    Some((manager, guard))
}

/// Chạy lệnh của công cụ trong máy ảo thật, không qua dịch vụ máy ảo của host.
struct ManagerExec {
    manager: Arc<VmManager>,
    sid: String,
}

impl VmExec for ManagerExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        let (manager, sid) = (Arc::clone(&self.manager), self.sid.clone());
        Box::pin(async move {
            let out = tokio::task::spawn_blocking(move || {
                manager.exec(&sid, &request.command, "/", request.timeout, &|| false)
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
            Ok(VmExecOutcome {
                sync_note: None,
                exit_code: out.exit_code,
                stdout: out.stdout,
                stderr: out.stderr,
                truncated: out.truncated,
                timed_out: out.timed_out,
                cancelled: out.cancelled,
                user_cancelled: false,
                rejected: false,
                duration: Duration::ZERO,
            })
        })
    }

    fn guest_cwd(&self, _cwd_host: &Path) -> String {
        "/".to_owned()
    }
}

struct StepsTo(tokio::sync::mpsc::UnboundedSender<GuiStep>);

impl GuiRecorder for StepsTo {
    fn record(&self, step: GuiStep) {
        let _ = self.0.send(step);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + tarball cua-driver — chạy với --ignored"]
async fn gui_act_that_ghi_du_nhat_ky_va_anh_man_hinh() {
    let sid = "g6guilog";
    let Some((manager, _guard)) = tokio::task::spawn_blocking(move || boot(sid))
        .await
        .expect("boot")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("temp");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    let registry = WorkspaceRegistry::new(ProfileRoot::new(tmp.path().join("profile")));
    let workspace = registry.open(&repo).expect("open workspace");
    let session = Session::create(SessionParams {
        services: services(),
        workspace: workspace.clone(),
        model_ref: ModelRef::auto(),
        title: Some("Thử màn hình".to_owned()),
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: Arc::new(MemorySink::new()),
        workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
        log_path: Some(tmp.path().join("session.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode: None,
        context: None,
    })
    .await
    .expect("session");
    let (sent, mut steps) = tokio::sync::mpsc::unbounded_channel();
    session.set_gui_recorder(Arc::new(StepsTo(sent)));
    let ctx = ToolContext {
        session: session.clone(),
        workspace,
        turn_id: "turn-1".to_owned().into(),
        tool_call_id: "call-1".to_owned().into(),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: Some(Arc::new(ManagerExec {
            manager: Arc::new(manager),
            sid: sid.to_owned(),
        })),
    };
    let json_of = |text: &str| -> Value {
        serde_json::from_str(text).unwrap_or_else(|_| panic!("không phải JSON: {text}"))
    };

    GuiAct
        .execute(
            &ctx,
            json!({"action": "launch_app", "app": "zenity", "args": ["--entry", "--text=Nhập tên"]}),
        )
        .await;
    let opened = steps.recv().await.expect("bước mở ứng dụng");
    eprintln!("mở: {} ok={}", opened.summary, opened.ok);
    assert_eq!(opened.action, GuiAction::LaunchApp);

    let mut window = None;
    for _ in 0..20 {
        let list = GuiObserve.execute(&ctx, json!({})).await;
        window = json_of(&list.text)["windows"].as_array().and_then(|all| {
            all.iter()
                .find(|w| w.to_string().contains("zenity"))
                .cloned()
        });
        if window.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let window = window.expect("cửa sổ zenity");
    let target = json!({"pid": window["pid"], "window_id": window["window_id"]});
    let seen = json_of(&GuiObserve.execute(&ctx, target.clone()).await.text);
    let tree = seen["tree_markdown"].as_str().unwrap_or_default();
    eprintln!("cây:\n{tree}");
    let entry = entry_index(tree).expect("ô nhập");
    let mut args = target.clone();
    args["action"] = json!("type_text");
    args["element_token"] = json!(format!(
        "{}:{entry}",
        seen["snapshot_id"].as_str().expect("id")
    ));
    args["text"] = json!("Tiếng Việt");
    let typed = GuiAct.execute(&ctx, args).await;
    assert!(!typed.is_error, "{}", typed.text);

    let step = steps.recv().await.expect("bước gõ chữ");
    let picture = decode_base64(step.screen_png_b64.as_deref().expect("có ảnh")).expect("base64");
    eprintln!(
        "gõ: {} tại {:?},{:?} trên {:?}x{:?}, ảnh {} byte",
        step.summary,
        step.x,
        step.y,
        step.screen_width,
        step.screen_height,
        picture.len()
    );
    if let Some(out) = std::env::var_os("WINDAGENT_GUI_SHOT") {
        std::fs::write(out, &picture).expect("ghi ảnh");
    }
    assert!(step.ok && !step.secret);
    assert_eq!(step.text.as_deref(), Some("Tiếng Việt"));
    assert_eq!(
        (step.screen_width, step.screen_height),
        (Some(1280), Some(720))
    );
    assert!(picture.starts_with(b"\x89PNG"));
    // GTK4 không cho biết khung của ô nhập nên bước này không có tọa độ.
    // Bấm theo điểm thì có: nút OK nằm ở góc dưới phải của hộp thoại.
    let bound = |key: &str| window["bounds"][key].as_u64().expect("bounds");
    let (x, y) = (bound("width") - 89, bound("height") - 52);
    let mut args = target.clone();
    args["action"] = json!("click");
    args["x"] = json!(x);
    args["y"] = json!(y);
    let clicked = GuiAct.execute(&ctx, args).await;
    assert!(!clicked.is_error, "{}", clicked.text);
    let step = steps.recv().await.expect("bước bấm");
    eprintln!("bấm: {} tại {:?},{:?}", step.summary, step.x, step.y);
    assert_eq!(
        (step.x.map(u64::from), step.y.map(u64::from)),
        (Some(bound("x") + x), Some(bound("y") + y))
    );
    // Bấm trúng OK thì hộp thoại đóng.
    let list = GuiObserve.execute(&ctx, json!({})).await;
    assert!(!list.text.contains("zenity"), "{}", list.text);
    eprintln!("GUI_LOG_E2E_OK");
}

#[test]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + tarball cua-driver — chạy với --ignored"]
fn cong_cu_gui_go_tieng_viet_vao_zenity_bang_element_token() {
    let sid = "g6guitools";
    let Some((manager, _guard)) = boot(sid) else {
        return;
    };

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

fn services() -> windagent_agent_api::SessionServices {
    windagent_agent_api::SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(windagent_toolset::Builtin),
    }
}
