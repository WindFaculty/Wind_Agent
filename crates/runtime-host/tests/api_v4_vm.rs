//! `vm.*` trên host thật: tạo máy, sự kiện, lỗi, số liệu, thông báo lỗi và
//! dữ liệu còn sau khi khởi động lại.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn has_method(hello: &Value, name: &str) -> bool {
    hello["methods"]
        .as_array()
        .is_some_and(|methods| methods.iter().any(|method| method == name))
}

fn create_session(profile: &ProfileFixture) -> (String, WorkspaceFixture) {
    let mock = MockProvider::start(vec![MockStep::Text("Chào.".to_owned())]);
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    let key = json!({ "provider_id": "mock", "value": "wa-test-key" });
    let saved = host.request("debug/set_test_credential", key);
    assert!(saved.get("error").is_none(), "{saved}");
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.prompt(&session_id, "xin chào");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert!(host.shutdown().success());
    (session_id, workspace)
}

#[test]
fn a_machine_is_created_announced_listed_changed_and_removed() {
    let profile = ProfileFixture::new();
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "vm.status",
        "vm.list",
        "vm.create",
        "vm.start",
        "vm.metrics.get",
        "vm.activity.list",
        "vm.shared.status",
    ] {
        assert!(has_method(&hello, method), "missing {method}: {hello}");
    }
    let before = client.call("vm.list", json!({}));
    assert!(before["host"]["cpus"].as_u64().is_some(), "{before}");
    assert!(before["items"].is_array(), "{before}");
    client.call(
        "event.subscribe",
        json!({
            "topics": [
                { "topic": "vms", "since": before["watermark"] },
                { "topic": "vm:lab-vm" },
            ]
        }),
    );
    let params = json!({ "name": "lab-vm", "vcpus": 2, "memory_mib": 1024, "disk_gib": 4 });
    let created = client.call("vm.create", params.clone());
    assert_eq!(created["vm_id"], "lab-vm", "{created}");
    assert_eq!(created["state"], "stopped", "{created}");
    assert_eq!(created["cpus"], 2, "{created}");
    assert_eq!(created["memory_mib"], 1024, "{created}");
    assert_eq!(created["disk_gib"], 4, "{created}");
    let on_list = client.event("vms", "vm.updated");
    assert_eq!(on_list["vm_id"], "lab-vm", "{on_list}");
    let on_key = client.event("vm:lab-vm", "vm.updated");
    assert_eq!(on_key["state"], "stopped", "{on_key}");

    let listed = client.call("vm.list", json!({}));
    assert!(
        listed["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["vm"]["vm_id"] == "lab-vm")),
        "{listed}"
    );
    let status = client.call("vm.status", json!({ "vm_id": "lab-vm" }));
    assert_eq!(status["vm"]["state"], "stopped", "{status}");
    assert!(status["watermark"]["seq"].as_u64().is_some(), "{status}");

    let duplicate = client.error("vm.create", params);
    assert_eq!(duplicate["code"], "already_exists", "{duplicate}");
    let bad = client.error(
        "vm.create",
        json!({ "name": "host", "vcpus": 1, "memory_mib": 512, "disk_gib": 1 }),
    );
    assert_eq!(bad["code"], "invalid_params", "{bad}");
    let shared_name = client.error(
        "vm.create",
        json!({ "name": "default", "vcpus": 2, "memory_mib": 1024, "disk_gib": 4 }),
    );
    assert_eq!(shared_name["code"], "already_exists", "{shared_name}");
    let missing = client.error("vm.status", json!({ "vm_id": "không có" }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    for params in [
        json!({ "vm_id": "lab-vm", "vcpu": 0, "ram_mib": 1024 }),
        json!({ "vm_id": "lab-vm", "vcpu": 3, "ram_mib": 1024 }),
        json!({ "vm_id": "lab-vm", "vcpu": 2, "ram_mib": 1000 }),
    ] {
        let refused = client.error("vm.resize", params);
        assert_eq!(refused["code"], "invalid_params", "{refused}");
    }
    let resized = client.call(
        "vm.resize",
        json!({ "vm_id": "lab-vm", "vcpu": 4, "ram_mib": 2048 }),
    );
    assert_eq!(resized["cpus"], 4, "{resized}");
    assert_eq!(resized["memory_mib"], 2048, "{resized}");
    let resources = client.call("vm.resource.get", json!({ "vm_id": "lab-vm" }));
    assert_eq!(resources["running"], false, "{resources}");
    assert_eq!(resources["max_vcpu"], 4, "{resources}");
    assert_eq!(resources["mem_min_mib"], 2048, "{resources}");
    let refused = client.error("vm.resource.set", json!({ "vm_id": "lab-vm", "vcpu": 3 }));
    assert_eq!(refused["code"], "invalid_params", "{refused}");
    let changed = client.call(
        "vm.resource.set",
        json!({ "vm_id": "lab-vm", "memory_mib": 4096 }),
    );
    assert_eq!(changed["mem_target_mib"], 4096, "{changed}");

    let empty = client.call("vm.activity.list", json!({ "vm_id": "host" }));
    assert!(empty["items"].is_array(), "{empty}");
    assert!(empty["watermark"]["seq"].as_u64().is_some(), "{empty}");

    // Số liệu của máy tính chủ lấy mẫu ngay sau khi bắt đầu đo.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut samples = Value::Null;
    while Instant::now() < deadline {
        samples = client.call("vm.metrics.get", json!({}));
        if samples["samples"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        samples["samples"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{samples}"
    );
    client.close();

    // Máy đã tạo còn sau khi host khởi động lại.
    let (mut client, _) = Client::open(&profile);
    let listed = client.call("vm.list", json!({}));
    assert!(
        listed["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["vm"]["vm_id"] == "lab-vm")),
        "{listed}"
    );
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "vms", "since": listed["watermark"] }] }),
    );
    let deleted = client.call(
        "vm.delete",
        json!({ "vm_id": "lab-vm", "delete_data": true }),
    );
    assert_eq!(deleted, json!({}), "{deleted}");
    let deleted = client.event("vms", "vm.deleted");
    assert_eq!(deleted["vm_id"], "lab-vm", "{deleted}");
    client.close();
}

