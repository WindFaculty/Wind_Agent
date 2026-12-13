//! E2E qua runtime-host/agent thật cho phiên máy ảo (T4 vòng review 3).
//! Đánh dấu `#[ignore]` vì cần WHP + gói nvx đã ghim trên máy thật:
//! `cargo test -p windagent-vm --test vm_e2e` cho tầng crate, còn test này ở
//! tầng host/agent: `cargo test -p windagent-runtime-host --test vm_e2e -- --ignored --nocapture`
//! Gốc dữ liệu mặc định `D:\code_ca_nhan\Root_Agent`, ghi đè bằng
//! `WINDAGENT_VM_SMOKE_ROOT` (được truyền xuống tiến trình host con).

mod common;

use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;

#[test]
#[ignore = "E2E WHP thật qua runtime-host: cần Hypervisor Platform + gói nvx"]
fn tc_g6_vm_session_run_command_patch_cat_and_import() {
    let data_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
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
        &[("WINDAGENT_VM_DATA_ROOT", data_root.clone())],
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
}
