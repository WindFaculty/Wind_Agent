//! E2E WHP thật: máy ảo dùng chung nhìn từ API v4, đúng đường giao diện đi.
//!
//! Host thật, một phiên đặt trong máy ảo dùng chung có màn hình. Agent chạy một
//! lệnh rồi mở một ứng dụng: cả hai phải có trong `vm.activity` của máy dùng
//! chung với đúng phiên, máy phải có số liệu, và màn hình mở bằng
//! `vm.display.open` phải nói RFB.
//!
//! Chạy bằng:
//! ```powershell
//! $env:TMP = 'D:\wt'; $env:TEMP = 'D:\wt'
//! $env:WINDAGENT_GUESTD_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guestd"
//! $env:WINDAGENT_GUEST_RUNTIME_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guest-runtime"
//! cargo test -p windagent-runtime-host --test vm_shared_v4_e2e -- --ignored --nocapture
//! ```

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use windagent_agent_api::guest::decode_base64;
use windagent_vm::{VmManager, VmRoot};

const VM: &str = "default";
/// Lần đầu máy phải tải và cài gói màn hình.
const INSTALL: Duration = Duration::from_secs(1200);

struct Machine(VmRoot);

impl Drop for Machine {
    fn drop(&mut self) {
        let manager = VmManager::for_agent_vms(self.0.clone());
        let _ = manager.kill(VM);
        let _ = manager.delete(VM, true);
    }
}

fn binary(name: &str) -> String {
    let path = PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("cần đặt {name}")));
    assert!(path.is_file(), "{name}: {}", path.display());
    path.canonicalize()
        .expect("đường dẫn đầy đủ")
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned()
}

fn write_open_catalog(profile: &ProfileFixture, providers: &[(&str, u16)]) {
    let provider_entries: Vec<Value> = providers
        .iter()
        .map(|(id, port)| {
            json!({
                "id": id,
                "name": format!("Mock {id}"),
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{port}/v1"),
                "auth": "none",
                "include_usage": false,
            })
        })
        .collect();
    let model_entries: Vec<Value> = providers
        .iter()
        .map(|(id, _)| {
            json!({
                "provider_id": id,
                "model_id": id,
                "display_name": format!("Mock {id}"),
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            })
        })
        .collect();
    let catalog = json!({ "providers": provider_entries, "models": model_entries });
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("encode catalog"),
    )
    .expect("write catalog");
}

/// Hỏi lại tới khi được, in lỗi khi nó đổi.
fn until_ok(client: &mut Client, method: &str, params: &Value, limit: Duration) -> Value {
    let deadline = Instant::now() + limit;
    let mut last = String::new();
    loop {
        let mut reply = client.reply(method, params.clone());
        if reply.get("error").is_none() {
            return reply["result"].take();
        }
        let error = reply["error"]["message"].to_string();
        if error != last {
            eprintln!("[E2E] {method}: {error}");
            last = error;
        }
        assert!(Instant::now() < deadline, "{method}: {reply}");
        std::thread::sleep(Duration::from_secs(3));
    }
}

fn first_bytes(url: &str) -> String {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let (mut socket, _) = tokio_tungstenite::connect_async(url)
                .await
                .expect("vé hợp lệ");
            tokio::time::timeout(Duration::from_secs(180), async {
                loop {
                    match socket.next().await {
                        Some(Ok(Message::Binary(bytes))) => {
                            break String::from_utf8_lossy(&bytes).into_owned();
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        other => panic!("màn hình đóng sớm: {other:?}"),
                    }
                }
            })
            .await
            .expect("màn hình phải gửi byte đầu")
        })
}

