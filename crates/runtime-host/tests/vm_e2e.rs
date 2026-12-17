//! E2E qua runtime-host/agent thật cho phiên máy ảo (T4 vòng review 3).
//! Đánh dấu `#[ignore]` vì cần WHP + gói nvx đã ghim trên máy thật:
//! `cargo test -p windagent-vm --test vm_e2e` cho tầng crate, còn test này ở
//! tầng host/agent: `cargo test -p windagent-runtime-host --test vm_e2e -- --ignored --nocapture`
//! Gốc dữ liệu của host con luôn là thư mục tạm mới trong
//! `std::env::temp_dir()` — phiên smoke không bao giờ được tạo dưới
//! `Root_Agent\sessions` thật. Gói runtime nvx lấy từ bản cài đặt thật: mặc
//! định `D:\code_ca_nhan\Root_Agent`, ghi đè bằng `WINDAGENT_VM_SMOKE_ROOT`
//! (chứa `runtime\<gói đã ghim>`); gốc runtime được truyền tường minh cho
//! host con qua `WINDAGENT_NVX_RUNTIME_ROOT`.

mod common;

use std::path::Path;
use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;
use windagent_vm::{VmManager, VmRoot};

/// RAII dọn dẹp smoke: kể cả khi test panic giữa chừng, máy ảo của phiên bị
/// kill qua `VmManager`, thư mục phiên bị xóa và gốc dữ liệu tạm bị gỡ —
/// không bao giờ rò rỉ tiến trình/thư mục trên máy chủ thật.
struct SmokeGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for SmokeGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        let _ = std::fs::remove_dir_all(&self.root.data_root);
    }
}

/// Kiểm tra (best-effort trên Windows) không còn `openvmm.exe` nào có dòng
/// lệnh chứa thư mục phiên đã xóa; hỏi lại vài lần vì tiến trình có thể
/// cần một thoáng để thoát hẳn sau khi dừng.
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
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: không mở cửa sổ.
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
#[ignore = "E2E WHP thật qua runtime-host: cần Hypervisor Platform + gói nvx"]
fn tc_g6_vm_session_run_command_patch_cat_and_import() {
    // Runtime từ bản cài đặt thật; dữ liệu phiên của host con vào thư mục tạm mới.
    let smoke_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
    let runtime_root = VmRoot::resolve_package_root(Path::new(&smoke_root));
    let data_root = std::env::temp_dir().join(format!(
        "windagent-vm-host-smoke-data-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    eprintln!(
        "smoke: data_root tạm = {}, runtime_root = {}",
        data_root.display(),
        runtime_root.display()
    );
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "echo hi && uname -a" }),
        )]),
        MockStep::ToolCalls(vec![
            tool(
                "apply_patch",
                json!({"patch": "*** Begin Patch\n*** Update File: hello.txt\n@@\n-hello v1\n+hello v2 by patch\n*** End Patch\n"}),
            ),
            tool("run_command", json!({ "command": "cat hello.txt" })),
        ]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "printf 'made in guest\\n' > made-by-guest.txt" }),
        )]),
        MockStep::Text("Đã xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("hello.txt", "hello v1\n")]);
    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[
            (
                "WINDAGENT_VM_DATA_ROOT",
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "WINDAGENT_NVX_RUNTIME_ROOT",
                runtime_root.to_string_lossy().into_owned(),
            ),
        ],
    );
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "vm",
        }),
    );
    assert!(
        created.get("error").is_none(),
        "session/new (execution=vm) failed: {created}"
    );
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let session_vm_dir = data_root.join("sessions").join(&session_id);
    // Guard tạo ngay khi phiên máy ảo tồn tại, trước mọi thao tác có thể panic.
    let _guard = SmokeGuard {
        root: VmRoot::with_runtime_root(data_root.clone(), runtime_root.clone()),
        sid: session_id.clone(),
    };
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "test-key" }),
    );
    assert!(credential.get("error").is_none(), "{credential}");

    host.prompt(
        &session_id,
        "Chạy uname trong VM, sửa hello.txt rồi đọc lại trong VM.",
    );
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(300));
    let update = &completed["params"]["update"];
    assert_eq!(update["state"], "completed", "{completed}");

    let requests = mock.requests();
    assert!(
        requests.len() >= 2,
        "mock phải nhận ít nhất 2 request: {requests:?}"
    );
    let second = common::request_text(&requests[1]);
    assert!(
        second.contains("Linux"),
        "run_command trong VM không thấy Linux: {second}"
    );
    let third = common::request_text(&requests[2]);
    assert!(
        third.contains("hello v2 by patch"),
        "guest chưa thấy bản apply_patch (H2): {third}"
    );

    let status = host.request("vm/status", json!({ "session_id": session_id }));
    assert!(status.get("error").is_none(), "vm/status: {status}");
    assert_eq!(status["result"]["state"], "running", "{status}");

    let imported = host.request("vm/import", json!({ "session_id": session_id }));
    assert!(imported.get("error").is_none(), "vm/import: {imported}");
    let made = workspace.path().join("made-by-guest.txt");
    assert!(
        made.is_file(),
        "tệp guest tạo chưa về workspace sau vm/import"
    );
    assert_eq!(
        std::fs::read_to_string(&made).expect("đọc tệp đã nhập"),
        "made in guest\n"
    );

    // M1: import phải tạo ChangeSet xem lại/hoàn tác được qua luồng thường.
    let listed = host.request(
        "changeset/list",
        json!({ "workspace_id": workspace_id, "session_id": session_id }),
    );
    assert!(listed.get("error").is_none(), "changeset/list: {listed}");
    let changesets = listed["result"]["changesets"]
        .as_array()
        .expect("changesets array");
    assert!(
        !changesets.is_empty(),
        "vm/import phải tạo ít nhất một ChangeSet: {listed}"
    );
    // Tìm đúng changeset nhập (có thể có changeset apply_patch trước đó):
    // duyệt mọi changeset source=agent của phiên, kiểm tra nội dung files.
    let mut found_import = false;
    for changeset in changesets.iter().filter(|c| c["source"] == "agent") {
        let id = changeset["changeset_id"].as_str().expect("changeset id");
        let got = host.request("changeset/get", json!({ "changeset_id": id }));
        assert!(got.get("error").is_none(), "changeset/get: {got}");
        let files: Vec<String> = got["result"]["files"]
            .as_array()
            .expect("files array")
            .iter()
            .filter_map(|f| f["path"].as_str().map(str::to_string))
            .collect();
        if files.iter().any(|p| p == "made-by-guest.txt") {
            found_import = true;
            break;
        }
    }
    assert!(
        found_import,
        "phải có changeset nhập chứa made-by-guest.txt: {listed}"
    );

    let stopped = host.request(
        "vm/stop",
        json!({ "session_id": session_id, "force": false }),
    );
    assert!(stopped.get("error").is_none(), "vm/stop: {stopped}");
    let deleted = host.request(
        "vm/delete",
        json!({ "session_id": session_id, "delete_data": true }),
    );
    assert!(deleted.get("error").is_none(), "vm/delete: {deleted}");
    assert!(
        !session_vm_dir.exists(),
        "thư mục VM của phiên phải bị xóa sau vm/delete: {}",
        session_vm_dir.display()
    );
    assert_no_openvmm_for_dir(&session_vm_dir);
}

