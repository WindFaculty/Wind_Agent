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
//! cargo test -p windagent-runtime-host --test it vm_shared_v4_e2e:: -- --ignored --nocapture
//! ```
//!
//! Sau `bun run build` thì thử được chính bản sẽ phát hành, với gói máy ảo đi
//! kèm nó. Khi đó không cần hai biến trên:
//! ```powershell
//! $env:WINDAGENT_TEST_HOST = "$PWD\target\x86_64-pc-windows-msvc\release\windagent-runtime-host.exe"
//! ```
//! `WINDAGENT_TEST_HOST` trỏ vào bản đã cài và `WINDAGENT_TEST_INSTALLER` trỏ vào
//! bộ cài thì `may_ao_song_qua_mot_lan_host_bi_giet` còn cập nhật ứng dụng trong
//! lúc máy ảo chạy.

use crate::common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, host_program, tool};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use windagent_testkit::wait_until_or_panic;
use windagent_text::{decode_base64, encode_base64, sha256_hex};
use windagent_vm::shipped::ShippedPackage;
use windagent_vm::{VmManager, VmRoot};

const VM: &str = "default";
/// Để lại đúng những gì một lần ngắt đột ngột để lại: tệp đã cài mà rỗng, và
/// chưa có dấu là mọi thứ đã xuống đĩa.
const CUT_OFF: &str = "rm -f /opt/windagent/gui-installed; \
    for f in /etc/xdg/openbox/rc.xml /opt/cua-driver/cua-driver; do rm -f $f; : > $f; done; \
    chmod +x /opt/cua-driver/cua-driver; sync; echo wa-cut-off";
/// Lần đầu máy phải tải và cài gói màn hình.
const INSTALL: Duration = Duration::from_secs(1200);
const ALLOW: &str = r#"{"verdict":"allow","category":"test","reason":"Cho phép trong test."}"#;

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

fn ask(client: &mut Client, session_id: &str, text: &str) {
    until_ok(
        client,
        "turn.start",
        &json!({
            "session_id": session_id,
            "content": [{ "type": "text", "text": text }],
        }),
        Duration::from_secs(120),
    );
}

/// Nhật ký của phiên, mới nhất trước, ngay khi có dòng cần tìm.
fn activities(
    client: &mut Client,
    session_id: &str,
    wanted: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let listed = client.call(
            "vm.activity.list",
            json!({ "vm_id": VM, "session_id": session_id }),
        );
        let items = listed["items"].as_array().cloned().expect("items");
        if items.iter().any(&wanted) {
            return items;
        }
        assert!(
            Instant::now() < deadline,
            "không thấy dòng cần tìm: {listed}"
        );
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Hồ sơ của một host có máy ảo dùng chung riêng, xóa cùng máy khi xong.
struct SharedVm {
    // Máy phải tắt trước khi thư mục hồ sơ chứa đĩa của nó bị xóa.
    _machine: Machine,
    profile: ProfileFixture,
    env: Vec<(&'static str, String)>,
    /// Model chấm an toàn luôn cho phép, thay cho Ollama trên máy chạy test.
    judge: MockProvider,
}

/// Test hỏng thì in phần cuối nhật ký các phiên trước khi hồ sơ bị xóa.
impl Drop for SharedVm {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let host_logs = std::fs::read_dir(self.profile.root().join("logs"));
        for log in host_logs.into_iter().flatten().flatten() {
            let text = std::fs::read_to_string(log.path()).unwrap_or_default();
            for line in text.lines().filter(|line| line.contains("vm")) {
                eprintln!("[E2E] {}", line.chars().take(900).collect::<String>());
            }
        }
        let years = std::fs::read_dir(self.profile.root().join("data-v4").join("sessions"));
        let logs = years
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|year| std::fs::read_dir(year.path()).ok())
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|end| end == "jsonl"));
        for log in logs {
            eprintln!("[E2E] {}", log.display());
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let lines: Vec<&str> = text
                .lines()
                .filter(|line| {
                    ["\"sync\"", "context_breakdown", "_delta\"", "checkpoint_"]
                        .iter()
                        .all(|noise| !line.contains(noise))
                })
                .collect();
            for line in lines.iter().rev().take(16).rev() {
                eprintln!("  {}", line.chars().take(900).collect::<String>());
            }
        }
    }
}

