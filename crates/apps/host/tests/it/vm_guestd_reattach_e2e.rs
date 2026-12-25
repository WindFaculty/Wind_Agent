//! E2E WHP thật cho P9: host "chết" giữa lúc lệnh guestd đang chạy, host mới
//! gắn lại VM còn sống bằng token đã lưu mà KHÔNG chạy lại dịch vụ guestd,
//! lệnh cũ vẫn sống, hiện trong `list_execs_all` với `detached`, đọc được
//! output, thoát 0 rồi `exec_forget` được.
//!
//! Test chạy hai tiến trình: tiến trình con (cùng binary test, biến môi
//! trường `WINDAGENT_E2E_REATTACH_CHILD`) boot VM, chạy lệnh dài qua guestd
//! rồi thoát (mặc định `HostState::shutdown` có trật tự; đặt
//! `WINDAGENT_E2E_REATTACH_CRASH=1` để thoát đột ngột như host crash, VM và
//! guestd không bị dọn); tiến trình cha mở lại cùng profile/data root như
//! host vừa khởi động lại.
//!
//! ```text
//! set TMP=D:\wt & set TEMP=D:\wt
//! set WINDAGENT_GUESTD_BIN=<windagent-guestd musl release>
//! cargo test -p windagent-runtime-host --test it vm_guestd_reattach_e2e:: -- --ignored --nocapture
//! ```
//! Gói runtime lấy từ `WINDAGENT_VM_G6_PKG` (mặc định
//! `D:\data\agent-research\runtime-test\pkg-g8`).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windagent_agent_api::vm_exec::VmExecRequest;
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::sessions::{SessionActor, WorkspaceActor};
use windagent_runtime_host::{
    base::settings::{WorkspaceRecord, default_settings},
    state::HostState,
};
use windagent_types::Profile;
use windagent_types::{ModelRef, SafeU64, SessionId, ToolCallId, WorkspaceId};
use windagent_vm::{VmManager, VmRoot};
use windagent_vm_api::{VmExecState, VmNetworkPreset, VmSettings};
use windagent_workspace_api::StorageMode;

const CHILD_ENV: &str = "WINDAGENT_E2E_REATTACH_CHILD";
const TEST_NAME: &str = "vm_guestd_reattach_e2e::vm_guestd_gan_lai_sau_khi_host_khoi_dong_lai";
const SID_PREFIX: &str = "REATTACH_SID=";
const LONG_COMMAND: &str = "sleep 20; echo reattach-late-ok";

struct Guard {
    base: PathBuf,
    root: VmRoot,
    sid: Option<String>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(sid) = &self.sid {
            let manager = VmManager::new(self.root.clone());
            let _ = manager.kill(sid);
            let _ = manager.delete(sid, true);
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn pkg_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    )
}

fn session_vm() -> VmSettings {
    VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        ..VmSettings::default()
    }
}

/// Mở (hoặc mở lại) host trên cùng profile/data root: trả state + workspace.
async fn open_host(base: &Path, pkg: &Path) -> (Arc<HostState>, Arc<WorkspaceActor>) {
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
        &data_root,
    ] {
        std::fs::create_dir_all(dir).expect("tạo thư mục test");
    }
    let mut settings = default_settings();
    settings.vm = Some(VmSettings {
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..session_vm()
    });
    std::fs::write(
        config_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings"),
    )
    .expect("ghi settings.json");
    let host_paths =
        HostPaths::new(Profile::Dev, config_dir, profile_data, profile_logs).expect("HostPaths");
    let state = HostState::new(host_paths).expect("HostState");
    let record = |id: WorkspaceId| WorkspaceRecord {
        workspace_id: id,
        root: workspace_dir.to_string_lossy().into_owned(),
        name: "vm-reattach-e2e".to_string(),
        storage_mode: StorageMode::AppData,
        last_opened: 0,
    };
    let workspace_id = WorkspaceId::from("ws-reattach-e2e");
    state
        .upsert_workspace_record(record(workspace_id.clone()))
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
            .upsert_workspace_record(record(real_id.clone()))
            .await
            .expect("ghi workspace record (id thật)");
        state
            .ensure_workspace(&real_id)
            .await
            .expect("mở workspace (id thật)")
    };
    (state, workspace)
}

