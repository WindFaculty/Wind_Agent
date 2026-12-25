//! E2E WHP thật cho kênh guestd của VmService (P5): boot phiên có daemon
//! guestd nối ngược, chạy hai lệnh đồng thời (lệnh ngắn xong trước lệnh
//! `sleep 3`), kiểm tệp về `work\` sau `sync_after`, hủy một lệnh dài giữa
//! chừng, và kiểm `/tmp/work` nhìn thấy chung giữa exec nvx và guestd.
//!
//! Chạy bằng (gói `pkg-g8` có nvx-init hỗ trợ dịch vụ nền shared):
//! ```text
//! set TMP=D:\wt & set TEMP=D:\wt
//! set WINDAGENT_GUESTD_BIN=<đường dẫn windagent-guestd-linux-x86_64 bản musl release>
//! cargo test -p windagent-runtime-host --test it vm_guestd_e2e:: -- --ignored --nocapture
//! ```
//! Gói runtime lấy từ `WINDAGENT_VM_G6_PKG` (mặc định
//! `D:\data\agent-research\runtime-test\pkg-g8`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windagent_agent_api::vm_exec::VmExecRequest;
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::sessions::SessionActor;
use windagent_runtime_host::{
    base::settings::{WorkspaceRecord, default_settings},
    state::HostState,
};
use windagent_types::Profile;
use windagent_types::{ModelRef, SafeU64, ToolCallId, WorkspaceId};
use windagent_vm::{VmManager, VmRoot};
use windagent_vm_api::{VmFeatureName, VmNetworkPreset, VmSettings};
use windagent_workspace_api::StorageMode;