impl SharedVm {
    fn write_catalog(&self, providers: &[(&str, u16)]) {
        let judge = ("judge", self.judge.port);
        write_open_catalog(&self.profile, &[providers, &[judge]].concat());
    }

    fn prepare(settings_on_top: Value) -> Self {
        let shipped = ShippedPackage::open(host_program().with_file_name("vm"));
        let env = if shipped.is_some() {
            assert!(
                std::env::var_os("WINDAGENT_NVX_RUNTIME_ROOT").is_none(),
                "bỏ WINDAGENT_NVX_RUNTIME_ROOT: host sẽ dùng nó thay cho gói đi kèm"
            );
            Vec::new()
        } else {
            ["WINDAGENT_GUESTD_BIN", "WINDAGENT_GUEST_RUNTIME_BIN"]
                .map(|name| (name, binary(name)))
                .into()
        };
        let profile = ProfileFixture::new();
        let data_root = profile.root().join("vm-data");
        std::fs::create_dir_all(&data_root).expect("vm data");
        let pkg = match &shipped {
            Some(package) => package.home(&data_root),
            None => std::env::var_os("WINDAGENT_VM_G6_PKG").map_or_else(
                || r"D:\data\agent-research\runtime-test\pkg-g8".into(),
                PathBuf::from,
            ),
        };
        let machine = Machine(VmRoot::with_runtime_root(data_root.clone(), pkg.clone()));
        let mut settings =
            serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
                .expect("settings");
        settings["vm"] = json!({
            "processors": 2, "ram_mib": 4096, "scratch_gib": 8, "root_workload": true,
            "network": "default", "gui": true,
            "data_root": data_root,
        });
        if shipped.is_none() {
            settings["vm"]["runtime_root"] = json!(pkg);
        }
        settings["safety_judge"]["backend"] = json!("api");
        settings["safety_judge"]["api_model"] =
            json!({ "provider_id": "judge", "model_id": "judge" });
        settings["agent_vm"] = json!({
            "processors": 2, "memory_mib": 4096, "disk_gib": 8, "vm_name": VM,
            "shared_sessions": true, "autoscale_cpu": false, "autoscale_memory": false,
        });
        for (name, value) in settings_on_top.as_object().expect("settings") {
            settings[name] = value.clone();
        }
        let config = profile.root().join("config");
        std::fs::create_dir_all(&config).expect("config");
        std::fs::write(config.join("settings.json"), settings.to_string()).expect("settings.json");
        Self {
            judge: MockProvider::start(vec![MockStep::Text(ALLOW.to_owned()); 200]),
            _machine: machine,
            profile,
            env,
        }
    }

    fn open(&self, log: &str) -> Client {
        Client::open_logged(&self.profile, &self.env, &std::env::temp_dir().join(log)).0
    }
}