#[test]
#[ignore = "E2E WHP thật qua runtime-host: cần Hypervisor Platform + gói nvx"]
fn tc_g6_v6_live_output_exec_cancel_stdin() {
    // Kịch bản V6: lệnh in nhiều dòng có sleep để thấy preview trực tiếp đến
    // trước khi lệnh kết thúc; sau đó hủy riêng một lệnh (lượt vẫn tiếp tục)
    // và ghi stdin cho lệnh `read x; echo got:$x`.
    let smoke_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
    let runtime_root = VmRoot::resolve_package_root(Path::new(&smoke_root));
    let data_root = std::env::temp_dir().join(format!(
        "windagent-vm-live-data-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "for i in 1 2 3; do echo line$i; sleep 1; done" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "echo start; sleep 30" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "read x; echo got:$x" }),
        )]),
        MockStep::Text("Đã xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("hello.txt", "hello v1\n")]);
    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[
            (
                "WINDAGENT_VM_DATA_ROOT",
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "WINDAGENT_NVX_RUNTIME_ROOT",
                runtime_root.to_string_lossy().into_owned(),
            ),
        ],
    );
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "vm",
        }),
    );
    assert!(
        created.get("error").is_none(),
        "session/new (execution=vm) failed: {created}"
    );
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let _guard = SmokeGuard {
        root: VmRoot::with_runtime_root(data_root.clone(), runtime_root.clone()),
        sid: session_id.clone(),
    };
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "test-key" }),
    );
    assert!(credential.get("error").is_none(), "{credential}");

    host.prompt(
        &session_id,
        "Chạy lệnh có in dần, hủy lệnh dài và gửi stdin.",
    );
    for marker in ["line1", "line2", "line3"] {
        host.wait_for_session_update(&session_id, Duration::from_secs(300), |update| {
            update["type"] == "tool_call_update"
                && update["status"] == "running"
                && update["output_preview"]
                    .as_str()
                    .is_some_and(|tail| tail.contains(marker))
        })
        .unwrap_or_else(|| panic!("phải thấy preview trực tiếp chứa {marker}"));
        if marker == "line1" {
            // Preview đến khi lệnh vẫn đang chạy: exec_list còn thấy lệnh.
            let listed = host.request("vm/exec_list", json!({ "session_id": session_id }));
            assert!(listed.get("error").is_none(), "vm/exec_list: {listed}");
            let running = listed["result"]["execs"].as_array().expect("execs array");
            assert!(
                running.iter().any(|entry| entry["command"]
                    .as_str()
                    .is_some_and(|command| command.contains("echo line$i"))),
                "preview phải đến trước khi lệnh kết thúc: {listed}"
            );
        }
    }

    // Bước 2: lệnh dài `echo start; sleep 30` -> hủy riêng lệnh.
    host.wait_for_session_update(&session_id, Duration::from_secs(120), |update| {
        update["type"] == "tool_call_update"
            && update["status"] == "running"
            && update["output_preview"]
                .as_str()
                .is_some_and(|tail| tail.contains("start"))
    })
    .expect("phải thấy preview của lệnh dài");
    let listed = host.request("vm/exec_list", json!({ "session_id": session_id }));
    let cancel_id = listed["result"]["execs"]
        .as_array()
        .and_then(|execs| {
            execs
                .iter()
                .find(|entry| {
                    entry["command"]
                        .as_str()
                        .is_some_and(|command| command.contains("sleep 30"))
                })
                .and_then(|entry| entry["exec_id"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| panic!("không thấy exec cần hủy: {listed}"));
    let cancelled = host.request(
        "vm/exec_cancel",
        json!({ "session_id": session_id, "exec_id": cancel_id }),
    );
    assert!(
        cancelled.get("error").is_none(),
        "vm/exec_cancel: {cancelled}"
    );
    assert_eq!(
        cancelled["result"]["cancelled"], true,
        "lệnh còn chạy phải hủy được: {cancelled}"
    );

    // Bước 3: đợi lệnh `read x; echo got:$x` xuất hiện rồi gửi stdin + EOF.
    let mut stdin_exec_id: Option<String> = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while std::time::Instant::now() < deadline {
        let listed = host.request("vm/exec_list", json!({ "session_id": session_id }));
        if let Some(id) = listed["result"]["execs"].as_array().and_then(|execs| {
            execs
                .iter()
                .find(|entry| {
                    entry["command"]
                        .as_str()
                        .is_some_and(|command| command.contains("read x"))
                })
                .and_then(|entry| entry["exec_id"].as_str())
                .map(str::to_string)
        }) {
            stdin_exec_id = Some(id);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let exec_id = stdin_exec_id.expect("lệnh read x phải xuất hiện trong exec_list");
    let sent = host.request(
        "vm/exec_stdin",
        json!({
            "session_id": session_id,
            "exec_id": exec_id,
            "data": "hello\n",
            "close": true,
        }),
    );
    assert!(sent.get("error").is_none(), "vm/exec_stdin: {sent}");
    assert_eq!(sent["result"]["accepted_bytes"], 6, "{sent}");
    assert_eq!(sent["result"]["stdin_open"], false, "{sent}");

    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(300));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    let requests = mock.requests();
    assert!(
        requests.len() >= 4,
        "mock phải nhận ít nhất 4 request: {requests:?}"
    );
    let after_cancel = common::request_text(&requests[2]);
    assert!(
        after_cancel.contains("đã bị người dùng hủy"),
        "kết quả tool phải nói rõ người dùng đã hủy lệnh: {after_cancel}"
    );
    let after_stdin = common::request_text(&requests[3]);
    assert!(
        after_stdin.contains("got:hello"),
        "stdin phải tới được lệnh trong guest: {after_stdin}"
    );

    let stopped = host.request(
        "vm/stop",
        json!({ "session_id": session_id, "force": false }),
    );
    assert!(stopped.get("error").is_none(), "vm/stop: {stopped}");
    let deleted = host.request(
        "vm/delete",
        json!({ "session_id": session_id, "delete_data": true }),
    );
    assert!(deleted.get("error").is_none(), "vm/delete: {deleted}");
    assert_no_openvmm_for_dir(&data_root.join("sessions").join(&session_id));
}
