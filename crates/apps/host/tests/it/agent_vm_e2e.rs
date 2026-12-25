//! E2E WHP thật cho P3 · Máy ảo dùng chung (AgentVm) trên tệp đĩa cố định
//! (ADR-G7-004, PoC P0b, TC-G7-002 + TC-G7-009):
//!
//! - boot AgentVm đĩa 4 GiB, ghi boot id;
//! - nạp hai phiên A, B, chạy lệnh dài song song; kill phiên A theo cgroup
//!   thì tiến trình A chết còn B vẫn chạy;
//! - `upgrade_binary` hai lần, tiến trình mới thấy bản mới, boot id không đổi;
//! - ghi đầy đĩa từ A → ENOSPC rõ ràng; nạp C bị admission từ chối; xóa tệp
//!   → C được chấp nhận;
//! - runtime-host mới (tiến trình con đã thoát) mở lại cùng dữ liệu, gắn lại
//!   đúng VM, boot id không đổi.
//!
//! Chạy bằng:
//! ```text
//! set WINDAGENT_GUESTD_BIN=<windagent-guestd musl release>
//! cargo test -p windagent-runtime-host --test it agent_vm_e2e:: -- --ignored --nocapture --test-threads=1
//! ```

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windagent_guestd_proto::Stream;
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::{base::settings::default_settings, state::HostState};
use windagent_types::Profile;
use windagent_types::SafeU64;
use windagent_vm::{VmManager, VmRoot};
use windagent_vm_api::{AgentVmSettings, VmNetworkPreset, VmSettings};
use windagent_vm_core::guestd::{ExecEvent, ExecHandle};
use windagent_vm_core::shared::{AgentTemplateState, AgentVmService};

const CHILD_ENV: &str = "WINDAGENT_AGENT_VM_E2E_CHILD";
const VM_NAME_ENV: &str = "WINDAGENT_AGENT_VM_E2E_NAME";
const TEST_NAME: &str = "agent_vm_e2e::agent_vm_dung_chung_poc_p0b_va_tc_g7_002_009";

struct Guard {
    base: PathBuf,
    root: VmRoot,
    vm_name: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let manager = VmManager::for_agent_vms(self.root.clone());
        let _ = manager.kill(&self.vm_name);
        let _ = manager.delete(&self.vm_name, true);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn pkg_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    )
}

fn session_vm(data_root: &Path, pkg: &Path) -> VmSettings {
    VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..VmSettings::default()
    }
}

async fn open_host(base: &Path, pkg: &Path) -> Arc<HostState> {
    let data_root = base.join("data");
    let profile_dir = base.join("profile");
    let config_dir = profile_dir.join("config");
    let profile_data = profile_dir.join("data");
    let profile_logs = profile_dir.join("logs");
    for dir in [&config_dir, &profile_data, &profile_logs, &data_root] {
        std::fs::create_dir_all(dir).expect("tạo thư mục test");
    }
    let mut settings = default_settings();
    settings.vm = Some(session_vm(&data_root, pkg));
    settings.agent_vm = Some(AgentVmSettings {
        processors: SafeU64::new(2),
        memory_mib: SafeU64::new(2048),
        disk_gib: SafeU64::new(4),
        vm_name: None,
        shared_sessions: true,
        ..AgentVmSettings::default()
    });
    std::fs::write(
        config_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings"),
    )
    .expect("ghi settings.json");
    let host_paths =
        HostPaths::new(Profile::Dev, config_dir, profile_data, profile_logs).expect("HostPaths");
    HostState::new(host_paths).expect("HostState")
}