#[test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
fn may_dung_chung_co_nhat_ky_so_lieu_man_hinh_va_tu_sua_goi_hong() {
    let shared = SharedVm::prepare(json!({}));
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
        MockStep::ToolCalls(vec![tool("run_command", json!({ "command": CUT_OFF }))]),
        MockStep::Text("Đã làm hỏng.".to_owned()),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "test -s /etc/xdg/openbox/rc.xml && cua-driver --version | grep ." }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "gui_act",
            json!({ "action": "launch_app", "app": "zenity", "args": ["--info", "--text=Sau khi sửa"] }),
        )]),
        MockStep::Text("Đã xong.".to_owned()),
    ]);
    shared.write_catalog(&[("mock", mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut client = shared.open("windagent-vm-shared-v4-e2e.log");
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

    ask(&mut client, &session_id, "Chạy lệnh rồi mở ứng dụng.");
    let items = activities(&mut client, &session_id, |item| {
        item["kind"] == "launch_app"
    });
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
    // Tệp cài dở được cài lại thay vì coi là đã có.
    ask(&mut client, &session_id, "Làm hỏng gói màn hình.");
    activities(&mut client, &session_id, |item| {
        item["text"]
            .as_str()
            .is_some_and(|text| text.contains("wa-cut-off"))
    });
    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    until_ok(&mut client, "vm.start", &json!({ "vm_id": VM }), INSTALL);
    until_ok(&mut client, "vm.display.open", &screen, INSTALL);
    ask(&mut client, &session_id, "Mở lại ứng dụng.");
    let items = activities(&mut client, &session_id, |item| {
        item["kind"] == "launch_app" && item["at_ms"].as_u64() > framed["at_ms"].as_u64()
    });
    eprintln!("[E2E] sau khi sửa: {} {}", items[0], items[1]);
    for item in &items[..2] {
        assert_eq!(item["ok"], true, "{item}");
    }

    client.call("vm.display.close", screen);
    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    client.close();
}

fn say(client: &mut Client, session_id: &str, text: &str) {
    ask(client, session_id, text);
    turn_done(client, session_id);
}

fn turn_done(client: &mut Client, session_id: &str) {
    wait_until_or_panic(Duration::from_secs(60), Duration::from_millis(100), || {
        let whole = client.call("session.get", json!({ "session_id": session_id }));
        whole["turns"]
            .as_array()
            .and_then(|turns| turns.last())
            .is_some_and(|turn| turn["state"] == "completed")
    });
}

/// Hỏi máy ảo mã của lần khởi động này.
fn boot_id(client: &mut Client, model: &MockProvider, session_id: &str) -> String {
    let command = "echo boot:$(cat /proc/sys/kernel/random/boot_id)";
    // Bước thứ n trả lời lần gọi thứ n.
    let mut steps: Vec<_> = (0..model.requests().len())
        .map(|_| MockStep::Text("đã qua".to_owned()))
        .collect();
    steps.push(MockStep::ToolCalls(vec![tool(
        "run_command",
        json!({ "command": command }),
    )]));
    steps.push(MockStep::Text("Đã đọc.".to_owned()));
    model.set_steps(steps);
    say(client, session_id, "Đọc mã khởi động.");
    let requests = model.requests();
    let text = common::request_text(requests.last().expect("request"));
    let id: String = text
        .rsplit("boot:")
        .find(|rest| !rest.starts_with('$') && rest.as_bytes().get(8) == Some(&b'-'))
        .unwrap_or_else(|| panic!("không có mã khởi động: {text}"))
        .chars()
        .take(36)
        .collect();
    eprintln!("[E2E] mã khởi động {id}");
    id
}

/// Cài đè lên bản đã cài, rồi đổi nội dung gói đi kèm như một phiên bản mới có
/// chương trình trong máy ảo khác. Máy ảo đang chạy từ bản chép cũ.
fn update_app(installer: &std::ffi::OsStr) {
    let folder = host_program().parent().expect("thư mục cài").to_owned();
    // Tùy chọn cuối của NSIS: không có dấu nháy, kể cả khi có khoảng trắng.
    let mut command = std::process::Command::new(installer);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(
        &mut command,
        format!("/S /D={}", folder.display()),
    );
    let status = command.status().expect("chạy bộ cài");
    assert!(status.success(), "bộ cài: {status}");

    let package = folder.join("vm");
    let program = package.join("guest/windagent-guestd");
    let mut content = std::fs::read(&program).expect("guestd");
    let old = sha256_hex(&content);
    content.push(0);
    std::fs::write(&program, &content).expect("guestd mới");
    let list = std::fs::read_to_string(package.join("SHA256SUMS")).expect("danh sách");
    assert!(list.contains(&old), "{list}");
    std::fs::write(
        package.join("SHA256SUMS"),
        list.replace(&old, &sha256_hex(&content)),
    )
    .expect("danh sách mới");
}

/// Host bị giết giữa chừng: máy ảo vẫn chạy, host sau tìm lại đúng nó.
#[test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
fn may_ao_song_qua_mot_lan_host_bi_giet() {
    let shared = SharedVm::prepare(json!({}));
    let mock = MockProvider::start(vec![MockStep::Text("chưa dùng".to_owned())]);
    shared.write_catalog(&[("mock", mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut client = shared.open("windagent-vm-survives-1.log");
    let workspace_id = client.open_workspace(workspace.path());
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
    assert!(
        created["result"].get("fallback_reason").is_none(),
        "{created}"
    );
    let session = &created["result"]["session"];
    let session_id = session["session_id"].as_str().expect("session").to_owned();
    let before = boot_id(&mut client, &mock, &session_id);
    client.host.kill();
    drop(client);
    // Đủ lâu để mọi thứ gắn với host cũ kịp tắt theo.
    std::thread::sleep(Duration::from_secs(5));
    if let Some(installer) = std::env::var_os("WINDAGENT_TEST_INSTALLER") {
        update_app(&installer);
        eprintln!("[E2E] đã cập nhật ứng dụng khi máy ảo đang chạy");
    }

    let mut client = shared.open("windagent-vm-survives-2.log");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let status = client.call("vm.list", json!({}))["items"][0]["vm"].clone();
        if status["state"] == "running" {
            break;
        }
        assert!(Instant::now() < deadline, "máy ảo không còn chạy: {status}");
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(boot_id(&mut client, &mock, &session_id), before);

    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    client.close();
}

/// Worker mới nhất của nhiệm vụ duy nhất trong lần điều phối.
fn worker_when(
    client: &mut Client,
    run_id: &str,
    limit: Duration,
    wanted: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + limit;
    let mut last = Value::Null;
    loop {
        let run = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let worker = run["tasks"][0]["workers"]
            .as_array()
            .and_then(|workers| workers.last())
            .cloned()
            .unwrap_or_default();
        if (&worker["state"], &worker["activity"]) != (&last["state"], &last["activity"]) {
            eprintln!("[E2E] worker: {} · {}", worker["state"], worker["activity"]);
        }
        if wanted(&worker) {
            return worker;
        }
        assert!(Instant::now() < deadline, "worker không tới: {run}");
        last = worker;
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Giao lại một worker vào máy ảo dùng chung, tạm dừng rồi cho chạy tiếp; tệp
/// nó làm trong máy ảo phải được gộp vào workspace trên host.
#[test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
fn worker_giao_lai_vao_may_ao_lam_xong_viec() {
    let shared = SharedVm::prepare(json!({
        "default_execution": "host",
        "orchestration": {
            "enabled": true, "circuit_breaker_failures": 3, "max_depth": 2,
            "max_parallel_workers": 2, "min_free_disk_gb": 0, "coordinator_can_approve": true,
            "triggers": {}, "external_workers_enabled": false, "worker_desktop": false,
        },
    }));
    let coordinator = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_plan",
            json!({
                "objective": "Thử máy ảo",
                "tasks": [{ "key": "a", "title": "Ghi tên hệ điều hành", "spec": "Ghi uname vào may.txt" }],
            }),
        )]),
        MockStep::Text("Đã lập kế hoạch.".to_owned()),
    ]);
    let old_reply = Arc::new(AtomicBool::new(false));
    let screen_ready = Arc::new(Mutex::new(None));
    let go_on = Arc::new(Mutex::new(None));
    let worker_model = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&old_reply),
        "worker cũ".to_owned(),
    )]);
    shared.write_catalog(&[("coord", coordinator.port), ("worker", worker_model.port)]);
    let workspace = windagent_testkit::git_repo(&[("README.md", "demo\n")]);
    let mut client = shared.open("windagent-vm-worker-v4-e2e.log");
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": opened["workspace_id"],
            "model_ref": { "provider_id": "coord", "model_id": "coord" },
            "permission": "auto",
            "mode": "orchestrate",
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session")
        .to_owned();
    say(&mut client, &session_id, "Lập kế hoạch");
    let runs = client.call(
        "orchestration.run.list",
        json!({ "workspace_id": opened["workspace_id"] }),
    );
    let run_id = runs["items"][0]["run_id"].as_str().expect("run").to_owned();
    let run = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    coordinator.set_steps(vec![
        MockStep::Text("không dùng".to_owned()),
        MockStep::Text("không dùng".to_owned()),
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": run["tasks"][0]["task_id"], "agent": "internal",
                "model_ref": "worker/worker", "isolation": "worktree",
            }),
        )]),
        MockStep::Text("Đã giao.".to_owned()),
    ]);
    say(&mut client, &session_id, "Bắt đầu");
    let old = worker_when(&mut client, &run_id, Duration::from_secs(60), |worker| {
        worker["state"] == "running" && !worker_model.requests().is_empty()
    });
    assert_eq!(old["place"], json!({ "type": "host" }), "{old}");

    worker_model.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "uname -s > may.txt" }),
        )]),
        MockStep::ToolCallsWhen(Arc::clone(&screen_ready)),
        MockStep::ToolCallsWhen(Arc::clone(&go_on)),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "pgrep Xvfb > sau.txt" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Đã ghi may.txt.",
                "files_modified": ["may.txt", "ban-sao.txt", "truoc.txt", "sau.txt"],
            }),
        )]),
    ]);
    let next = client.reply_within(
        "orchestration.worker.reassign",
        json!({ "worker_id": old["worker_id"], "place": { "type": "vm", "vm_id": VM } }),
        Duration::from_secs(120),
    );
    assert!(next.get("error").is_none(), "{next}");
    old_reply.store(true, Ordering::SeqCst);
    let next = &next["result"];
    assert_eq!(
        next["place"],
        json!({ "type": "vm", "vm_id": VM }),
        "{next}"
    );
    let running = worker_when(&mut client, &run_id, Duration::from_secs(600), |worker| {
        worker["state"] == "running" && worker_model.requests().len() >= 3
    });
    assert_eq!(running["worker_id"], next["worker_id"], "{running}");
    let worker_session = running["session_id"]
        .as_str()
        .expect("phiên worker")
        .to_owned();
    let items = activities(&mut client, &worker_session, |item| {
        item["text"]
            .as_str()
            .is_some_and(|text| text.contains("uname"))
    });
    assert_eq!(items[0]["ok"], true, "{items:?}");

    let worker = json!({ "worker_id": next["worker_id"] });
    // Worker có màn hình riêng; bước sau lúc màn hình sẵn sàng có công cụ GUI.
    until_ok(
        &mut client,
        "vm.display.open",
        &json!({ "vm_id": VM, "session_id": worker_session }),
        INSTALL,
    );
    let before = worker_model.requests().len();
    *screen_ready.lock().expect("bước đầu") =
        Some(vec![tool("orch_note", json!({ "note": "Đã có màn hình" }))]);
    worker_when(&mut client, &run_id, Duration::from_secs(60), |_| {
        worker_model.requests().len() > before
    });
    let asked = worker_model.requests();
    let offered = asked.last().expect("lời gọi model").to_string();
    assert!(
        offered.contains("gui_observe"),
        "worker có màn hình: {offered}"
    );
    let paused = client.call("orchestration.worker.pause", worker.clone());
    assert_eq!(paused["state"], "pausing", "{paused}");
    *go_on.lock().expect("bước kế tiếp") = Some(vec![tool(
        "run_command",
        json!({ "command": "cat may.txt > ban-sao.txt; pgrep Xvfb > truoc.txt" }),
    )]);
    worker_when(&mut client, &run_id, Duration::from_secs(60), |worker| {
        worker["state"] == "paused"
    });
    // Worker làm xong bước dở rồi dừng, không gọi model thêm lần nào; màn hình
    // vẫn mở để người dùng xem.
    assert_eq!(worker_model.requests().len(), asked.len());
    client.call(
        "vm.display.open",
        json!({ "vm_id": VM, "session_id": worker_session }),
    );
    client.call("orchestration.worker.resume", worker);
    let done = worker_when(&mut client, &run_id, Duration::from_secs(300), |worker| {
        !matches!(
            worker["state"].as_str(),
            Some("running" | "pausing" | "paused" | "queued" | "starting")
        )
    });
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        done["place"],
        json!({ "type": "vm", "vm_id": VM }),
        "{done}"
    );
    let merged = |name: &str| {
        std::fs::read_to_string(workspace.path().join(name))
            .expect(name)
            .trim()
            .to_owned()
    };
    for name in ["may.txt", "ban-sao.txt"] {
        assert_eq!(merged(name), "Linux", "{name}");
    }
    assert!(!merged("truoc.txt").is_empty(), "màn hình đang chạy");
    assert_eq!(merged("truoc.txt"), merged("sau.txt"), "vẫn màn hình đó");
    let offered = worker_model.requests().last().expect("lời gọi").to_string();
    assert!(offered.contains("gui_observe"), "chạy tiếp vẫn có GUI");

    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    client.close();
}