struct Guard {
    base: PathBuf,
    root: VmRoot,
    sid: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật: cần Hypervisor Platform + gói runtime pkg-g8 + binary guestd musl"]
async fn vm_guestd_dong_thoi_sync_va_huy_lenh() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    );
    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            panic!("cần đặt WINDAGENT_GUESTD_BIN trỏ binary windagent-guestd musl release")
        });
    assert!(
        guestd_bin.is_file(),
        "WINDAGENT_GUESTD_BIN không trỏ tới tệp: {}",
        guestd_bin.display()
    );
    let base = std::env::temp_dir().join(format!(
        "windagent-vm-guestd-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let data_root = base.join("data");
    let profile_dir = base.join("profile");
    let workspace_dir = base.join("ws");
    let config_dir = profile_dir.join("config");
    let profile_data = profile_dir.join("data");
    let profile_logs = profile_dir.join("logs");
    for dir in [
        &config_dir,
        &profile_data,
        &profile_logs,
        &workspace_dir,
        data_root.as_path(),
    ] {
        std::fs::create_dir_all(dir).expect("tạo thư mục test");
    }
    let root = VmRoot::with_runtime_root(data_root.clone(), pkg.clone());
    let probe_manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = probe_manager.probe() {
        eprintln!("bỏ qua: {reason}");
        let _ = std::fs::remove_dir_all(&base);
        return;
    }

    let mut settings = default_settings();
    settings.vm = Some(VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..VmSettings::default()
    });
    std::fs::write(
        config_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings"),
    )
    .expect("ghi settings.json");
    let host_paths = HostPaths::new(
        Profile::Dev,
        config_dir.clone(),
        profile_data.clone(),
        profile_logs.clone(),
    )
    .expect("HostPaths");
    let state = HostState::new(host_paths).expect("HostState");
    let workspace_id = WorkspaceId::from("ws-guestd-e2e");
    state
        .upsert_workspace_record(WorkspaceRecord {
            workspace_id: workspace_id.clone(),
            root: workspace_dir.to_string_lossy().into_owned(),
            name: "vm-guestd-e2e".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: 0,
        })
        .await
        .expect("ghi workspace record");
    let workspace = state
        .ensure_workspace(&workspace_id)
        .await
        .expect("mở workspace");
    // Registry sinh id workspace riêng; phiên tra workspace theo id đó, nên
    // đăng ký lại bản ghi dưới id thật rồi mở lại.
    let real_id = workspace.workspace.id().clone();
    let workspace = if real_id == workspace_id {
        workspace
    } else {
        state
            .upsert_workspace_record(WorkspaceRecord {
                workspace_id: real_id.clone(),
                root: workspace_dir.to_string_lossy().into_owned(),
                name: "vm-guestd-e2e".to_string(),
                storage_mode: StorageMode::AppData,
                last_opened: 0,
            })
            .await
            .expect("ghi workspace record (id thật)");
        state
            .ensure_workspace(&real_id)
            .await
            .expect("mở workspace (id thật)")
    };
    let actor = SessionActor::create(
        Arc::clone(&state),
        workspace,
        ModelRef::auto(),
        Some("vm-guestd-e2e".to_string()),
        None,
    )
    .await
    .expect("tạo session");
    let sid = actor.session.id().as_str().to_string();
    let _guard = Guard {
        base: base.clone(),
        root: root.clone(),
        sid: sid.clone(),
    };
    state.register_session(Arc::clone(&actor));
    let session_vm = VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        ..VmSettings::default()
    };
    state
        .attach_own_machine(&actor, Some(&session_vm), &ModelRef::auto())
        .await
        .expect("attach_session VM");
    let vm = actor.session.vm_exec().expect("vm_exec");
    let make_request = |command: &str, call: &str| VmExecRequest {
        turn_id: windagent_types::TurnId::from("turn-e2e"),
        command: command.to_string(),
        cwd_host: workspace_dir.clone(),
        timeout: Duration::from_secs(120),
        session_id: actor.session.id().clone(),
        tool_call_id: ToolCallId::from(call),
        progress: None,
    };

    // Lệnh đầu: boot VM, bật dịch vụ guestd, chờ daemon nối.
    let boot = vm
        .exec(
            make_request("echo boot-ok", "call-boot"),
            CancellationToken::new(),
        )
        .await
        .expect("lệnh boot trong VM");
    assert_eq!(boot.exit_code, Some(0), "lệnh boot lỗi: {boot:?}");
    assert_eq!(
        String::from_utf8_lossy(&boot.stdout).trim(),
        "boot-ok",
        "stdout lệnh boot"
    );
    let status = state
        .vm_core()
        .manager()
        .status(&sid)
        .expect("trạng thái VM");
    let features = state.vm_core().session_features(&sid, &status);
    let guestd_feature = features
        .iter()
        .find(|feature| feature.name == VmFeatureName::Guestd)
        .expect("feature guestd");
    assert!(
        guestd_feature.active,
        "daemon guestd phải đang nối: {guestd_feature:?}"
    );
    let concurrent = features
        .iter()
        .find(|feature| feature.name == VmFeatureName::ConcurrentExec)
        .expect("feature concurrent_exec");
    assert!(
        concurrent.active,
        "concurrent_exec phải bật: {concurrent:?}"
    );

    // Lệnh qua guestd không được thấy thông tin kết nối/token của daemon.
    let env_probe = vm
        .exec(
            make_request("env | grep -c '^WINDAGENT_GUESTD_' || true", "call-env"),
            CancellationToken::new(),
        )
        .await
        .expect("lệnh kiểm env");
    assert_eq!(
        String::from_utf8_lossy(&env_probe.stdout).trim(),
        "0",
        "token guestd lọt vào env lệnh agent: {env_probe:?}"
    );

    // Hai lệnh đồng thời trên cùng phiên: B xong trước A.
    let token = CancellationToken::new();
    let (result_a, result_b) = tokio::join!(
        vm.exec(
            make_request("sleep 3; echo A > a.txt", "call-a"),
            token.clone()
        ),
        vm.exec(make_request("echo B > b.txt", "call-b"), token.clone())
    );
    let outcome_a = result_a.expect("lệnh A");
    let outcome_b = result_b.expect("lệnh B");
    assert_eq!(outcome_a.exit_code, Some(0), "lệnh A lỗi: {outcome_a:?}");
    assert_eq!(outcome_b.exit_code, Some(0), "lệnh B lỗi: {outcome_b:?}");
    assert!(
        outcome_b.duration < outcome_a.duration,
        "B phải xong trước A: B={:?} A={:?}",
        outcome_b.duration,
        outcome_a.duration
    );
    assert!(
        outcome_a.duration >= Duration::from_secs(3),
        "A phải chờ sleep 3: {:?}",
        outcome_a.duration
    );
    let paths = state.vm_core().manager().paths(&sid).expect("paths");
    let work = paths.work_dir();
    if !work.join("a.txt").exists() {
        let listing = vm
            .exec(
                make_request(
                    "echo pwd=$(pwd); ls -la /tmp/work /work; cat /proc/self/mountinfo | grep -E ' /tmp| /work' ",
                    "call-debug",
                ),
                CancellationToken::new(),
            )
            .await;
        eprintln!("CHẨN ĐOÁN guest: {listing:?}");
        eprintln!(
            "CHẨN ĐOÁN work\\: {:?}",
            std::fs::read_dir(&work).map(|entries| entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .collect::<Vec<_>>())
        );
    }
    assert_eq!(
        std::fs::read_to_string(work.join("a.txt"))
            .expect("a.txt trong work")
            .trim(),
        "A"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("b.txt"))
            .expect("b.txt trong work")
            .trim(),
        "B"
    );

    // /tmp/work nhìn thấy chung giữa exec nvx và lệnh qua guestd.
    let manager = Arc::clone(state.vm_core().manager());
    let sid_nvx = sid.clone();
    let nvx = tokio::task::spawn_blocking(move || {
        manager.exec(
            &sid_nvx,
            "cat /tmp/work/a.txt; cat /tmp/work/b.txt",
            "/",
            Duration::from_secs(30),
            &|| false,
        )
    })
    .await
    .expect("join exec nvx")
    .expect("exec nvx đọc /tmp/work");
    assert_eq!(nvx.exit_code, Some(0), "exec nvx lỗi: {nvx:?}");
    let nvx_text = String::from_utf8_lossy(&nvx.stdout);
    assert!(
        nvx_text.lines().any(|line| line.trim() == "A")
            && nvx_text.lines().any(|line| line.trim() == "B"),
        "exec nvx phải thấy /tmp/work chung: {nvx_text:?}"
    );

    // Một lệnh dài bị hủy giữa chừng qua vm/exec_cancel.
    let vm_long = Arc::clone(&vm);
    let long_request = make_request("echo start-long; sleep 30", "call-long");
    let long_task =
        tokio::spawn(async move { vm_long.exec(long_request, CancellationToken::new()).await });
    let deadline = Instant::now() + Duration::from_secs(15);
    let exec_id = loop {
        if let Some(entry) = state
            .vm_core()
            .list_execs(&sid)
            .into_iter()
            .find(|entry| entry.command.contains("sleep 30"))
        {
            break entry.exec_id;
        }
        assert!(
            Instant::now() < deadline,
            "không thấy exec dài trong vm/exec_list"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let cancelled = state
        .vm_core()
        .cancel_exec(&sid, &exec_id)
        .await
        .expect("cancel_exec");
    assert!(cancelled, "lệnh dài phải đang chạy để hủy");
    let long_outcome = long_task
        .await
        .expect("join lệnh dài")
        .expect("kết quả lệnh dài");
    assert!(
        long_outcome.user_cancelled,
        "kết quả phải đánh dấu người dùng hủy: {long_outcome:?}"
    );

    state.vm_core().cleanup_session(&sid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật: cần Hypervisor Platform + gói runtime pkg-g8 + binary guestd musl"]
async fn vm_guestd_terminal_pty_echo_tra_42() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    );
    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            panic!("cần đặt WINDAGENT_GUESTD_BIN trỏ binary windagent-guestd musl release")
        });
    assert!(
        guestd_bin.is_file(),
        "WINDAGENT_GUESTD_BIN không trỏ tới tệp: {}",
        guestd_bin.display()
    );
    let base = std::env::temp_dir().join(format!(
        "windagent-vm-terminal-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let data_root = base.join("data");
    let profile_dir = base.join("profile");
    let workspace_dir = base.join("ws");
    let config_dir = profile_dir.join("config");
    let profile_data = profile_dir.join("data");
    let profile_logs = profile_dir.join("logs");
    for dir in [
        &config_dir,
        &profile_data,
        &profile_logs,
        &workspace_dir,
        data_root.as_path(),
    ] {
        std::fs::create_dir_all(dir).expect("tạo thư mục test");
    }
    let root = VmRoot::with_runtime_root(data_root.clone(), pkg.clone());
    let probe_manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = probe_manager.probe() {
        eprintln!("bỏ qua: {reason}");
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    let mut settings = default_settings();
    settings.vm = Some(VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..VmSettings::default()
    });
    std::fs::write(
        config_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings"),
    )
    .expect("ghi settings.json");
    let host_paths = HostPaths::new(
        Profile::Dev,
        config_dir.clone(),
        profile_data.clone(),
        profile_logs.clone(),
    )
    .expect("HostPaths");
    let state = HostState::new(host_paths).expect("HostState");
    let workspace_id = WorkspaceId::from("ws-terminal-e2e");
    state
        .upsert_workspace_record(WorkspaceRecord {
            workspace_id: workspace_id.clone(),
            root: workspace_dir.to_string_lossy().into_owned(),
            name: "vm-terminal-e2e".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: 0,
        })
        .await
        .expect("ghi workspace record");
    let workspace = state
        .ensure_workspace(&workspace_id)
        .await
        .expect("mở workspace");
    let real_id = workspace.workspace.id().clone();
    let workspace = if real_id == workspace_id {
        workspace
    } else {
        state
            .upsert_workspace_record(WorkspaceRecord {
                workspace_id: real_id.clone(),
                root: workspace_dir.to_string_lossy().into_owned(),
                name: "vm-terminal-e2e".to_string(),
                storage_mode: StorageMode::AppData,
                last_opened: 0,
            })
            .await
            .expect("ghi workspace record (id thật)");
        state
            .ensure_workspace(&real_id)
            .await
            .expect("mở workspace (id thật)")
    };
    let actor = SessionActor::create(
        Arc::clone(&state),
        workspace,
        ModelRef::auto(),
        Some("vm-terminal-e2e".to_string()),
        None,
    )
    .await
    .expect("tạo session");
    let sid = actor.session.id().as_str().to_string();
    let _guard = Guard {
        base: base.clone(),
        root: root.clone(),
        sid: sid.clone(),
    };
    state.register_session(Arc::clone(&actor));
    let session_vm = VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        ..VmSettings::default()
    };
    state
        .attach_own_machine(&actor, Some(&session_vm), &ModelRef::auto())
        .await
        .expect("attach_session VM");
    let vm = actor.session.vm_exec().expect("vm_exec");
    let boot = vm
        .exec(
            VmExecRequest {
                turn_id: windagent_types::TurnId::from("turn-e2e"),
                command: "echo boot-ok".to_string(),
                cwd_host: workspace_dir.clone(),
                timeout: Duration::from_secs(120),
                session_id: actor.session.id().clone(),
                tool_call_id: ToolCallId::from("call-boot"),
                progress: None,
            },
            CancellationToken::new(),
        )
        .await
        .expect("lệnh boot trong VM");
    assert_eq!(boot.exit_code, Some(0), "lệnh boot lỗi: {boot:?}");

    let terminal_id = state
        .vm_core()
        .terminal_open(&sid, 80, 24)
        .await
        .expect("mở terminal PTY trong guest");
    state
        .vm_core()
        .terminal_write(&sid, &terminal_id, b"echo $((40+2))\n")
        .await
        .expect("ghi lệnh vào terminal");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut offset = 0u64;
    let mut text = String::new();
    loop {
        let chunk = state
            .vm_core()
            .terminal_read(&sid, &terminal_id, offset)
            .await
            .expect("đọc terminal");
        if !chunk.data.is_empty() {
            text.push_str(&String::from_utf8_lossy(&chunk.data));
            offset = chunk.next_offset;
        }
        // PTY trả `\r\n` và chuỗi điều khiển bracketed paste (`\x1b[?2004l\r`)
        // ngay trước output: tách theo cả `\r` lẫn `\n`.
        if text.split(['\r', '\n']).any(|line| line.trim() == "42") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "không thấy 42 trong output terminal: {text:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    state
        .vm_core()
        .terminal_close(&sid, &terminal_id)
        .await
        .expect("đóng terminal");
    state.vm_core().cleanup_session(&sid).await;
}