async fn run_in_session(
    service: &Arc<AgentVmService>,
    vm: &str,
    sid: &str,
    argv: &[&str],
) -> (Option<i32>, String, String) {
    let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_string()).collect();
    let mut handle = tokio::time::timeout(
        Duration::from_secs(30),
        service.spawn_in_session(vm, sid, &argv, &[]),
    )
    .await
    .expect("hạn spawn_in_session")
    .expect("spawn_in_session");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output { stream, data, .. }) => {
                    if stream == Stream::Stderr {
                        stderr.extend_from_slice(&data);
                    } else {
                        stdout.extend_from_slice(&data);
                    }
                }
                Some(ExecEvent::Exit(info)) => break info,
                Some(ExecEvent::Lost { reason }) => panic!("mất kết nối guestd: {reason}"),
                None => panic!("handle guestd đóng bất ngờ"),
            }
        }
    })
    .await
    .expect("hạn chờ lệnh phiên");
    (
        exit.code,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

async fn wait_handle_exit(handle: &mut ExecHandle, what: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Exit(_)) => return,
                Some(_) => {}
                None => panic!("{what}: handle guestd đóng trước khi thoát"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: tiến trình không thoát trong 20 s"));
}

async fn read_boot_id(service: &Arc<AgentVmService>, vm: &str, sid: &str) -> String {
    let (code, stdout, stderr) = run_in_session(
        service,
        vm,
        sid,
        &["/bin/sh", "-c", "cat /proc/sys/kernel/random/boot_id"],
    )
    .await;
    assert_eq!(code, Some(0), "đọc boot id lỗi: {stderr}");
    stdout.trim().to_string()
}

async fn count_ticks(service: &Arc<AgentVmService>, vm: &str, path: &str) -> u64 {
    let (code, stdout, stderr) = run_in_session(
        service,
        vm,
        "sess-b",
        &["/bin/sh", "-c", &format!("wc -l < {path}")],
    )
    .await;
    assert_eq!(code, Some(0), "đếm {path} lỗi: {stderr}");
    stdout.trim().parse::<u64>().expect("số dòng ticks")
}

async fn child_run(base: PathBuf, vm_name: String) {
    let pkg = pkg_dir();
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    let state = open_host(&base, &pkg).await;
    state.start_recovery();
    let service = Arc::clone(state.vm_core().agent_vm());

    // 1) Boot AgentVm đĩa nhỏ 4 GiB.
    let started = Instant::now();
    let status = service
        .ensure_running(&vm_name)
        .await
        .expect("boot AgentVm dùng chung");
    let boot_ms = started.elapsed().as_millis();
    assert_eq!(status.state.as_str(), "running", "{status:?}");
    assert_eq!(status.disk_gib, 4, "đĩa test phải đúng 4 GiB: {status:?}");
    let disk_path = root
        .agent_vm_paths(&vm_name)
        .expect("đường dẫn VM test")
        .scratch_img();
    let disk_len = std::fs::metadata(&disk_path).expect("tệp disk.img").len();
    assert_eq!(disk_len, 4 * 1024 * 1024 * 1024, "disk.img phải đúng 4 GiB");
    assert_eq!(
        status.template.state,
        AgentTemplateState::Missing,
        "chưa build template nền: {status:?}"
    );
    eprintln!("[con] boot AgentVm {vm_name} xong trong {boot_ms} ms");

    // 2) Nạp hai phiên A, B; đo thời gian attach.
    let attach_started = Instant::now();
    service
        .attach_session(&vm_name, "sess-a")
        .await
        .expect("attach sess-a");
    let attach_a_ms = attach_started.elapsed().as_millis();
    let attach_started = Instant::now();
    service
        .attach_session(&vm_name, "sess-b")
        .await
        .expect("attach sess-b");
    let attach_b_ms = attach_started.elapsed().as_millis();
    eprintln!("[con] attach sess-a {attach_a_ms} ms, sess-b {attach_b_ms} ms");

    let boot_id = read_boot_id(&service, &vm_name, "sess-a").await;
    assert!(!boot_id.is_empty(), "boot id rỗng");
    assert_eq!(
        status.boot_id.as_deref(),
        Some(boot_id.as_str()),
        "boot id trong status phải khớp /proc"
    );
    eprintln!("[con] boot id = {boot_id}");

    // 3) Chạy lệnh dài song song ở A và B; kill A theo cgroup không ảnh hưởng B.
    let script_a = "echo $$ > /agents/sess-a/work/self.pid; while true; do date +%s%N >> /agents/sess-a/work/ticks; sleep 0.2; done";
    let script_b = "echo $$ > /agents/sess-b/work/self.pid; while true; do date +%s%N >> /agents/sess-b/work/ticks; sleep 0.2; done";
    let argv_a: Vec<String> = ["/bin/sh", "-c", script_a]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let argv_b: Vec<String> = ["/bin/sh", "-c", script_b]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut handle_a = service
        .spawn_in_session(&vm_name, "sess-a", &argv_a, &[])
        .await
        .expect("spawn lệnh dài A");
    let mut handle_b = service
        .spawn_in_session(&vm_name, "sess-b", &argv_b, &[])
        .await
        .expect("spawn lệnh dài B");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(count_ticks(&service, &vm_name, "/agents/sess-a/work/ticks").await > 0);
    assert!(count_ticks(&service, &vm_name, "/agents/sess-b/work/ticks").await > 0);

    service
        .kill_session(&vm_name, "sess-a")
        .await
        .expect("kill sess-a");
    wait_handle_exit(&mut handle_a, "lệnh dài A").await;
    let a1 = count_ticks(&service, &vm_name, "/agents/sess-a/work/ticks").await;
    let b1 = count_ticks(&service, &vm_name, "/agents/sess-b/work/ticks").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let a2 = count_ticks(&service, &vm_name, "/agents/sess-a/work/ticks").await;
    let b2 = count_ticks(&service, &vm_name, "/agents/sess-b/work/ticks").await;
    assert_eq!(
        a2, a1,
        "tiến trình A phải chết sau kill cgroup ({a1} -> {a2})"
    );
    assert!(b2 > b1, "tiến trình B phải còn chạy ({b1} -> {b2})");
    service
        .kill_session(&vm_name, "sess-b")
        .await
        .expect("kill sess-b");
    wait_handle_exit(&mut handle_b, "lệnh dài B").await;
    eprintln!("[con] kill cgroup A không ảnh hưởng B: A {a1}->{a2}, B {b1}->{b2}");

    // 4) Nâng cấp binary hai lần, không boot lại VM.
    let v1_path = base.join("g7test-bin-v1");
    let v2_path = base.join("g7test-bin-v2");
    std::fs::write(&v1_path, b"#!/bin/sh\necho g7test-v1\n").expect("ghi v1");
    std::fs::write(&v2_path, b"#!/bin/sh\necho g7test-v2\n").expect("ghi v2");
    let up1_started = Instant::now();
    let installed = service
        .upgrade_binary(&vm_name, "g7test-bin", &v1_path)
        .await
        .expect("upgrade v1");
    let upgrade1_ms = up1_started.elapsed().as_millis();
    assert_eq!(installed, "/opt/windagent/bin/g7test-bin");
    let (code, stdout, stderr) = run_in_session(
        &service,
        &vm_name,
        "sess-a",
        &["/opt/windagent/bin/g7test-bin"],
    )
    .await;
    assert_eq!(code, Some(0), "chạy binary v1 lỗi: {stderr}");
    assert!(stdout.contains("g7test-v1"), "v1 output: {stdout:?}");
    let up2_started = Instant::now();
    service
        .upgrade_binary(&vm_name, "g7test-bin", &v2_path)
        .await
        .expect("upgrade v2");
    let upgrade2_ms = up2_started.elapsed().as_millis();
    let (code, stdout, stderr) = run_in_session(
        &service,
        &vm_name,
        "sess-a",
        &["/opt/windagent/bin/g7test-bin"],
    )
    .await;
    assert_eq!(code, Some(0), "chạy binary v2 lỗi: {stderr}");
    assert!(stdout.contains("g7test-v2"), "v2 output: {stdout:?}");
    assert_eq!(
        read_boot_id(&service, &vm_name, "sess-a").await,
        boot_id,
        "nâng cấp binary không được đổi boot id"
    );
    eprintln!("[con] upgrade v1 {upgrade1_ms} ms, v2 {upgrade2_ms} ms; boot id không đổi");

    // 5) Ghi đầy đĩa từ phiên A: ENOSPC rõ ràng, C bị admission từ chối, xóa tệp → C được nhận.
    let fill_script = "avail=$(df -B1 -P /agents | awk 'NR==2 {print $4}')\n\
fill=$((avail * 90 / 100))\n\
if ! fallocate -l \"$fill\" /agents/sess-a/work/fill.bin 2>/tmp/fill.err; then\n\
  count=$((fill / 1048576))\n\
  dd if=/dev/zero of=/agents/sess-a/work/fill.bin bs=1M count=\"$count\" 2>>/tmp/fill.err || true\n\
fi\n\
dd if=/dev/zero of=/agents/sess-a/work/overflow.bin bs=1M count=1024 2>&1\n\
echo DD_RC=$?\n";
    let (code, stdout, stderr) = run_in_session(
        &service,
        &vm_name,
        "sess-a",
        &["/bin/sh", "-c", fill_script],
    )
    .await;
    assert_eq!(code, Some(0), "script ghi đầy đĩa lỗi: {stderr}");
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        combined.contains("No space left on device") || combined.contains("No space left"),
        "phải báo ENOSPC rõ ràng: {combined}"
    );
    let denied = service
        .attach_session(&vm_name, "sess-c")
        .await
        .expect_err("đĩa dưới 15% phải từ chối phiên C");
    assert!(
        denied.contains("Không đủ chỗ trống") && denied.contains("15%"),
        "lý do từ chối phải rõ ràng: {denied}"
    );
    eprintln!("[con] admission từ chối C đúng: {denied}");
    let disk_len_after_fill = std::fs::metadata(&disk_path)
        .expect("tệp disk.img sau khi ghi đầy")
        .len();
    assert_eq!(
        disk_len_after_fill,
        4 * 1024 * 1024 * 1024,
        "disk.img không được vượt kích thước đã đặt"
    );

    let (code, _, stderr) = run_in_session(
        &service,
        &vm_name,
        "sess-a",
        &[
            "/bin/sh",
            "-c",
            "rm -f /agents/sess-a/work/fill.bin /agents/sess-a/work/overflow.bin",
        ],
    )
    .await;
    assert_eq!(code, Some(0), "xóa tệp chiếm đĩa lỗi: {stderr}");
    service
        .attach_session(&vm_name, "sess-c")
        .await
        .expect("sau khi xóa tệp, C phải được chấp nhận");
    let (code, stdout, stderr) =
        run_in_session(&service, &vm_name, "sess-c", &["/bin/echo", "c-ok"]).await;
    assert_eq!(code, Some(0), "chạy lệnh trong C lỗi: {stderr}");
    assert_eq!(stdout.trim(), "c-ok");
    let usage = service.disk_usage(&vm_name).await.expect("disk usage");
    assert!(usage.total_bytes > 0 && usage.free_bytes > 0, "{usage:?}");
    assert!(
        usage
            .sessions
            .iter()
            .any(|session| session.session_id == "sess-c"),
        "danh sách phiên phải có C: {usage:?}"
    );
    assert_eq!(
        read_boot_id(&service, &vm_name, "sess-a").await,
        boot_id,
        "thao tác đĩa/admission không đổi boot id"
    );

    std::fs::write(
        base.join("child_result.txt"),
        format!(
            "BOOT_ID={boot_id}\nBOOT_MS={boot_ms}\nATTACH_A_MS={attach_a_ms}\nATTACH_B_MS={attach_b_ms}\nUPGRADE1_MS={upgrade1_ms}\nUPGRADE2_MS={upgrade2_ms}\n"
        ),
    )
    .expect("ghi kết quả con");
    state.shutdown().await;
    eprintln!("[con] xong; giữ VM chạy cho host mới gắn lại");
}