fn read_blob_text(client: &mut Client, blob_id: &Value) -> String {
    let blob = client.call("blob.read", json!({ "blob_id": blob_id }));
    let data = blob["data"].as_str().expect("blob data");
    match blob["encoding"].as_str() {
        Some("utf8") => data.to_owned(),
        Some("base64") => String::from_utf8(decode_base64(data).expect("base64")).expect("utf8"),
        other => panic!("unexpected blob encoding {other:?}: {blob}"),
    }
}

fn read_terminal_until(
    client: &mut Client,
    session_id: &str,
    terminal_id: &str,
    limit: Duration,
    wanted: impl Fn(&str) -> bool,
) -> String {
    let deadline = Instant::now() + limit;
    let mut offset = 0u64;
    let mut collected = String::new();
    loop {
        let chunk = client.call(
            "vm.terminal.read",
            json!({
                "vm_id": session_id,
                "terminal_id": terminal_id,
                "offset": offset,
            }),
        );
        let bytes = decode_base64(chunk["data_base64"].as_str().expect("data_base64"))
            .expect("valid base64");
        if !bytes.is_empty() {
            collected.push_str(&String::from_utf8_lossy(&bytes));
        }
        offset = chunk["next_offset"].as_u64().expect("next_offset");
        if wanted(&collected) {
            return collected;
        }
        assert!(
            Instant::now() < deadline,
            "terminal output did not match in time: {collected:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
fn shared_machine_session_supports_terminal_processes_exec_sync_logs_and_display_controls() {
    let shared = SharedVm::prepare(json!({}));
    let release_turn = Arc::new(AtomicBool::new(false));
    let long_command = "rm -f /tmp/wa-exec-release; \
        printf 'buoc-mot-dang-chay\\n'; \
        i=0; while [ ! -f /tmp/wa-exec-release ] && [ \"$i\" -lt 150 ]; do sleep 0.2; i=$((i+1)); done; \
        printf 'sua-tu-may-ao\\n' > README.md; \
        printf 'buoc-hai-xong\\n'";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("run_command", json!({ "command": long_command })),
            tool(
                "run_command",
                json!({ "command": "seq 1 400; echo '--- output ---'; sleep 1; echo loi-cuoi >&2; exit 3" }),
            ),
        ]),
        MockStep::WaitFor(Arc::clone(&release_turn), "Đã xong.".to_owned()),
    ]);
    shared.write_catalog(&[("mock", mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "ban-dau\n")]);

    let mut client = shared.open("windagent-vm-shared-ops-v4-e2e.log");
    let workspace_id = client.open_workspace(workspace.path());
    let asked = Instant::now();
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
    eprintln!("[E2E] hội thoại đầu tiên mở sau {:?}", asked.elapsed());
    assert!(created.get("error").is_none(), "{created}");
    assert!(
        created["result"].get("fallback_reason").is_none(),
        "{created}"
    );
    let session_id = created["result"]["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();

    // 1. Terminal: open -> write `echo xin-chao\n` -> read sees it -> resize.
    let opened = client.call(
        "vm.terminal.open",
        json!({ "vm_id": session_id, "cols": 80, "rows": 24 }),
    );
    let terminal_id = opened["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_owned();
    let written = client.call(
        "vm.terminal.write",
        json!({
            "vm_id": session_id,
            "terminal_id": terminal_id,
            "data_base64": encode_base64(b"echo xin-chao\n"),
        }),
    );
    assert_eq!(written["accepted_bytes"], 14, "{written}");
    let terminal_out = read_terminal_until(
        &mut client,
        &session_id,
        &terminal_id,
        Duration::from_secs(30),
        // The shell ends its own mode switch with a bare carriage return.
        |text| text.split(['\r', '\n']).any(|line| line == "xin-chao"),
    );
    assert!(terminal_out.contains("xin-chao"), "{terminal_out:?}");
    let resized = client.call(
        "vm.terminal.resize",
        json!({
            "vm_id": session_id,
            "terminal_id": terminal_id,
            "cols": 120,
            "rows": 40,
        }),
    );
    assert_eq!(resized, json!({}), "{resized}");

    // 2. Process list sees live processes of the session in the shared VM.
    let processes = client.call("vm.process.list", json!({ "vm_id": session_id }));
    assert_eq!(processes["busy"], false, "{processes}");
    assert!(
        processes["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{processes}"
    );

    // 3. Long exec: read partial output while running, then finish and forget.
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let started = until_ok(
        &mut client,
        "turn.start",
        &json!({
            "session_id": session_id,
            "content": [{ "type": "text", "text": "Chạy lệnh dài và sửa README.md." }],
        }),
        Duration::from_secs(120),
    );
    let turn_id = started["turn"]["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();

    let running_item = client.event_where_within(
        &session_topic,
        "item.updated",
        Duration::from_secs(60),
        |data| {
            data["body"]["type"] == "tool_call"
                && data["body"]["status"] == "running"
                && data["body"]["output_preview"]
                    .as_str()
                    .is_some_and(|text| text.contains("buoc-mot-dang-chay"))
        },
    );
    let exec_id = running_item["body"]["tool_call_id"]
        .as_str()
        .expect("tool_call_id")
        .to_owned();

    let partial = client.call(
        "vm.exec.output",
        json!({ "vm_id": session_id, "exec_id": exec_id }),
    );
    assert_eq!(partial["state"], "running", "{partial}");
    assert!(
        partial["output"]["text"].as_str().is_some_and(
            |text| text.contains("buoc-mot-dang-chay") && !text.contains("buoc-hai-xong")
        ),
        "{partial}"
    );

    // Release the long command through the open terminal, wait for it to finish,
    // then close the terminal so SIGTERM cannot race with `touch`.
    client.call(
        "vm.terminal.write",
        json!({
            "vm_id": session_id,
            "terminal_id": terminal_id,
            "data_base64": encode_base64(b"touch /tmp/wa-exec-release\n"),
        }),
    );
    client.event_where_within(
        &session_topic,
        "item.updated",
        Duration::from_secs(60),
        |data| {
            data["body"]["type"] == "tool_call"
                && data["body"]["tool_call_id"] == exec_id
                && data["body"]["status"] == "completed"
        },
    );
    // The next command prints more than an event carries, then fails.
    let failed_item = client.event_where_within(
        &session_topic,
        "item.updated",
        Duration::from_secs(60),
        |data| {
            data["body"]["type"] == "tool_call"
                && data["body"]["tool_call_id"] != exec_id
                && data["body"]["status"] == "completed"
        },
    );
    let failed = client.call(
        "vm.exec.output",
        json!({ "vm_id": session_id, "exec_id": failed_item["body"]["tool_call_id"] }),
    );
    let numbers: String = (1..=400).map(|number| format!("{number}\n")).collect();
    let printed = format!("{numbers}--- output ---\nloi-cuoi\n");
    assert_eq!(failed["output"]["text"], printed, "{failed}");
    assert_eq!(failed["output"]["truncated"], false, "{failed}");
    assert_eq!(failed["state"], "exited", "{failed}");
    assert_eq!(failed["exit_code"], 3, "{failed}");
    // The conversation points at the same text.
    let shown = read_blob_text(&mut client, &failed_item["body"]["output"]);
    assert_eq!(shown, printed, "{failed_item}");
    let closed = client.call(
        "vm.terminal.close",
        json!({ "vm_id": session_id, "terminal_id": terminal_id }),
    );
    assert_eq!(closed, json!({}), "{closed}");
    let after_close = client.error(
        "vm.terminal.read",
        json!({ "vm_id": session_id, "terminal_id": terminal_id, "offset": 0 }),
    );
    assert_eq!(after_close["code"], "not_found", "{after_close}");
    let finished = client.call(
        "vm.exec.output",
        json!({ "vm_id": session_id, "exec_id": exec_id }),
    );
    assert_eq!(finished["state"], "exited", "{finished}");
    assert_eq!(finished["exit_code"], 0, "{finished}");
    assert_eq!(
        finished["output"]["text"], "buoc-mot-dang-chay\nbuoc-hai-xong\n",
        "{finished}"
    );
    let forgotten = client.call(
        "vm.exec.forget",
        json!({ "vm_id": session_id, "exec_id": exec_id }),
    );
    assert_eq!(forgotten, json!({}), "{forgotten}");
    let listed_after_forget = client.call("vm.exec.list", json!({ "vm_id": session_id }));
    let still_listed_after_forget = listed_after_forget["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["exec_id"] == exec_id));

    // 4. Sync changes and diff see the file modified by the session (before turn-end auto-import).
    let changes = client.call("vm.sync.changes", json!({ "vm_id": session_id }));
    let readme_change = changes["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["path"] == "README.md"))
        .unwrap_or_else(|| panic!("README.md missing from vm.sync.changes: {changes}"));
    assert_eq!(readme_change["change"], "modified", "{readme_change}");

    let diff = client.call(
        "vm.sync.diff",
        json!({ "vm_id": session_id, "path": "README.md" }),
    );
    assert_eq!(diff["path"], "README.md", "{diff}");
    assert_eq!(diff["binary"], false, "{diff}");
    assert_eq!(diff["too_large"], false, "{diff}");
    assert_eq!(read_blob_text(&mut client, &diff["host"]), "ban-dau\n");
    assert_eq!(
        read_blob_text(&mut client, &diff["guest"]),
        "sua-tu-may-ao\n"
    );

    release_turn.store(true, Ordering::SeqCst);
    let ended = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    assert_eq!(ended["state"], "completed", "{ended}");

    // 5. Log and console return non-empty content.
    let log = client.call("vm.log", json!({ "vm_id": session_id, "tail_lines": 50 }));
    assert!(
        log["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "{log}"
    );
    let session_console = client.call(
        "vm.console",
        json!({ "vm_id": session_id, "max_bytes": 16_384 }),
    );
    assert!(
        session_console["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "{session_console}"
    );
    let vm_console = client.call("vm.console", json!({ "vm_id": VM, "max_bytes": 16_384 }));
    assert!(
        vm_console["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "{vm_console}"
    );

    // 6. Display ticket renews the stream URL, and display lease switches holder and returns it.
    let screen = json!({ "vm_id": VM, "session_id": session_id });
    let shown = until_ok(&mut client, "vm.display.open", &screen, INSTALL);
    let ticket = client.call("vm.display.ticket", screen.clone());
    assert_ne!(ticket["url"], shown["stream"]["url"], "{ticket}");
    assert!(
        ticket["expires_ms"].as_u64().is_some_and(|ms| ms > 0),
        "{ticket}"
    );
    let banner = first_bytes(ticket["url"].as_str().expect("ticket url"));
    assert!(banner.starts_with("RFB 003.00"), "{banner:?}");

    let human = client.call(
        "vm.display.lease",
        json!({ "vm_id": VM, "session_id": session_id, "holder": "human" }),
    );
    assert_eq!(human["vm_id"], VM, "{human}");
    assert_eq!(human["session_id"], session_id, "{human}");
    assert_eq!(human["holder"], "human", "{human}");
    assert_eq!(
        client.call("vm.display.status", screen.clone())["holder"],
        "human"
    );

    let returned = client.call(
        "vm.display.lease",
        json!({ "vm_id": VM, "session_id": session_id, "holder": "agent" }),
    );
    assert_eq!(returned["holder"], "agent", "{returned}");
    assert_eq!(
        client.call("vm.display.status", screen.clone())["holder"],
        "agent"
    );

    // Clean up screen, shared VM, and host before enforcing any contract leak check.
    client.call("vm.display.close", screen);
    client.reply_within("vm.stop", json!({ "vm_id": VM }), Duration::from_secs(120));
    client.close();

    assert!(
        !still_listed_after_forget,
        "vm.exec.forget must remove the ended command {exec_id} from vm.exec.list: {listed_after_forget}"
    );
}
