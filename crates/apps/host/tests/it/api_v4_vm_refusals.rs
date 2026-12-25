//! `vm.*` và `vm.shared.*` trên máy không có hypervisor và trên phiên chạy
//! trực tiếp trên host: kiểm tra mã lỗi đúng hợp đồng (không lọt `internal`),
//! kiểm tra từ chối tham số sai (`invalid_params`), và không bao giờ khởi động
//! máy ảo thật.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use windagent_runtime_host::base::settings::default_settings;

const MISSING_VM: &str = "vm-khong-ton-tai";
const SHARED_VM: &str = "default";

struct IsolatedHost {
    _profile: ProfileFixture,
    _workspace: WorkspaceFixture,
    client: Client,
    workspace_id: String,
    session_id: String,
}

impl IsolatedHost {
    fn open() -> Self {
        Self::open_with("host")
    }

    fn open_with(default_execution: &str) -> Self {
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[("mock".to_owned(), 1)]);
        let data_root = profile.root().join("vm-data");
        let runtime_root = profile.root().join("no-runtime");
        let temp_dir = profile.root().join("tmp");
        fs::create_dir_all(&data_root).expect("vm data dir");
        fs::create_dir_all(&temp_dir).expect("temp dir");

        let mut settings = serde_json::to_value(default_settings()).expect("default settings json");
        settings["default_execution"] = json!(default_execution);
        settings["host_permission_mode"] = json!("ask");
        settings["vm"] = json!({
            "processors": 2,
            "ram_mib": 1024,
            "scratch_gib": 4,
            "root_workload": false,
            "network": "default",
            "gui": false,
            "data_root": data_root,
            "runtime_root": runtime_root,
        });
        let config_dir = profile.root().join("config");
        fs::create_dir_all(&config_dir).expect("config dir");
        fs::write(
            config_dir.join("settings.json"),
            serde_json::to_vec_pretty(&settings).expect("encode settings"),
        )
        .expect("write settings.json");

        let temp_value = temp_dir.to_string_lossy().into_owned();
        let (mut client, _) = Client::open_with_env(
            &profile,
            &[
                ("WINDAGENT_TEST_DISABLE_WHP", "1".to_owned()),
                ("TMP", temp_value.clone()),
                ("TEMP", temp_value),
            ],
        );
        let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
        let workspace_id = client.open_workspace(workspace.path());
        let session_id = client.new_session(&workspace_id, "mock");
        Self {
            _profile: profile,
            _workspace: workspace,
            client,
            workspace_id,
            session_id,
        }
    }

    fn create_standalone(&mut self, name: &str) {
        self.client.call(
            "vm.create",
            json!({ "name": name, "vcpus": 2, "memory_mib": 1024, "disk_gib": 4 }),
        );
    }

    fn close(self) {
        self.client.close();
    }
}

fn find_log(root: &Path, session_id: &str) -> Option<PathBuf> {
    fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return find_log(&path, session_id);
        }
        (path.file_name()?.to_str()? == format!("{session_id}.jsonl")).then_some(path)
    })
}