#[test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
fn may_dung_chung_co_nhat_ky_so_lieu_va_man_hinh_theo_phien() {
    let env =
        ["WINDAGENT_GUESTD_BIN", "WINDAGENT_GUEST_RUNTIME_BIN"].map(|name| (name, binary(name)));
    let pkg = std::env::var("WINDAGENT_VM_G6_PKG")
        .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_owned());

    let profile = ProfileFixture::new();
    let data_root = profile.root().join("vm-data");
    std::fs::create_dir_all(&data_root).expect("vm data");
    let _machine = Machine(VmRoot::with_runtime_root(
        data_root.clone(),
        PathBuf::from(&pkg),
    ));
    let mut settings =
        serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
            .expect("settings");
    settings["vm"] = json!({
        "processors": 2, "ram_mib": 4096, "scratch_gib": 8, "root_workload": true,
        "network": "default", "gui": true,
        "data_root": data_root, "runtime_root": pkg,
    });
    settings["agent_vm"] = json!({
        "processors": 2, "memory_mib": 4096, "disk_gib": 8, "vm_name": VM,
        "shared_sessions": true, "autoscale_cpu": false, "autoscale_memory": false,
    });
    let config = profile.root().join("config");
    std::fs::create_dir_all(&config).expect("config");
    std::fs::write(config.join("settings.json"), settings.to_string()).expect("settings.json");

    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "echo wa-shared-ok; uname -s" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "gui_act",
            json!({ "action": "launch_app", "app": "zenity", "args": ["--info", "--text=Xin chào"] }),
        )]),
        MockStep::Text("Đã xong.".to_owned()),
    ]);
    write_open_catalog(&profile, &[("mock", mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open_with_env(&profile, &env);
    let opened = client.call("workspace.open", json!({ "path": workspace.path() }));
    let workspace_id = opened["workspace_id"].clone();
    let created = client.reply_within(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "vm",
            "permission": "auto",
        }),
        Duration::from_secs(600),
    );
    assert!(created.get("error").is_none(), "{created}");
    assert!(
        created["result"].get("fallback_reason").is_none(),
        "{created}"
    );
    let session_id = created["result"]["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    eprintln!("[E2E] phiên {session_id} trong máy ảo dùng chung");

    let listed = client.call("vm.list", json!({}));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(listed["items"][0]["vm"]["vm_id"], VM, "{listed}");
    assert_eq!(listed["items"][0]["vm"]["state"], "running", "{listed}");

    let screen = json!({ "vm_id": VM, "session_id": session_id });
    let shown = until_ok(&mut client, "vm.display.open", &screen, INSTALL);
    assert_eq!(shown["status"]["session_id"], session_id, "{shown}");
    let banner = first_bytes(shown["stream"]["url"].as_str().expect("url"));
    assert!(banner.starts_with("RFB 003.00"), "{banner:?}");
    eprintln!("[E2E] màn hình của phiên: {}", banner.trim_end());

    client.call(
        "turn.start",
        json!({
            "session_id": session_id,
            "content": [{ "type": "text", "text": "Chạy lệnh rồi mở ứng dụng." }],
        }),
    );
    let of_session = json!({ "vm_id": VM, "session_id": session_id });
    let deadline = Instant::now() + Duration::from_secs(180);
    let items = loop {
        let listed = client.call("vm.activity.list", of_session.clone());
        let items = listed["items"].as_array().cloned().expect("items");
        if items.iter().any(|item| item["kind"] == "launch_app") {
            break items;
        }
        assert!(
            Instant::now() < deadline,
            "không có thao tác màn hình: {listed}"
        );
        std::thread::sleep(Duration::from_secs(1));
    };
    eprintln!(
        "[E2E] nhật ký: {}",
        serde_json::to_string_pretty(&items).expect("json")
    );
    assert!(
        items.iter().any(|item| item["text"]
            .as_str()
            .is_some_and(|text| text.contains("wa-shared-ok"))),
        "{items:?}"
    );
    for item in &items {
        assert_eq!(item["session_id"], session_id, "{item}");
        assert!(item["tool_call_id"].is_string(), "{item}");
    }
    let framed = items
        .iter()
        .find(|item| item["frame"].is_string())
        .expect("thao tác màn hình phải kèm ảnh");
    let blob = client.call("blob.read", json!({ "blob_id": framed["frame"] }));
    assert!(blob.to_string().len() > 1000, "ảnh rỗng");
    if let (Some(path), Some(data)) = (
        std::env::var_os("WINDAGENT_GUI_SHOT"),
        blob["data"].as_str(),
    ) {
        std::fs::write(path, decode_base64(data).expect("base64")).expect("ghi ảnh");
    }
    let on_host = client.call(
        "vm.activity.list",
        json!({ "vm_id": "host", "session_id": session_id }),
    );
    assert_eq!(on_host["items"], json!([]), "{on_host}");

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let metrics = client.call("vm.metrics.get", json!({ "vm_id": VM }));
        if let Some(sample) = metrics["samples"].as_array().and_then(|all| all.last()) {
            eprintln!("[E2E] số liệu: {sample}");
            assert!(sample["memory_used_bytes"].as_u64().is_some(), "{sample}");
            break;
        }
        assert!(Instant::now() < deadline, "máy dùng chung không có số liệu");
        std::thread::sleep(Duration::from_secs(2));
    }
    client.call("vm.display.close", screen);
    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    client.close();
}