/// Tiến trình con: boot VM, chạy lệnh dài qua guestd, in id phiên rồi chết.
async fn child(base: PathBuf) {
    let pkg = pkg_dir();
    let (state, workspace) = open_host(&base, &pkg).await;
    let actor = SessionActor::create(
        Arc::clone(&state),
        workspace,
        ModelRef::auto(),
        Some("vm-reattach-e2e".to_string()),
        None,
    )
    .await
    .expect("tạo session");
    state.register_session(Arc::clone(&actor));
    let sid = actor.session.id().as_str().to_string();
    // In id sớm để tiến trình cha dọn VM kể cả khi con lỗi giữa chừng.
    println!("{SID_PREFIX}{sid}");
    state
        .attach_own_machine(&actor, Some(&session_vm()), &ModelRef::auto())
        .await
        .expect("attach_session VM");
    let vm = actor.session.vm_exec().expect("vm_exec");
    let cwd_host = base.join("ws");
    let boot = vm
        .exec(
            VmExecRequest {
                turn_id: windagent_types::TurnId::from("turn-e2e"),
                command: "echo boot-ok".to_string(),
                cwd_host: cwd_host.clone(),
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
    assert!(
        state.vm_core().guestd_connected(&sid),
        "guestd phải nối trước khi chạy lệnh dài"
    );
    let long_vm = Arc::clone(&vm);
    let long_sid = actor.session.id().clone();
    tokio::spawn(async move {
        let _ = long_vm
            .exec(
                VmExecRequest {
                    turn_id: windagent_types::TurnId::from("turn-e2e"),
                    command: LONG_COMMAND.to_string(),
                    cwd_host,
                    timeout: Duration::from_secs(120),
                    session_id: long_sid,
                    tool_call_id: ToolCallId::from("call-long"),
                    progress: None,
                },
                CancellationToken::new(),
            )
            .await;
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let execs = state.vm_core().list_execs_all(&sid).await;
        if execs
            .iter()
            .any(|exec| exec.command.contains("reattach-late-ok"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "lệnh dài chưa xuất hiện: {execs:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Host tắt (app đóng/cập nhật): shutdown có trật tự nhưng KHÔNG dừng VM
    // và không dừng dịch vụ guestd; lệnh dài vẫn chạy trong guest.
    if std::env::var("WINDAGENT_E2E_REATTACH_CRASH").is_err() {
        state.shutdown().await;
    }
    println!("CHILD_READY");
    std::process::exit(0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật: cần Hypervisor Platform + gói runtime pkg-g8 + binary guestd musl"]
async fn vm_guestd_gan_lai_sau_khi_host_khoi_dong_lai() {
    if let Ok(base) = std::env::var(CHILD_ENV) {
        child(PathBuf::from(base)).await;
        return;
    }
    let pkg = pkg_dir();
    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .expect("cần đặt WINDAGENT_GUESTD_BIN trỏ binary windagent-guestd musl release");
    assert!(
        guestd_bin.is_file(),
        "WINDAGENT_GUESTD_BIN không trỏ tới tệp"
    );
    let base = std::env::temp_dir().join(format!(
        "windagent-vm-reattach-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) =
        VmManager::new(root.clone()).probe()
    {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let mut guard = Guard {
        base: base.clone(),
        root: root.clone(),
        sid: None,
    };

    // Giai đoạn 1: host thứ nhất (tiến trình con) chạy lệnh dài rồi chết.
    let mut child = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--ignored", "--exact", TEST_NAME, "--nocapture"])
        .env(CHILD_ENV, &base)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("chạy tiến trình host con");
    let stdout = child.stdout.take().expect("stdout con");
    let mut ready = false;
    for line in BufReader::new(stdout).lines() {
        let line = line.expect("đọc stdout con");
        eprintln!("[con] {line}");
        if let Some(sid) = line.strip_prefix(SID_PREFIX) {
            guard.sid = Some(sid.trim().to_string());
        }
        if line.contains("CHILD_READY") {
            // Tiến trình VM do con sinh ra kế thừa pipe stdout nên không bao
            // giờ có EOF: dừng đọc ngay khi con báo sẵn sàng.
            ready = true;
            break;
        }
    }
    eprintln!("[cha] chờ tiến trình con thoát");
    let status = child.wait().expect("chờ tiến trình con");
    eprintln!("[cha] con thoát: {status:?}");
    assert!(ready && status.success(), "tiến trình con lỗi: {status:?}");
    let sid = guard.sid.clone().expect("con phải in id phiên");

    // Giai đoạn 2: host khởi động lại trên cùng dữ liệu, gắn lại VM đang sống.
    let (state, _workspace) = open_host(&base, &pkg).await;
    eprintln!("[cha] đã mở lại host");
    // Như app khi khởi động: pass phục hồi mở lại index rồi mới nạp phiên.
    state.start_recovery();
    let actor = tokio::time::timeout(
        Duration::from_secs(60),
        state.ensure_session(&SessionId::from(sid.as_str())),
    )
    .await
    .expect("nạp lại phiên quá 60 s")
    .expect("nạp lại phiên");
    eprintln!("[cha] đã nạp lại phiên");
    let started = Instant::now();
    state
        .attach_own_machine(&actor, Some(&session_vm()), &ModelRef::auto())
        .await
        .expect("gắn lại VM");
    eprintln!("gắn lại VM sau {:?}", started.elapsed());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !state.vm_core().guestd_connected(&sid) {
        assert!(Instant::now() < deadline, "guestd không nối lại host mới");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Lệnh cũ vẫn sống (dịch vụ guestd không bị chạy lại) và hiện là detached.
    let execs = state.vm_core().list_execs_all(&sid).await;
    let orphan = execs
        .iter()
        .find(|exec| exec.command.contains("reattach-late-ok"))
        .unwrap_or_else(|| panic!("không thấy lệnh mồ côi: {execs:?}"))
        .clone();
    assert!(orphan.detached, "lệnh cũ phải là detached: {orphan:?}");
    assert_eq!(
        orphan.state,
        VmExecState::Running,
        "lệnh cũ phải còn chạy (guestd không bị khởi động lại): {orphan:?}"
    );

    // Chờ lệnh thoát, đọc output, rồi bỏ khỏi sổ guestd.
    let deadline = Instant::now() + Duration::from_secs(60);
    let output = loop {
        let output = state
            .vm_core()
            .exec_output(&sid, &orphan.exec_id, 4096)
            .await
            .expect("đọc output lệnh mồ côi");
        if output.state == VmExecState::Exited {
            break output;
        }
        assert!(
            Instant::now() < deadline,
            "lệnh mồ côi không thoát: {output:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(output.exit_code, Some(0), "{output:?}");
    assert!(output.text.contains("reattach-late-ok"), "{output:?}");
    assert!(
        state
            .vm_core()
            .exec_forget(&sid, &orphan.exec_id)
            .await
            .expect("forget"),
        "forget phải trả true"
    );
    let execs = state.vm_core().list_execs_all(&sid).await;
    assert!(
        !execs.iter().any(|exec| exec.exec_id == orphan.exec_id),
        "lệnh đã forget vẫn còn: {execs:?}"
    );
    eprintln!("gắn lại OK: lệnh mồ côi sống qua host khởi động lại, output + forget đúng");
}