fn wait_for_log(root: &Path, session_id: &str) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(path) = find_log(root, session_id) {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "không thấy tệp log của phiên {session_id} trong {}",
            root.display()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn job_error_code(client: &mut Client, method: &str, params: Value) -> (String, Value) {
    let started = client.call(method, params);
    let job = client.wait_job(&started);
    assert_eq!(job["state"], "failed", "{method}: {job}");
    let code = job["error"]["code"].as_str().unwrap_or_default().to_owned();
    (code, job)
}

#[test]
fn display_ticket_and_lease_refuse_missing_host_and_unattached_sessions() {
    let mut host = IsolatedHost::open();
    let sid = host.session_id.clone();

    // vm.display.ticket
    let missing = host
        .client
        .error("vm.display.ticket", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");

    let on_host = host
        .client
        .error("vm.display.ticket", json!({ "vm_id": "host" }));
    assert_eq!(on_host["code"], "unsupported", "{on_host}");

    let shared_missing_session = host
        .client
        .error("vm.display.ticket", json!({ "vm_id": SHARED_VM }));
    assert_eq!(
        shared_missing_session["code"], "invalid_params",
        "{shared_missing_session}"
    );
    assert_eq!(
        shared_missing_session["details"]["field"], "session_id",
        "{shared_missing_session}"
    );

    let shared_host_session = host.client.error(
        "vm.display.ticket",
        json!({ "vm_id": SHARED_VM, "session_id": sid }),
    );
    assert_eq!(
        shared_host_session["code"], "invalid_params",
        "{shared_host_session}"
    );
    assert_eq!(
        shared_host_session["details"]["field"], "session_id",
        "{shared_host_session}"
    );

    let host_session = host
        .client
        .error("vm.display.ticket", json!({ "vm_id": sid }));
    assert_ne!(host_session["code"], "internal", "{host_session}");
    assert_eq!(host_session["code"], "invalid_params", "{host_session}");

    for bad in [
        json!({}),
        json!({ "vm_id": SHARED_VM, "session_id": null }),
        json!({ "vm_id": SHARED_VM, "extra": true }),
    ] {
        let err = host.client.error("vm.display.ticket", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.display.lease
    let missing = host.client.error(
        "vm.display.lease",
        json!({ "vm_id": MISSING_VM, "holder": "human" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    let on_host = host.client.error(
        "vm.display.lease",
        json!({ "vm_id": "host", "holder": "human" }),
    );
    assert_eq!(on_host["code"], "unsupported", "{on_host}");

    let shared_missing_session = host.client.error(
        "vm.display.lease",
        json!({ "vm_id": SHARED_VM, "holder": "human" }),
    );
    assert_eq!(
        shared_missing_session["code"], "invalid_params",
        "{shared_missing_session}"
    );
    assert_eq!(
        shared_missing_session["details"]["field"], "session_id",
        "{shared_missing_session}"
    );

    let shared_host_session = host.client.error(
        "vm.display.lease",
        json!({ "vm_id": SHARED_VM, "session_id": sid, "holder": "human" }),
    );
    assert_eq!(
        shared_host_session["code"], "invalid_params",
        "{shared_host_session}"
    );
    assert_eq!(
        shared_host_session["details"]["field"], "session_id",
        "{shared_host_session}"
    );

    let host_session = host.client.error(
        "vm.display.lease",
        json!({ "vm_id": sid, "holder": "human" }),
    );
    assert_ne!(host_session["code"], "internal", "{host_session}");
    assert_eq!(host_session["code"], "invalid_params", "{host_session}");

    for bad in [
        json!({}),
        json!({ "vm_id": sid }),
        json!({ "vm_id": sid, "holder": "robot" }),
    ] {
        let err = host.client.error("vm.display.lease", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    host.close();
}

/// What a new profile meets: machines are the default, but this computer has
/// none.
#[test]
fn first_session_of_a_new_profile_starts_without_a_machine() {
    let mut host = IsolatedHost::open_with("vm");
    let mut create = |more: serde_json::Value| {
        let mut params = json!({
            "workspace_id": host.workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
        });
        for (key, value) in more.as_object().expect("params") {
            params[key] = value.clone();
        }
        host.client.reply("session.create", params)
    };

    let conducting = create(json!({ "mode": "orchestrate" }));
    let result = &conducting["result"];
    assert_eq!(result["session"]["execution"], "host", "{conducting}");
    assert!(result.get("fallback_reason").is_none(), "{conducting}");

    let refused = create(json!({ "mode": "orchestrate", "execution": "vm" }));
    assert!(refused.get("error").is_some(), "{refused}");

    let normal = create(json!({}));
    let result = &normal["result"];
    assert_eq!(result["session"]["execution"], "host", "{normal}");
    assert_eq!(
        result["fallback_reason"],
        "Máy này chưa cài gói máy ảo nên hội thoại chạy trên máy của bạn.",
        "{normal}"
    );
    host.close();
}

#[test]
fn exec_output_forget_and_process_list_refuse_invalid_targets_and_host_sessions() {
    let mut host = IsolatedHost::open();
    host.create_standalone("stand-exec");
    let sid = host.session_id.clone();

    // vm.exec.output
    let missing = host.client.error(
        "vm.exec.output",
        json!({ "vm_id": MISSING_VM, "exec_id": "exec-1" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    for unsupported_id in ["host", SHARED_VM, "stand-exec"] {
        let err = host.client.error(
            "vm.exec.output",
            json!({ "vm_id": unsupported_id, "exec_id": "exec-1" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }

    let on_host_session = host.client.error(
        "vm.exec.output",
        json!({ "vm_id": sid, "exec_id": "exec-1" }),
    );
    assert_ne!(on_host_session["code"], "internal", "{on_host_session}");
    assert_eq!(on_host_session["code"], "not_found", "{on_host_session}");

    for bad in [
        json!({}),
        json!({ "vm_id": sid }),
        json!({ "vm_id": sid, "exec_id": "exec-1", "max_bytes": -1 }),
    ] {
        let err = host.client.error("vm.exec.output", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.exec.forget
    let missing = host.client.error(
        "vm.exec.forget",
        json!({ "vm_id": MISSING_VM, "exec_id": "exec-1" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    for unsupported_id in ["host", SHARED_VM, "stand-exec"] {
        let err = host.client.error(
            "vm.exec.forget",
            json!({ "vm_id": unsupported_id, "exec_id": "exec-1" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }

    let on_host_session = host.client.error(
        "vm.exec.forget",
        json!({ "vm_id": sid, "exec_id": "exec-1" }),
    );
    assert_ne!(on_host_session["code"], "internal", "{on_host_session}");
    assert_eq!(on_host_session["code"], "not_found", "{on_host_session}");

    for bad in [json!({}), json!({ "vm_id": sid })] {
        let err = host.client.error("vm.exec.forget", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.process.list
    let missing = host
        .client
        .error("vm.process.list", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");

    for unsupported_id in ["host", SHARED_VM, "stand-exec"] {
        let err = host
            .client
            .error("vm.process.list", json!({ "vm_id": unsupported_id }));
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }

    let empty = host.client.call("vm.process.list", json!({ "vm_id": sid }));
    assert_eq!(empty["items"], json!([]), "{empty}");
    assert_eq!(empty["busy"], false, "{empty}");
    assert!(empty["sampled_ms"].as_u64().is_some(), "{empty}");

    for bad in [json!({}), json!({ "vm_id": 123 })] {
        let err = host.client.error("vm.process.list", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    host.close();
}

#[test]
fn terminal_methods_refuse_missing_targets_unknown_ids_and_bad_params() {
    let mut host = IsolatedHost::open();
    let sid = host.session_id.clone();

    // vm.terminal.open
    let missing = host.client.error(
        "vm.terminal.open",
        json!({ "vm_id": MISSING_VM, "cols": 80, "rows": 24 }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.terminal.open",
            json!({ "vm_id": unsupported_id, "cols": 80, "rows": 24 }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let no_vm = host.client.error(
        "vm.terminal.open",
        json!({ "vm_id": sid, "cols": 80, "rows": 24 }),
    );
    assert_ne!(no_vm["code"], "internal", "{no_vm}");
    assert_eq!(no_vm["code"], "invalid_params", "{no_vm}");
    for bad in [
        json!({ "vm_id": sid, "cols": 0, "rows": 24 }),
        json!({ "vm_id": sid, "cols": 80, "rows": 0 }),
        json!({ "vm_id": sid, "cols": 70_000, "rows": 24 }),
        json!({ "vm_id": sid }),
    ] {
        let err = host.client.error("vm.terminal.open", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.terminal.read
    let missing = host.client.error(
        "vm.terminal.read",
        json!({ "vm_id": MISSING_VM, "terminal_id": "term-1", "offset": 0 }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.terminal.read",
            json!({ "vm_id": unsupported_id, "terminal_id": "term-1", "offset": 0 }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let unknown_term = host.client.error(
        "vm.terminal.read",
        json!({ "vm_id": sid, "terminal_id": "term-missing", "offset": 0 }),
    );
    assert_eq!(unknown_term["code"], "not_found", "{unknown_term}");
    for bad in [
        json!({ "vm_id": sid, "terminal_id": "term-1" }),
        json!({ "vm_id": sid, "offset": 0 }),
    ] {
        let err = host.client.error("vm.terminal.read", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.terminal.write
    let missing = host.client.error(
        "vm.terminal.write",
        json!({ "vm_id": MISSING_VM, "terminal_id": "term-1", "data_base64": "aGkK" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.terminal.write",
            json!({ "vm_id": unsupported_id, "terminal_id": "term-1", "data_base64": "aGkK" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let unknown_term = host.client.error(
        "vm.terminal.write",
        json!({ "vm_id": sid, "terminal_id": "term-missing", "data_base64": "aGkK" }),
    );
    assert_eq!(unknown_term["code"], "not_found", "{unknown_term}");
    for bad in [
        json!({ "vm_id": sid, "terminal_id": "term-missing", "data_base64": "!!!not-base64!!!" }),
        json!({ "vm_id": sid, "terminal_id": "term-1" }),
    ] {
        let err = host.client.error("vm.terminal.write", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.terminal.resize
    let missing = host.client.error(
        "vm.terminal.resize",
        json!({ "vm_id": MISSING_VM, "terminal_id": "term-1", "cols": 80, "rows": 24 }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.terminal.resize",
            json!({ "vm_id": unsupported_id, "terminal_id": "term-1", "cols": 80, "rows": 24 }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let unknown_term = host.client.error(
        "vm.terminal.resize",
        json!({ "vm_id": sid, "terminal_id": "term-missing", "cols": 80, "rows": 24 }),
    );
    assert_eq!(unknown_term["code"], "not_found", "{unknown_term}");
    for bad in [
        json!({ "vm_id": sid, "terminal_id": "term-missing", "cols": 0, "rows": 24 }),
        json!({ "vm_id": sid, "terminal_id": "term-missing", "cols": 80, "rows": 0 }),
        json!({ "vm_id": sid, "terminal_id": "term-missing", "cols": 70_000, "rows": 24 }),
        json!({ "vm_id": sid, "terminal_id": "term-1" }),
    ] {
        let err = host.client.error("vm.terminal.resize", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.terminal.close
    let missing = host.client.error(
        "vm.terminal.close",
        json!({ "vm_id": MISSING_VM, "terminal_id": "term-1" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.terminal.close",
            json!({ "vm_id": unsupported_id, "terminal_id": "term-1" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let unknown_term = host.client.error(
        "vm.terminal.close",
        json!({ "vm_id": sid, "terminal_id": "term-missing" }),
    );
    assert_eq!(unknown_term["code"], "not_found", "{unknown_term}");
    let bad = host
        .client
        .error("vm.terminal.close", json!({ "vm_id": sid }));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    host.close();
}

#[test]
fn kill_network_set_export_log_and_console_handle_missing_and_non_vm_targets() {
    let mut host = IsolatedHost::open();
    host.create_standalone("stand-ops");
    let sid = host.session_id.clone();

    // vm.kill
    let missing = host.client.error("vm.kill", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    let on_host = host.client.error("vm.kill", json!({ "vm_id": "host" }));
    assert_eq!(on_host["code"], "unsupported", "{on_host}");
    let shared_stopped = host.client.error("vm.kill", json!({ "vm_id": SHARED_VM }));
    assert_eq!(shared_stopped["code"], "invalid_state", "{shared_stopped}");
    let standalone_stopped = host
        .client
        .error("vm.kill", json!({ "vm_id": "stand-ops" }));
    assert_eq!(
        standalone_stopped["code"], "invalid_state",
        "{standalone_stopped}"
    );
    assert_eq!(
        standalone_stopped["details"]["state"], "stopped",
        "{standalone_stopped}"
    );
    let host_session = host.client.error("vm.kill", json!({ "vm_id": sid }));
    assert_eq!(host_session["code"], "not_found", "{host_session}");
    let bad = host.client.error("vm.kill", json!({}));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    // vm.network.set
    let missing = host.client.error(
        "vm.network.set",
        json!({ "vm_id": MISSING_VM, "preset": "offline" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.network.set",
            json!({ "vm_id": unsupported_id, "preset": "offline" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    for bad_port in [0u32, 70_000] {
        let err = host.client.error(
            "vm.network.set",
            json!({ "vm_id": sid, "preset": "proxy_only", "proxy_port": bad_port }),
        );
        assert_eq!(err["code"], "invalid_params", "{bad_port}: {err}");
    }
    let host_session = host.client.error(
        "vm.network.set",
        json!({ "vm_id": sid, "preset": "offline" }),
    );
    assert_eq!(host_session["code"], "not_found", "{host_session}");
    let standalone = host.client.call(
        "vm.network.set",
        json!({ "vm_id": "stand-ops", "preset": "offline" }),
    );
    assert_eq!(standalone["network"], "offline", "{standalone}");
    for bad in [
        json!({ "vm_id": sid }),
        json!({ "vm_id": sid, "preset": "bogus" }),
    ] {
        let err = host.client.error("vm.network.set", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.export & vm.import
    for unsupported_id in ["host", SHARED_VM, "stand-ops"] {
        let err = host
            .client
            .error("vm.export", json!({ "vm_id": unsupported_id }));
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let shared_import = host
        .client
        .error("vm.import", json!({ "vm_id": SHARED_VM }));
    assert_eq!(shared_import["code"], "unsupported", "{shared_import}");
    let bad = host.client.error("vm.export", json!({}));
    assert_eq!(bad["code"], "invalid_params", "{bad}");
    let (code, job) = job_error_code(
        &mut host.client,
        "vm.export",
        json!({ "vm_id": MISSING_VM }),
    );
    assert_eq!(code, "not_found", "{job}");
    let (code, job) = job_error_code(&mut host.client, "vm.export", json!({ "vm_id": sid }));
    assert_eq!(code, "not_found", "{job}");

    // vm.log
    let missing = host.client.error("vm.log", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host
            .client
            .error("vm.log", json!({ "vm_id": unsupported_id }));
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let host_session = host.client.error("vm.log", json!({ "vm_id": sid }));
    assert_eq!(host_session["code"], "not_found", "{host_session}");
    let standalone = host.client.error("vm.log", json!({ "vm_id": "stand-ops" }));
    assert_eq!(standalone["code"], "not_found", "{standalone}");
    for bad in [json!({}), json!({ "vm_id": sid, "tail_lines": -1 })] {
        let err = host.client.error("vm.log", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.console
    let missing = host
        .client
        .error("vm.console", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    let on_host = host.client.error("vm.console", json!({ "vm_id": "host" }));
    assert_eq!(on_host["code"], "unsupported", "{on_host}");
    for idle_id in [SHARED_VM, "stand-ops", sid.as_str()] {
        let out = host.client.call("vm.console", json!({ "vm_id": idle_id }));
        assert_eq!(out["text"], "", "{idle_id}: {out}");
        assert_eq!(out["truncated"], false, "{idle_id}: {out}");
    }
    for bad in [json!({}), json!({ "vm_id": sid, "max_bytes": -1 })] {
        let err = host.client.error("vm.console", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    host.close();
}

#[test]
fn orphan_clean_and_gui_template_query_without_booting_and_reject_bad_params() {
    let mut host = IsolatedHost::open();

    // vm.orphan.clean (isolated profile + isolated TMP/TEMP)
    let cleaned = host.client.call("vm.orphan.clean", json!({}));
    assert_eq!(cleaned["items"], json!([]), "{cleaned}");
    assert_eq!(cleaned["freed_bytes"], 0, "{cleaned}");
    let bad = host
        .client
        .error("vm.orphan.clean", json!({ "apply": true }));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    // vm.gui_template (build: false never boots a machine)
    let template = host
        .client
        .call("vm.gui_template", json!({ "build": false }));
    assert_eq!(template["state"], "missing", "{template}");
    for bad in [
        json!({}),
        json!({ "build": "no" }),
        json!({ "build": false, "extra": 1 }),
    ] {
        let err = host.client.error("vm.gui_template", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    host.close();
}

#[test]
fn shared_vm_methods_reject_invalid_params_before_booting() {
    let mut host = IsolatedHost::open();

    // vm.shared.start: only invalid params that fail before booting a real VM
    for bad in [
        json!({ "processors": "two" }),
        json!({ "name": null }),
        json!({ "extra": true }),
    ] {
        let err = host.client.error("vm.shared.start", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }
    for bad_job_params in [
        json!({ "name": "../bad" }),
        json!({ "processors": 3 }),
        json!({ "memory_mib": 1000 }),
        json!({ "disk_gib": 0 }),
    ] {
        let (code, job) = job_error_code(&mut host.client, "vm.shared.start", bad_job_params);
        assert_eq!(code, "invalid_params", "{job}");
    }

    // vm.shared.stop
    for bad in [
        json!({}),
        json!({ "force": "yes" }),
        json!({ "name": null, "force": false }),
    ] {
        let err = host.client.error("vm.shared.stop", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }
    let bad_name = host.client.error(
        "vm.shared.stop",
        json!({ "name": "../bad", "force": false }),
    );
    assert_eq!(bad_name["code"], "invalid_params", "{bad_name}");
    let stopped = host
        .client
        .call("vm.shared.stop", json!({ "force": false }));
    assert_eq!(stopped["name"], SHARED_VM, "{stopped}");
    assert_eq!(stopped["state"], "not_created", "{stopped}");

    // vm.shared.resource.set
    for bad in [
        json!({ "processors": "two" }),
        json!({ "memory_mib": -1 }),
        json!({ "name": null }),
    ] {
        let err = host.client.error("vm.shared.resource.set", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }
    let bad_name = host.client.error(
        "vm.shared.resource.set",
        json!({ "name": "../bad", "processors": 2 }),
    );
    assert_eq!(bad_name["code"], "invalid_params", "{bad_name}");
    let noop = host.client.call("vm.shared.resource.set", json!({}));
    assert_eq!(noop["name"], SHARED_VM, "{noop}");
    assert_eq!(noop["state"], "not_created", "{noop}");

    // vm.shared.disk.resize
    for bad in [
        json!({}),
        json!({ "disk_gib": -1 }),
        json!({ "name": null, "disk_gib": 40 }),
    ] {
        let err = host.client.error("vm.shared.disk.resize", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }
    for bad_job_params in [
        json!({ "name": "../bad", "disk_gib": 40 }),
        json!({ "disk_gib": 0 }),
        json!({ "disk_gib": 2048 }),
    ] {
        let (code, job) = job_error_code(&mut host.client, "vm.shared.disk.resize", bad_job_params);
        assert_eq!(code, "invalid_params", "{job}");
    }

    // vm.shared.template.build: valid `{}` spawns a template VM build, so only
    // check schema refusal before starting any job.
    let bad = host
        .client
        .error("vm.shared.template.build", json!({ "force": true }));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    // vm.shared.cleanup
    for bad in [
        json!({ "older_than_s": -1 }),
        json!({ "name": null }),
        json!({ "extra": 1 }),
    ] {
        let err = host.client.error("vm.shared.cleanup", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }
    let (code, job) = job_error_code(
        &mut host.client,
        "vm.shared.cleanup",
        json!({ "name": "../bad" }),
    );
    assert_eq!(code, "invalid_params", "{job}");

    host.close();
}

#[test]
fn sync_changes_diff_log_and_resolve_refuse_missing_and_invalid_params() {
    let mut host = IsolatedHost::open();
    let sid = host.session_id.clone();

    // vm.sync.changes
    let missing = host
        .client
        .error("vm.sync.changes", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host
            .client
            .error("vm.sync.changes", json!({ "vm_id": unsupported_id }));
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    let empty = host.client.call("vm.sync.changes", json!({ "vm_id": sid }));
    assert_eq!(empty["items"], json!([]), "{empty}");
    assert!(empty["computed_ms"].as_u64().is_some(), "{empty}");
    let bad = host.client.error("vm.sync.changes", json!({}));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    // vm.sync.diff
    let missing = host.client.error(
        "vm.sync.diff",
        json!({ "vm_id": MISSING_VM, "path": "README.md" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.sync.diff",
            json!({ "vm_id": unsupported_id, "path": "README.md" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    for bad_path in [
        "../escape.txt",
        "/etc/passwd",
        "",
        ".git/config",
        "target/out",
    ] {
        let err = host
            .client
            .error("vm.sync.diff", json!({ "vm_id": sid, "path": bad_path }));
        assert_eq!(err["code"], "invalid_params", "{bad_path}: {err}");
    }
    let diff = host
        .client
        .call("vm.sync.diff", json!({ "vm_id": sid, "path": "README.md" }));
    assert_eq!(diff["path"], "README.md", "{diff}");
    assert!(diff["host"].is_string(), "{diff}");
    assert!(diff.get("guest").is_none(), "{diff}");
    assert_eq!(diff["binary"], false, "{diff}");
    assert_eq!(diff["too_large"], false, "{diff}");
    for bad in [json!({}), json!({ "vm_id": sid })] {
        let err = host.client.error("vm.sync.diff", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.sync.log
    let missing = host
        .client
        .error("vm.sync.log", json!({ "vm_id": MISSING_VM }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host
            .client
            .error("vm.sync.log", json!({ "vm_id": unsupported_id }));
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    for bad_cursor in ["not-a-cursor", "abc|def"] {
        let err = host
            .client
            .error("vm.sync.log", json!({ "vm_id": sid, "cursor": bad_cursor }));
        assert_eq!(err["code"], "invalid_params", "{bad_cursor}: {err}");
    }
    let log = host.client.call("vm.sync.log", json!({ "vm_id": sid }));
    assert_eq!(log["items"], json!([]), "{log}");
    assert!(log["watermark"]["seq"].as_u64().is_some(), "{log}");
    for bad in [json!({}), json!({ "vm_id": sid, "limit": -1 })] {
        let err = host.client.error("vm.sync.log", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    // vm.sync.resolve
    let missing = host.client.error(
        "vm.sync.resolve",
        json!({ "vm_id": MISSING_VM, "path": "README.md", "keep": "host" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    for unsupported_id in ["host", SHARED_VM] {
        let err = host.client.error(
            "vm.sync.resolve",
            json!({ "vm_id": unsupported_id, "path": "README.md", "keep": "host" }),
        );
        assert_eq!(err["code"], "unsupported", "{unsupported_id}: {err}");
    }
    for bad in [
        json!({}),
        json!({ "vm_id": sid, "path": "README.md" }),
        json!({ "vm_id": sid, "path": "README.md", "keep": "both" }),
    ] {
        let err = host.client.error("vm.sync.resolve", bad);
        assert_eq!(err["code"], "invalid_params", "{err}");
    }

    host.close();
}

#[test]
fn shared_resource_set_disk_resize_and_cleanup_return_contract_codes_when_stopped() {
    let mut host = IsolatedHost::open();

    let bad_vcpu = host
        .client
        .error("vm.shared.resource.set", json!({ "processors": 3 }));
    assert_eq!(bad_vcpu["code"], "invalid_params", "{bad_vcpu}");

    let bad_memory = host
        .client
        .error("vm.shared.resource.set", json!({ "memory_mib": 1000 }));
    assert_eq!(bad_memory["code"], "invalid_params", "{bad_memory}");

    let uncreated_resources = host
        .client
        .error("vm.shared.resource.set", json!({ "processors": 2 }));
    assert_eq!(
        uncreated_resources["code"], "not_found",
        "{uncreated_resources}"
    );

    let (disk_code, disk_job) = job_error_code(
        &mut host.client,
        "vm.shared.disk.resize",
        json!({ "disk_gib": 64 }),
    );
    assert_eq!(disk_code, "not_found", "{disk_job}");

    let (cleanup_code, cleanup_job) = job_error_code(
        &mut host.client,
        "vm.shared.cleanup",
        json!({ "name": SHARED_VM }),
    );
    assert_eq!(cleanup_code, "invalid_state", "{cleanup_job}");

    let (start_code, start_job) = job_error_code(&mut host.client, "vm.shared.start", json!({}));
    assert_eq!(start_code, "invalid_params", "{start_job}");

    host.close();
}

#[test]
fn sync_resolve_rejects_bad_path_with_invalid_params_and_non_vm_session_without_internal() {
    let mut host = IsolatedHost::open();
    let sid = host.session_id.clone();

    let bad_path = host.client.error(
        "vm.sync.resolve",
        json!({ "vm_id": sid, "path": "../escape.txt", "keep": "guest" }),
    );
    assert_eq!(bad_path["code"], "invalid_params", "{bad_path}");

    for keep in ["guest", "host"] {
        let no_vm = host.client.error(
            "vm.sync.resolve",
            json!({ "vm_id": sid, "path": "README.md", "keep": keep }),
        );
        assert_eq!(no_vm["code"], "not_found", "keep={keep}: {no_vm}");
    }

    let shared_sid = host.client.new_session(&host.workspace_id, "mock");
    let log = wait_for_log(host._profile.root(), &shared_sid);
    let meta = json!({
        "version": 1,
        "session_id": shared_sid,
        "vm_name": SHARED_VM,
        "workspace_root": host._workspace.path(),
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "last_acked_seq": 0,
        "exec_id": null,
        "pack_manifest": { "base_id": "", "files": [] },
        "closed": false,
        "gui_enabled": false,
    });
    fs::write(log.with_extension("vm_proxy.json"), meta.to_string()).expect("metadata");

    let on_shared = host.client.error(
        "vm.sync.resolve",
        json!({ "vm_id": shared_sid, "path": "README.md", "keep": "guest" }),
    );
    assert_eq!(on_shared["code"], "invalid_state", "{on_shared}");
    assert_eq!(
        on_shared["message"],
        "Phiên này chạy trong máy ảo dùng chung nên không có xung đột để giải quyết.",
        "{on_shared}"
    );

    host.close();
}
