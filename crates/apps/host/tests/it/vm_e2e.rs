//! E2E qua runtime-host/agent thật cho phiên máy ảo (T4 vòng review 3).
//! Đánh dấu `#[ignore]` vì cần WHP + gói nvx đã ghim trên máy thật:
//! `cargo test -p windagent-vm --test vm_e2e` cho tầng crate, còn test này ở
//! tầng host/agent: `cargo test -p windagent-runtime-host --test it vm_e2e:: -- --ignored --nocapture`
//! Gốc dữ liệu của host con luôn là thư mục tạm mới trong
//! `std::env::temp_dir()` — phiên smoke không bao giờ được tạo dưới
//! `Root_Agent\sessions` thật. Gói runtime nvx mặc định là
//! `D:\data\agent-research\runtime-test\pkg-g8`, ghi đè bằng
//! `WINDAGENT_NVX_RUNTIME_ROOT`; gốc runtime được truyền tường minh cho
//! host con qua `WINDAGENT_NVX_RUNTIME_ROOT`.

use crate::common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_vm::{VmManager, VmRoot};

fn runtime_package() -> PathBuf {
    std::env::var("WINDAGENT_NVX_RUNTIME_ROOT")
        .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string())
        .into()
}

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

/// Host thật và một phiên có máy ảo riêng, đang theo dõi phiên đó.
fn open_vm_session(
    profile: &ProfileFixture,
    workspace: &WorkspaceFixture,
    data_root: &Path,
    runtime_root: &Path,
) -> (Client, String, String) {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let (mut client, _) = Client::open_with_env(
        profile,
        &[
            ("WINDAGENT_VM_DATA_ROOT", text(data_root)),
            ("WINDAGENT_NVX_RUNTIME_ROOT", text(runtime_root)),
        ],
    );
    client.store_key("mock", "test-key");
    // Máy riêng của phiên; mặc định phiên chạy trong máy dùng chung.
    let mut shared = client.call("setting.get", json!({}))["setting"]["shared_vm"].take();
    shared["shared_sessions"] = json!(false);
    client.call("setting.update", json!({ "shared_vm": shared }));
    let workspace_id = client.open_workspace(workspace.path());
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "vm",
            "permission": "ask_risky",
        }),
    );
    assert!(created["fallback_reason"].is_null(), "{created}");
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    client.subscribe(&[&format!("session:{session_id}")]);
    (client, workspace_id, session_id)
}

/// Kết quả tool cuối cùng trong yêu cầu gửi model.
fn tool_result(request: &Value) -> String {
    let last = request["messages"].as_array().and_then(|all| all.last());
    last.filter(|message| message["role"] == "tool")
        .unwrap_or_else(|| panic!("yêu cầu phải kết thúc bằng kết quả tool: {request}"))["content"]
        .to_string()
}