fn parse_result_line(text: &str, key: &str) -> String {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("thiếu {key} trong kết quả con: {text}"))
        .trim()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật: cần Hypervisor Platform + gói runtime pkg-g8 + binary guestd musl"]
async fn agent_vm_dung_chung_poc_p0b_va_tc_g7_002_009() {
    if let Ok(base) = std::env::var(CHILD_ENV) {
        let vm_name = std::env::var(VM_NAME_ENV).expect("thiếu tên VM con");
        child_run(PathBuf::from(base), vm_name).await;
        return;
    }
    let pkg = pkg_dir();
    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .expect("cần đặt WINDAGENT_GUESTD_BIN trỏ binary windagent-guestd musl release");
    assert!(
        guestd_bin.is_file(),
        "WINDAGENT_GUESTD_BIN không trỏ tới tệp: {}",
        guestd_bin.display()
    );
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "windagent-agent-vm-e2e-{}-{nanos}",
        std::process::id()
    ));
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) =
        VmManager::new(root.clone()).probe()
    {
        eprintln!("bỏ qua AgentVm E2E: {reason}");
        return;
    }
    let vm_name = format!("g7test-{:x}", nanos % 0xffff_ffffu128);
    let guard = Guard {
        base: base.clone(),
        root: root.clone(),
        vm_name: vm_name.clone(),
    };

    // Giai đoạn 1: host thứ nhất trong tiến trình con chạy toàn bộ kịch bản rồi thoát.
    let status = Command::new(std::env::current_exe().expect("current_exe"))
        .args([
            "--ignored",
            "--exact",
            TEST_NAME,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, &base)
        .env(VM_NAME_ENV, &vm_name)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .expect("chạy tiến trình host con");
    assert!(status.success(), "tiến trình con E2E lỗi: {status:?}");
    let child_result =
        std::fs::read_to_string(base.join("child_result.txt")).expect("đọc kết quả con");
    let boot_id = parse_result_line(&child_result, "BOOT_ID");

    // Giai đoạn 2: runtime-host mới mở lại cùng dữ liệu, gắn lại VM đang sống.
    let state = open_host(&base, &pkg).await;
    state.start_recovery();
    let service = Arc::clone(state.vm_core().agent_vm());
    let reattach_started = Instant::now();
    let status = tokio::time::timeout(Duration::from_secs(120), service.ensure_running(&vm_name))
        .await
        .expect("gắn lại AgentVm quá 120 s")
        .expect("gắn lại AgentVm");
    let reattach_ms = reattach_started.elapsed().as_millis();
    assert_eq!(
        status.state.as_str(),
        "running",
        "VM phải còn sống sau khi host khởi động lại: {status:?}"
    );
    let boot_after = read_boot_id(&service, &vm_name, "sess-a").await;
    assert_eq!(boot_after, boot_id, "gắn lại không được đổi boot id");
    if let Some(status_boot) = status.boot_id.as_deref() {
        assert_eq!(status_boot, boot_id, "guestd gắn lại sai boot id");
    }
    eprintln!(
        "[cha] gắn lại AgentVm {vm_name} sau {reattach_ms} ms; boot id không đổi = {boot_id}"
    );
    eprintln!(
        "[cha] đo: boot {} ms, attach A {} ms, attach B {} ms, upgrade {} / {} ms, gắn lại {} ms",
        parse_result_line(&child_result, "BOOT_MS"),
        parse_result_line(&child_result, "ATTACH_A_MS"),
        parse_result_line(&child_result, "ATTACH_B_MS"),
        parse_result_line(&child_result, "UPGRADE1_MS"),
        parse_result_line(&child_result, "UPGRADE2_MS"),
        reattach_ms
    );

    // Dọn CHỈ VM test: dừng và xóa dữ liệu `vms/<tên test>`.
    service
        .stop(&vm_name, false)
        .await
        .expect("dừng VM test trước khi dọn");
    drop(service);
    drop(state);
    let manager = VmManager::for_agent_vms(root.clone());
    manager.delete(&vm_name, true).expect("xóa dữ liệu VM test");
    drop(guard);
}