#[test]
fn a_machine_that_fails_to_start_leaves_an_error_notification() {
    let profile = ProfileFixture::new();
    let (mut client, _) =
        Client::open_with_env(&profile, &[("WINDAGENT_TEST_DISABLE_WHP", "1".to_owned())]);
    client.call(
        "vm.create",
        json!({ "name": "fail-vm", "vcpus": 2, "memory_mib": 1024, "disk_gib": 4 }),
    );
    let before = client.call("notification.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "notification", "since": before["watermark"] }] }),
    );
    let failed = client.error("vm.start", json!({ "vm_id": "fail-vm" }));
    assert!(
        failed["code"] == "invalid_params" || failed["code"] == "internal",
        "{failed}"
    );
    let added = client.event("notification", "notification.added");
    assert_eq!(added["level"], "error", "{added}");
    assert_eq!(added["target"]["type"], "machine", "{added}");
    assert_eq!(added["target"]["vm_id"], "fail-vm", "{added}");
    let status = client.call("vm.status", json!({ "vm_id": "fail-vm" }));
    assert_eq!(status["vm"]["state"], "error", "{status}");
    client.close();
}

#[test]
fn the_machine_of_a_session_is_in_the_list_with_its_status() {
    let profile = ProfileFixture::new();
    let (session_id, _workspace) = create_session(&profile);
    let directory = profile
        .root()
        .join("vm-data")
        .join("sessions")
        .join(&session_id);
    fs::create_dir_all(&directory).expect("session vm dir");
    let record = json!({
        "session_id": session_id,
        "spec": {
            "processors": 2,
            "memory_mib": 2048,
            "scratch_gib": 6,
            "root_workload": true,
            "network": "default",
        },
    });
    fs::write(directory.join("vm.json"), record.to_string()).expect("vm.json");

    let (mut client, _) = Client::open(&profile);
    let listed = client.call("vm.list", json!({}));
    let item = listed["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["vm"]["vm_id"] == session_id))
        .unwrap_or_else(|| panic!("session machine missing: {listed}"));
    assert_eq!(item["vm"]["session_id"], session_id, "{item}");
    assert_eq!(item["vm"]["cpus"], 2, "{item}");
    assert_eq!(item["vm"]["memory_mib"], 2048, "{item}");
    assert_eq!(item["vm"]["disk_gib"], 6, "{item}");
    let status = client.call("vm.status", json!({ "vm_id": session_id }));
    assert_eq!(status["vm"]["session_id"], session_id, "{status}");
    let duplicate = client.error(
        "vm.create",
        json!({ "name": session_id, "vcpus": 2, "memory_mib": 1024, "disk_gib": 4 }),
    );
    assert_eq!(duplicate["code"], "already_exists", "{duplicate}");
    client.close();
}

#[test]
fn sessions_in_the_shared_machine_are_not_machines_but_have_their_own_screens() {
    let profile = ProfileFixture::new();
    let (session_id, _workspace) = create_session(&profile);
    let log = find_log(profile.root(), &session_id).expect("nhật ký phiên");
    let meta = json!({
        "version": 1,
        "session_id": session_id,
        "vm_name": "default",
        "workspace_root": "C:/ws",
        "model_ref": { "provider_id": "mock", "model_id": "mock-model" },
        "last_acked_seq": 0,
        "exec_id": null,
        "pack_manifest": { "base_id": "", "files": [] },
        "closed": true,
        "gui_enabled": true,
    });
    fs::write(log.with_extension("vm_proxy.json"), meta.to_string()).expect("metadata");

    let (mut client, _) =
        Client::open_with_env(&profile, &[("WINDAGENT_TEST_DISABLE_WHP", "1".to_owned())]);
    let listed = client.call("vm.list", json!({}));
    let ids: Vec<_> = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["vm"]["vm_id"].clone())
        .collect();
    assert_eq!(ids, ["default"], "{listed}");

    let screen = json!({ "vm_id": "default", "session_id": session_id });
    let status = client.call("vm.display.status", screen.clone());
    assert_eq!(status["vm_id"], "default", "{status}");
    assert_eq!(status["session_id"], session_id, "{status}");
    assert_eq!(status["holder"], "agent", "{status}");
    let unsaid = client.error("vm.display.status", json!({ "vm_id": "default" }));
    assert_eq!(unsaid["code"], "invalid_params", "{unsaid}");
    assert_eq!(unsaid["details"]["field"], "session_id", "{unsaid}");
    // Máy tắt thì nói ngay, không chờ hết giờ.
    let started = Instant::now();
    let closed = client.error("vm.display.open", screen);
    assert_eq!(closed["code"], "invalid_state", "{closed}");
    assert!(started.elapsed() < Duration::from_secs(10));
    client.close();
}

fn find_log(root: &std::path::Path, session_id: &str) -> Option<std::path::PathBuf> {
    fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return find_log(&path, session_id);
        }
        (path.file_name()?.to_str()? == format!("{session_id}.jsonl")).then_some(path)
    })
}