/// Đợi tới khi máy có lệnh chứa `text`.
fn command(client: &mut Client, vm_id: &str, text: &str) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        let listed = client.call("vm.exec.list", json!({ "vm_id": vm_id }));
        let found = listed["items"].as_array().and_then(|items| {
            items.iter().find(|exec| {
                exec["command"]
                    .as_str()
                    .is_some_and(|line| line.contains(text))
            })
        });
        if let Some(exec) = found {
            return exec.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "máy không có lệnh {text}: {listed}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "E2E WHP thật qua runtime-host: cần Hypervisor Platform + gói nvx"]
fn tc_g6_vm_session_run_command_patch_cat_and_import() {
    // Runtime từ bản cài đặt thật; dữ liệu phiên của host con vào thư mục tạm mới.
    let runtime_root = runtime_package();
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
    let (mut client, workspace_id, session_id) =
        open_vm_session(&profile, &workspace, &data_root, &runtime_root);
    let session_vm_dir = data_root.join("sessions").join(&session_id);
    // Guard tạo ngay khi phiên máy ảo tồn tại, trước mọi thao tác có thể panic.
    let _guard = SmokeGuard {
        root: VmRoot::with_runtime_root(data_root.clone(), runtime_root.clone()),
        sid: session_id.clone(),
    };

    let turn_id = client.prompt(
        &session_id,
        "Chạy uname trong VM, sửa hello.txt rồi đọc lại trong VM.",
    );
    let ended = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(300));
    assert_eq!(ended["state"], "completed", "{ended}");

    let requests = mock.requests();
    assert!(
        requests.len() >= 2,
        "mock phải nhận ít nhất 2 request: {requests:?}"
    );
    let second = tool_result(&requests[1]);
    assert!(
        second.contains("Linux"),
        "run_command trong VM không thấy Linux: {second}"
    );
    let third = tool_result(&requests[2]);
    assert!(
        third.contains("hello v2 by patch"),
        "guest chưa thấy bản apply_patch (H2): {third}"
    );

    let machine = client.call("vm.status", json!({ "vm_id": session_id }));
    assert_eq!(machine["vm"]["state"], "running", "{machine}");

    let started = client.call("vm.import", json!({ "vm_id": session_id }));
    let imported = client.wait_job(&started);
    assert_eq!(imported["state"], "succeeded", "vm.import: {imported}");
    let made = workspace.path().join("made-by-guest.txt");
    assert!(
        made.is_file(),
        "tệp guest tạo chưa về workspace sau vm.import"
    );
    assert_eq!(
        std::fs::read_to_string(&made).expect("đọc tệp đã nhập"),
        "made in guest\n"
    );

    // M1: import phải tạo thay đổi xem lại/hoàn tác được qua luồng thường.
    let listed = client.call(
        "change.list",
        json!({ "workspace_id": workspace_id, "session_id": session_id }),
    );
    let changes = listed["items"].as_array().expect("danh sách thay đổi");
    // Có thể có thay đổi của apply_patch trước đó.
    let found_import = changes.iter().any(|change| {
        change["source"] == "agent" && change.to_string().contains("made-by-guest.txt")
    });
    assert!(
        found_import,
        "phải có thay đổi nhập chứa made-by-guest.txt: {listed}"
    );

    client.call("vm.stop", json!({ "vm_id": session_id }));
    client.call(
        "vm.delete",
        json!({ "vm_id": session_id, "delete_data": true }),
    );
    assert!(
        !session_vm_dir.exists(),
        "thư mục VM của phiên phải bị xóa sau vm.delete: {}",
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
    let runtime_root = runtime_package();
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
    let (mut client, _, session_id) =
        open_vm_session(&profile, &workspace, &data_root, &runtime_root);
    let _guard = SmokeGuard {
        root: VmRoot::with_runtime_root(data_root.clone(), runtime_root.clone()),
        sid: session_id.clone(),
    };
    let machine = format!("vm:{session_id}");
    client.subscribe(&[&machine]);

    let turn_id = client.prompt(
        &session_id,
        "Chạy lệnh có in dần, hủy lệnh dài và gửi stdin.",
    );
    let printed = |client: &mut Client, marker: &str| {
        client.event_where_within(
            &machine,
            "exec.output_added",
            Duration::from_secs(300),
            |data| {
                data["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(marker))
            },
        )
    };
    printed(&mut client, "line1");
    // Đầu ra đến khi lệnh vẫn đang chạy.
    let first = command(&mut client, &session_id, "echo line$i");
    assert_eq!(first["state"], "running", "{first}");
    printed(&mut client, "line2");
    printed(&mut client, "line3");

    // Bước 2: lệnh dài `echo start; sleep 30` -> hủy riêng lệnh.
    printed(&mut client, "start");
    let long = command(&mut client, &session_id, "sleep 30");
    let cancelled = client.call(
        "vm.exec.cancel",
        json!({ "vm_id": session_id, "exec_id": long["exec_id"] }),
    );
    assert_eq!(
        cancelled["cancelled"], true,
        "lệnh còn chạy phải hủy được: {cancelled}"
    );

    // Bước 3: đợi lệnh `read x; echo got:$x` xuất hiện rồi gửi stdin + EOF.
    let reading = command(&mut client, &session_id, "read x");
    let sent = client.call(
        "vm.exec.stdin",
        json!({
            "vm_id": session_id,
            "exec_id": reading["exec_id"],
            "data": "hello\n",
            "close": true,
        }),
    );
    assert_eq!(sent["accepted_bytes"], 6, "{sent}");
    assert_eq!(sent["stdin_open"], false, "{sent}");

    let ended = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(300));
    assert_eq!(ended["state"], "completed", "{ended}");

    let requests = mock.requests();
    assert!(
        requests.len() >= 4,
        "mock phải nhận ít nhất 4 request: {requests:?}"
    );
    let after_cancel = tool_result(&requests[2]);
    assert!(
        after_cancel.contains("đã bị người dùng hủy"),
        "kết quả tool phải nói rõ người dùng đã hủy lệnh: {after_cancel}"
    );
    let after_stdin = tool_result(&requests[3]);
    assert!(
        after_stdin.contains("got:hello"),
        "stdin phải tới được lệnh trong guest: {after_stdin}"
    );

    client.call("vm.stop", json!({ "vm_id": session_id }));
    client.call(
        "vm.delete",
        json!({ "vm_id": session_id, "delete_data": true }),
    );
    assert_no_openvmm_for_dir(&data_root.join("sessions").join(&session_id));
}
