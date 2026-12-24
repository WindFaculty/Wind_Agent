//! PoC G6 hotplug (2026-12-17): vCPU online/offline trong guest dưới root,
//! dùng kernel/OpenVMM nvx hiện có (chưa fork). Chạy bằng:
//! `cargo test -p windagent-vm --test hotplug_poc -- --ignored --nocapture`
//! Gói runtime biến thể root: `WINDAGENT_VM_ROOT_PKG` (mặc định
//! `D:\data\deepswe\nvx-root-variant`). Dữ liệu phiên ở thư mục tạm mới.

use std::path::PathBuf;
use std::time::Duration;

use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

struct Guard {
    root: VmRoot,
    sid: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        if std::env::var_os("WINDAGENT_POC_KEEP").is_some() {
            eprintln!("giữ dữ liệu PoC tại {}", self.root.data_root.display());
            return;
        }
        let _ = manager.delete(&self.sid, true);
        let _ = std::fs::remove_dir_all(&self.root.data_root);
    }
}

fn run(manager: &VmManager, sid: &str, cmd: &str, secs: u64) -> (Option<i32>, String) {
    let out = manager
        .exec(sid, cmd, "/", Duration::from_secs(secs), &|| false)
        .expect("exec");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!("$ {cmd}\n  exit={:?}\n{text}", out.exit_code);
    (out.exit_code, text)
}

/// Thời gian CPU (giây) của tiến trình host, đo bằng PowerShell không cửa sổ.
#[cfg(windows)]
fn host_cpu_seconds(pid: u32) -> f64 {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("(Get-Process -Id {pid}).TotalProcessorTime.TotalSeconds"),
        ])
        .creation_flags(0x0800_0000)
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace(',', ".")
        .parse()
        .unwrap_or(-1.0)
}

#[cfg(not(windows))]
fn host_cpu_seconds(_pid: u32) -> f64 {
    -1.0
}

#[test]
#[ignore = "PoC WHP thật: cần Hypervisor Platform + gói nvx biến thể root"]
fn poc_vcpu_online_offline_as_root() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_ROOT_PKG")
            .unwrap_or_else(|_| r"D:\data\deepswe\nvx-root-variant".to_string()),
    );
    let data_root =
        std::env::temp_dir().join(format!("windagent-vm-hotplug-poc-{}", std::process::id()));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let sid = "g6hotplugpoc";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let spec = VmSpec {
        processors: 8,
        memory_mib: 2048,
        root_workload: true,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let started = std::time::Instant::now();
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!("boot: {:?} pid={:?}", started.elapsed(), status.pid);
    let pid = status.pid.expect("pid");

    let (code, text) = run(
        &manager,
        sid,
        "id -u; nproc; cat /sys/devices/system/cpu/online /sys/devices/system/cpu/possible /sys/devices/system/cpu/present; \
         cat /proc/cmdline; grep -E 'MemTotal|MemFree' /proc/meminfo; \
         cat /sys/devices/system/memory/block_size_bytes 2>&1; ls /sys/devices/system/memory 2>&1 | head -40; \
         cat /sys/devices/system/memory/auto_online_blocks 2>&1; grep -E ' /sys | /proc ' /proc/mounts; \
         mount -o remount,rw /sys; echo remount_rc=$?; grep ' /sys ' /proc/mounts; \
         echo 0 > /sys/devices/system/cpu/cpu7/online; echo off_rc=$?; nproc; echo 1 > /sys/devices/system/cpu/cpu7/online; nproc",
        60,
    );
    if !text.contains("off_rc=0") {
        panic!("không ghi được sysfs dù đã remount: {text}");
    }
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.lines().next().unwrap_or("").trim() == "0",
        "không phải root: {text}"
    );

    // Tải CPU nền trong suốt chu kỳ offline/online; 10 vòng 8 -> 1 -> 8.
    let script = r#"
set -u
pids=''
for i in 1 2 3 4; do (while :; do :; done) >/dev/null 2>&1 & pids="$pids $!"; done
fails=0
for round in 1 2 3 4 5 6 7 8 9 10; do
  for c in 7 6 5 4 3 2 1; do echo 0 > /sys/devices/system/cpu/cpu$c/online || fails=$((fails+1)); done
  n1=$(nproc)
  for c in 1 2 3 4 5 6 7; do echo 1 > /sys/devices/system/cpu/cpu$c/online || fails=$((fails+1)); done
  n8=$(nproc)
  echo "round=$round down=$n1 up=$n8"
done
kill $pids 2>/dev/null
sleep 1
echo "fails=$fails"
cat /sys/devices/system/cpu/online
"#;
    let t = std::time::Instant::now();
    let (code, text) = run(&manager, sid, script, 300);
    eprintln!("10 vòng mất {:?}", t.elapsed());
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("fails=0"), "{text}");
    assert!(text.contains("round=10 down=1 up=8"), "{text}");

    // CPU host khi idle: 8 online vs 1 online.
    let idle = |label: &str| {
        let a = host_cpu_seconds(pid);
        std::thread::sleep(Duration::from_secs(15));
        let b = host_cpu_seconds(pid);
        eprintln!("host cpu idle [{label}]: {:.3}s / 15s", b - a);
    };
    idle("8 online");
    run(
        &manager,
        sid,
        "for c in 7 6 5 4 3 2 1; do echo 0 > /sys/devices/system/cpu/cpu$c/online; done; cat /sys/devices/system/cpu/online",
        60,
    );
    idle("1 online");

    // Thử offline một memory block (kernel hiện thiếu MEMORY_HOTREMOVE -> mong đợi lỗi).
    run(
        &manager,
        sid,
        "b=$(ls -d /sys/devices/system/memory/memory* | tail -1); cat $b/state $b/removable 2>&1; echo offline > $b/state; echo rc=$?; cat $b/state",
        60,
    );
}

/// W1: đổi vCPU qua guest agent (APP_RESOURCES), workload KHÔNG root, cả khi
/// rảnh lẫn khi đang có execution. Gói: `WINDAGENT_VM_RES_PKG` (initramfs đã
/// repack bằng nvx-init/nvx-managed-agent của fork).
#[test]
#[ignore = "PoC WHP thật: cần gói runtime có guest agent fork (APP_RESOURCES)"]
fn poc_vcpu_resources_via_agent_nonroot() {
    use std::cell::RefCell;
    use windagent_vm::{ExecCommand, ExecCommandResult, ExecHooks};

    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_RES_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-w12".to_string()),
    );
    let data_root =
        std::env::temp_dir().join(format!("windagent-vm-hotplug-res-{}", std::process::id()));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let sid = "g6hotplugres";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let spec = VmSpec {
        processors: 8,
        memory_mib: 2048,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");

    let (_, who) = run(&manager, sid, "id -u; nproc", 60);
    assert!(
        who.lines().next().unwrap_or("").trim() != "0",
        "phải là workload thường: {who}"
    );

    // Rảnh: đọc, giảm 8 -> 2, đọc lại, quá possible bị từ chối.
    let st = manager
        .set_resources(sid, None, Duration::from_secs(30))
        .expect("read");
    eprintln!("idle read: {st:?}");
    assert_eq!((st.online_cpus, st.possible_cpus), (8, 8));
    let st = manager
        .set_resources(sid, Some(2), Duration::from_secs(30))
        .expect("set 2");
    eprintln!("idle set 2: {st:?}");
    assert_eq!(st.online_cpus, 2);
    let (_, n) = run(
        &manager,
        sid,
        "nproc; cat /sys/devices/system/cpu/online",
        60,
    );
    assert!(n.starts_with("2"), "{n}");
    let err = manager.set_resources(sid, Some(9), Duration::from_secs(30));
    eprintln!("set 9 -> {err:?}");
    assert!(err.is_err());

    // Đang exec: lệnh in nproc mỗi 0,5 s trong 8 s; giữa chừng đổi 2 -> 8 -> 3.
    let started = std::time::Instant::now();
    let results: RefCell<Vec<(u64, String)>> = RefCell::new(Vec::new());
    let mut sent = 0u64;
    let mut poll = || -> Option<(u64, ExecCommand)> {
        let t = started.elapsed();
        let next = match sent {
            0 if t > Duration::from_secs(2) => Some(8),
            1 if t > Duration::from_secs(5) => Some(3),
            _ => None,
        }?;
        sent += 1;
        Some((
            sent,
            ExecCommand::Resources {
                online_cpus: Some(next),
                memory: None,
                deadline: std::time::Instant::now() + Duration::from_secs(20),
            },
        ))
    };
    let mut on_result = |id: u64, r: ExecCommandResult| {
        results.borrow_mut().push((id, format!("{r:?}")));
    };
    let mut on_output = |_: bool, b: &[u8]| eprint!("{}", String::from_utf8_lossy(b));
    let mut on_tick = || {};
    let cancelled = || false;
    let mut hooks = ExecHooks {
        cancelled: &cancelled,
        on_output: &mut on_output,
        on_tick: &mut on_tick,
        poll_control: &mut poll,
        on_control_result: &mut on_result,
    };
    let out = manager
        .exec_with(
            sid,
            "i=0; while [ $i -lt 16 ]; do echo \"t=$i nproc=$(nproc)\"; sleep 0.5; i=$((i+1)); done",
            "/",
            Duration::from_secs(60),
            &mut hooks,
        )
        .expect("exec_with");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    eprintln!("exit={:?} results={:?}", out.exit_code, results.borrow());
    assert_eq!(out.exit_code, Some(0));
    assert!(stdout.contains("t=15"), "lệnh bị gián đoạn: {stdout}");
    assert!(stdout.contains("nproc=2"), "{stdout}");
    assert!(stdout.contains("nproc=8"), "{stdout}");
    assert!(stdout.contains("nproc=3"), "{stdout}");
    let res = results.borrow();
    assert_eq!(res.len(), 2, "{res:?}");
    assert!(res.iter().all(|(_, r)| r.contains("Ok(")), "{res:?}");
}

/// Bộ nhớ (working set, private) của tiến trình host, MiB.
#[cfg(windows)]
fn host_mem_mib(pid: u32) -> (f64, f64) {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("$p=Get-Process -Id {pid}; \"$($p.WorkingSet64) $($p.PrivateMemorySize64)\""),
        ])
        .creation_flags(0x0800_0000)
        .output()
        .expect("powershell");
    let text = String::from_utf8_lossy(&out.stdout);
    let mut it = text
        .split_whitespace()
        .map(|v| v.parse::<f64>().unwrap_or(-1.0) / 1_048_576.0);
    (it.next().unwrap_or(-1.0), it.next().unwrap_or(-1.0))
}

#[cfg(not(windows))]
fn host_mem_mib(_pid: u32) -> (f64, f64) {
    (-1.0, -1.0)
}

/// W3+W5: RAM tăng khi đang chạy. Boot 2 GiB, dự trữ 4 GiB; host cắm 1 GiB qua
/// cổng quản lý (`--microvm-management`), guest root nạp khối bằng
/// `/sys/devices/system/memory/probe` (chưa có virtio-mem), online, rồi ghi dữ
/// liệu vượt 2 GiB và kiểm tra lại. Gói: `WINDAGENT_VM_RAM_PKG` (biến thể root
/// + openvmm fork).
#[test]
#[ignore = "PoC WHP thật: cần gói runtime biến thể root + openvmm fork có --microvm-management"]
fn poc_ram_plug_via_management_as_root() {
    const BLOCK: u64 = 128 << 20;
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_RAM_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-ram".to_string()),
    );
    let data_root =
        std::env::temp_dir().join(format!("windagent-vm-hotplug-ram-{}", std::process::id()));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let sid = "g6hotplugram";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let spec = VmSpec {
        processors: 4,
        memory_mib: 2048,
        memory_capacity_mib: Some(4096),
        root_workload: true,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let started = std::time::Instant::now();
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!("boot: {:?} pid={:?}", started.elapsed(), status.pid);
    let pid = status.pid.expect("pid");
    let mem = |label: &str| {
        let (ws, private) = host_mem_mib(pid);
        eprintln!("host mem [{label}]: working set {ws:.0} MiB, private {private:.0} MiB");
        (ws, private)
    };
    mem("boot");

    let state = manager
        .query_memory(sid, Duration::from_secs(20))
        .expect("query");
    eprintln!("query: {state:?}");
    assert_eq!(state.active_bytes, 2048 << 20);
    assert_eq!(state.capacity_bytes, 4096 << 20);
    assert_eq!(state.plugged_bytes, 0);

    let (code, text) = run(
        &manager,
        sid,
        "id -u; mount -o remount,rw /sys; grep MemTotal /proc/meminfo; \
         cat /sys/devices/system/memory/block_size_bytes; ls /sys/devices/system/memory | tr '\\n' ' '",
        60,
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.starts_with('0'), "không phải root: {text}");

    // Cắm 2 GiB phía host, guest chỉ nạp 1 GiB đầu (8 khối từ 0x8000_0000).
    let state = manager
        .set_plugged_memory(sid, 2048 << 20, Duration::from_secs(20))
        .expect("plug 2 GiB");
    eprintln!("plug 2 GiB: {state:?}");
    assert_eq!(state.plugged_bytes, 2048 << 20);
    mem("plugged 2 GiB, guest chưa nạp");
    let mut probe = String::from("mount -o remount,rw /sys; set -e\n");
    for i in 0..8u64 {
        let addr = 0x8000_0000u64 + i * BLOCK;
        let n = addr / BLOCK;
        probe.push_str(&format!(
            "echo {addr:#x} > /sys/devices/system/memory/probe\n\
             echo online_movable > /sys/devices/system/memory/memory{n}/state 2>/dev/null || echo online > /sys/devices/system/memory/memory{n}/state\n\
             echo \"memory{n}=$(cat /sys/devices/system/memory/memory{n}/state)\"\n"
        ));
    }
    probe.push_str("grep -E 'MemTotal|MemFree' /proc/meminfo\n");
    let (code, text) = run(&manager, sid, &probe, 120);
    assert_eq!(code, Some(0), "{text}");
    let total_kib: u64 = text
        .lines()
        .find(|l| l.starts_with("MemTotal"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(total_kib > 2_900_000, "MemTotal không tăng: {text}");

    // Ghi ~2,4 GiB vào tmpfs (vượt RAM boot), băm, đọc lại.
    let fill = r#"
set -e
mkdir -p /mnt/big
mount -t tmpfs -o size=2700m tmpfs /mnt/big
head -c 64M /dev/urandom > /mnt/big/seed
want=$(sha256sum /mnt/big/seed | cut -d' ' -f1)
i=0
while [ $i -lt 37 ]; do cp /mnt/big/seed /mnt/big/c$i; i=$((i+1)); done
grep -E 'MemTotal|MemFree|MemAvailable|Shmem:' /proc/meminfo
bad=0
for f in /mnt/big/c*; do [ "$(sha256sum $f | cut -d' ' -f1)" = "$want" ] || bad=$((bad+1)); done
echo "bad=$bad"
"#;
    let (code, text) = run(&manager, sid, fill, 300);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("bad=0"), "{text}");
    mem("guest dùng ~2,4 GiB");

    // Rút phần host đã cắm mà guest chưa nạp (1 GiB cuối).
    let state = manager
        .set_plugged_memory(sid, 1024 << 20, Duration::from_secs(20))
        .expect("unplug unused 1 GiB");
    eprintln!("unplug 1 GiB chưa dùng: {state:?}");
    assert_eq!(state.plugged_bytes, 1024 << 20);
    let (code, text) = run(
        &manager,
        sid,
        "bad=0; want=$(sha256sum /mnt/big/seed | cut -d' ' -f1); \
         for f in /mnt/big/c*; do [ \"$(sha256sum $f | cut -d' ' -f1)\" = \"$want\" ] || bad=$((bad+1)); done; echo bad=$bad",
        300,
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("bad=0"), "{text}");
    mem("sau khi rút 1 GiB chưa dùng");

    // Guest giải phóng dữ liệu; thử offline các khối (kernel chưa có
    // MEMORY_HOTREMOVE nên mong đợi lỗi) — chỉ ghi nhận.
    // Đọc đĩa sau khi guest đã đặt bộ đệm I/O vào RAM mới cắm: virtio phải
    // DMA được vào vùng mở rộng (lỗi cũ: virtio_blk dừng worker, lệnh treo).
    let (code, text) = run(
        &manager,
        sid,
        "umount /mnt/big; echo umount_rc=$?; grep -E 'MemTotal|MemFree' /proc/meminfo; \
         dd if=/dev/zero of=/tmp/io.bin bs=1M count=512 conv=fsync 2>&1 | tail -1; \
         sync; echo 3 > /proc/sys/vm/drop_caches; sha256sum /tmp/io.bin; rm /tmp/io.bin",
        120,
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("umount_rc=0"), "{text}");
    let (code, text) = run(&manager, sid, "dmesg | tail -15", 60);
    assert_eq!(code, Some(0), "{text}");
    run(
        &manager,
        sid,
        "cat /sys/devices/system/memory/memory23/state; \
         echo offline > /sys/devices/system/memory/memory23/state; echo offline_rc=$?",
        60,
    );
    run(&manager, sid, "dmesg | tail -15; uptime", 60);
    mem("cuối");
}

/// Client RFB 3.8 tối giản (security None, mã hoá Raw) để đo stream VNC mà
/// không mở cửa sổ nào.
mod rfb {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    pub struct Client {
        pub s: TcpStream,
        pub width: u16,
        pub height: u16,
        bpp: usize,
    }

    fn u16be(b: &[u8]) -> u16 {
        u16::from_be_bytes([b[0], b[1]])
    }

    impl Client {
        pub fn handshake(mut s: TcpStream) -> std::io::Result<Self> {
            let mut ver = [0u8; 12];
            s.read_exact(&mut ver)?;
            eprintln!("rfb server: {:?}", String::from_utf8_lossy(&ver));
            s.write_all(b"RFB 003.008\n")?;
            let mut n = [0u8; 1];
            s.read_exact(&mut n)?;
            let mut types = vec![0u8; usize::from(n[0])];
            s.read_exact(&mut types)?;
            assert!(
                types.contains(&1),
                "server không cho security None: {types:?}"
            );
            s.write_all(&[1])?;
            let mut res = [0u8; 4];
            s.read_exact(&mut res)?;
            assert_eq!(u32::from_be_bytes(res), 0, "security result");
            s.write_all(&[1])?; // ClientInit shared
            let mut init = [0u8; 24];
            s.read_exact(&mut init)?;
            let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
            let mut name = vec![0u8; name_len];
            s.read_exact(&mut name)?;
            let width = u16be(&init[0..2]);
            let height = u16be(&init[2..4]);
            let bpp = usize::from(init[4]) / 8;
            eprintln!(
                "rfb desktop {:?} {width}x{height} bpp={}",
                String::from_utf8_lossy(&name),
                bpp * 8
            );
            // SetEncodings: Raw.
            s.write_all(&[2, 0, 0, 1, 0, 0, 0, 0])?;
            Ok(Self {
                s,
                width,
                height,
                bpp,
            })
        }

        pub fn request(&mut self, incremental: bool) -> std::io::Result<()> {
            let [w0, w1] = self.width.to_be_bytes();
            let [h0, h1] = self.height.to_be_bytes();
            self.s
                .write_all(&[3, u8::from(incremental), 0, 0, 0, 0, w0, w1, h0, h1])
        }

        pub fn pointer(&mut self, x: u16, y: u16, mask: u8) -> std::io::Result<()> {
            let [x0, x1] = x.to_be_bytes();
            let [y0, y1] = y.to_be_bytes();
            self.s.write_all(&[5, mask, x0, x1, y0, y1])
        }

        /// Đọc tới hết một FramebufferUpdate; trả (số rect, số byte pixel).
        pub fn read_update(&mut self) -> std::io::Result<(usize, usize)> {
            loop {
                let mut t = [0u8; 1];
                self.s.read_exact(&mut t)?;
                match t[0] {
                    0 => {
                        let mut h = [0u8; 3];
                        self.s.read_exact(&mut h)?;
                        let rects = usize::from(u16be(&h[1..3]));
                        let mut bytes = 0;
                        for _ in 0..rects {
                            let mut r = [0u8; 12];
                            self.s.read_exact(&mut r)?;
                            let w = usize::from(u16be(&r[4..6]));
                            let hgt = usize::from(u16be(&r[6..8]));
                            let enc = i32::from_be_bytes([r[8], r[9], r[10], r[11]]);
                            assert_eq!(enc, 0, "chỉ xin Raw");
                            let n = w * hgt * self.bpp;
                            let mut px = vec![0u8; n];
                            self.s.read_exact(&mut px)?;
                            bytes += n;
                        }
                        return Ok((rects, bytes));
                    }
                    2 => {}
                    3 => {
                        let mut h = [0u8; 7];
                        self.s.read_exact(&mut h)?;
                        let len = u32::from_be_bytes([h[3], h[4], h[5], h[6]]) as usize;
                        let mut text = vec![0u8; len];
                        self.s.read_exact(&mut text)?;
                    }
                    other => panic!("message RFB lạ: {other}"),
                }
            }
        }
    }
}

/// Màn hình trực tiếp (stream, không chụp định kỳ): guest root cài
/// Xvfb + openbox + x11vnc + xterm bằng apt, x11vnc reverse tới cổng
/// host-loopback `screen_port`; test là client RFB, đo update/giây khi xterm
/// liên tục đổi nội dung và kiểm tra chuột tới được guest.
#[test]
#[ignore = "PoC WHP thật + mạng: cần gói biến thể root, apt tải gói từ Internet"]
fn poc_display_reverse_vnc_as_root() {
    use std::net::TcpListener;
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_ROOT_PKG")
            .unwrap_or_else(|_| r"D:\data\deepswe\nvx-root-variant".to_string()),
    );
    let data_root =
        std::env::temp_dir().join(format!("windagent-vm-hotplug-gui-{}", std::process::id()));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let sid = "g6hotplugui";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let spec = VmSpec {
        processors: 4,
        memory_mib: 4096,
        scratch_gib: 4,
        root_workload: true,
        screen_port: Some(port),
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("fsutil")
            .args(["sparse", "queryflag"])
            .arg(paths.scratch_img())
            .creation_flags(0x0800_0000)
            .output()
            .expect("fsutil");
        let text = String::from_utf8_lossy(&out.stdout);
        eprintln!("scratch: {}", text.trim());
        assert!(!text.contains("NOT"), "scratch.img không sparse: {text}");
    }

    // Lớp ghi của / là ext4 trên scratch nhưng chưa được nới: workload không
    // thấy /dev/vd*. Dưới root: tạo node, mount lại chính thiết bị đó để
    // resize2fs nhận ra đang mount rồi nới online.
    let (code, text) = run(
        &manager,
        sid,
        "df -h / | tail -1; ls /sys/block; \
         for b in /sys/block/vd*; do n=${b##*/}; [ -e /dev/$n ] || mknod /dev/$n b $(cut -d: -f1 $b/dev) $(cut -d: -f2 $b/dev); \
           echo \"$n $(cat $b/size) sectors $(blkid -o value -s TYPE /dev/$n 2>/dev/null)\"; done; \
         dev=; for n in /dev/vd*; do [ \"$(blkid -o value -s TYPE $n 2>/dev/null)\" = ext4 ] && dev=$n; done; echo scratch=$dev; \
         which python3 perl; mkdir -p /mnt/scratch-rw && mount $dev /mnt/scratch-rw; \\
         bs=$(stat -f -c %S /mnt/scratch-rw); blocks=$(( $(cat /sys/block/${dev##*/}/size) * 512 / bs )); echo bs=$bs blocks=$blocks; \\
         perl -e 'open(my $f, \"<\", $ARGV[0]) or die \"open: $!\"; ioctl($f, 0x40086610, pack(\"Q\", $ARGV[1])) or die \"ioctl: $!\"; print \"resized\\n\"' /mnt/scratch-rw $blocks; \\
         umount /mnt/scratch-rw; df -h / | tail -1",
        120,
    );
    assert_eq!(code, Some(0), "{text}");

    let t = std::time::Instant::now();
    let apt_log = paths.work_dir().join("apt.log");
    let (code, text) = run(
        &manager,
        sid,
        "export DEBIAN_FRONTEND=noninteractive; id -u; cat /etc/os-release | head -2; \
         A='-o APT::Sandbox::User=root -q'; \
         apt-get $A update >/work/apt.log 2>&1 || grep -E '^(E|W):' /work/apt.log | grep -v Translation | tail -5; \
         apt-get $A install -y --no-install-recommends xvfb openbox x11vnc xterm xdotool >>/work/apt.log 2>&1 \
           || { grep -vE '^(Get|Ign|Hit):' /work/apt.log | tail -30; exit 4; }; \
         which Xvfb openbox x11vnc xterm xdotool; df -h / | tail -1",
        900,
    );
    eprintln!("apt mất {:?}", t.elapsed());
    if code != Some(0) {
        let log = std::fs::read_to_string(&apt_log).unwrap_or_default();
        let tail: Vec<&str> = log.lines().rev().take(40).collect();
        eprintln!("apt.log (cuối, đảo ngược):\n{}", tail.join("\n"));
    }
    assert_eq!(code, Some(0), "{text}");

    // Mỗi exec có PID namespace và /tmp riêng, tiến trình nền chết theo exec:
    // chạy cả X + x11vnc trong MỘT exec (luồng riêng), test làm client RFB.
    // Khi client ngắt, x11vnc thoát và cùng exec in vị trí chuột.
    let display = format!(
        "export DISPLAY=:1; Xvfb :1 -screen 0 1280x720x24 -nolisten tcp >/tmp/xvfb.log 2>&1 & \
         sleep 1; openbox >/tmp/openbox.log 2>&1 & \
         xterm -geometry 140x45+0+0 -e sh -c 'while :; do date +%s.%N; done' >/dev/null 2>&1 & \
         sleep 1; x11vnc -display :1 -rfbport 0 -nopw -shared -connect_or_exit 10.0.0.1:{port} -o /tmp/x11vnc.log; \
         echo x11vnc_rc=$?; xdotool getmouselocation; tail -5 /tmp/x11vnc.log"
    );
    listener.set_nonblocking(false).expect("blocking");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(listener.accept());
    });
    std::thread::scope(|scope| {
        let guest = scope.spawn(|| run(&manager, sid, &display, 180));
        let accepted = rx.recv_timeout(Duration::from_secs(45));
        let Ok(Ok((stream, peer))) = accepted else {
            let (_, text) = guest.join().expect("exec thread");
            panic!("guest không nối reverse VNC trong 45 s: {text}");
        };
        eprintln!("reverse VNC từ {peer}");
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("timeout");
        let mut client = rfb::Client::handshake(stream).expect("handshake");
        assert_eq!((client.width, client.height), (1280, 720));
        client.request(false).expect("req");
        let (rects, bytes) = client.read_update().expect("full update");
        eprintln!("full update: {rects} rect, {bytes} byte");

        let start = std::time::Instant::now();
        let mut updates = 0u32;
        let mut total = 0usize;
        let mut first_ms = Vec::new();
        while start.elapsed() < Duration::from_secs(10) {
            let t = std::time::Instant::now();
            client.request(true).expect("req");
            let (_, b) = client.read_update().expect("update");
            if first_ms.len() < 5 {
                first_ms.push(t.elapsed().as_millis());
            }
            updates += 1;
            total += b;
        }
        let secs = start.elapsed().as_secs_f64();
        eprintln!(
            "stream: {updates} update / {secs:.1}s = {:.1} update/s, {:.1} MiB/s, độ trễ 5 update đầu {first_ms:?} ms",
            f64::from(updates) / secs,
            total as f64 / secs / 1_048_576.0
        );
        assert!(f64::from(updates) / secs >= 5.0, "stream quá chậm");

        client.pointer(321, 123, 0).expect("pointer");
        std::thread::sleep(Duration::from_millis(800));
        drop(client);
        let (code, text) = guest.join().expect("exec thread");
        assert_eq!(code, Some(0), "{text}");
        assert!(
            text.contains("x:321 y:123"),
            "chuột không tới guest: {text}"
        );
    });
}

/// Đo commit (private) của OpenVMM lúc boot theo capacity: vùng mở rộng chưa
/// cắm không được tính vào commit charge của host.
#[test]
#[ignore = "PoC WHP thật: cần gói runtime openvmm fork"]
fn poc_ram_boot_commit_by_capacity() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_RAM_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-ram".to_string()),
    );
    let mut rows = Vec::new();
    for (i, capacity) in [None, Some(4096u64), Some(8192)].into_iter().enumerate() {
        let data_root =
            std::env::temp_dir().join(format!("windagent-vm-commit-{}-{i}", std::process::id()));
        let root = VmRoot::with_runtime_root(data_root, pkg.clone());
        let manager = VmManager::new(root.clone());
        if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
            eprintln!("bỏ qua: {reason}");
            return;
        }
        let sid = format!("g6commit{i}");
        let _guard = Guard {
            root: root.clone(),
            sid: sid.clone(),
        };
        let paths = manager.paths(&sid).expect("paths");
        paths.create_dirs().expect("dirs");
        let spec = VmSpec {
            processors: 2,
            memory_mib: 2048,
            memory_capacity_mib: capacity,
            ..VmSpec::default()
        };
        let status = manager
            .ensure_vm(&sid, &spec, &[ShareSpec::new(paths.work_dir(), "/work")])
            .expect("ensure_vm");
        std::thread::sleep(Duration::from_secs(2));
        let (ws, private) = host_mem_mib(status.pid.expect("pid"));
        let plugged = capacity.map(|_| {
            manager
                .set_plugged_memory(&sid, 1024 << 20, Duration::from_secs(20))
                .expect("plug");
            std::thread::sleep(Duration::from_secs(1));
            host_mem_mib(status.pid.expect("pid")).1
        });
        rows.push(format!(
            "capacity={capacity:?}: working set {ws:.0} MiB, private {private:.0} MiB, private sau khi cắm 1 GiB {plugged:?}"
        ));
    }
    for row in &rows {
        eprintln!("{row}");
    }
}

/// Fork nvx (W8+W9+root) trên gói `WINDAGENT_VM_G6_PKG`: scratch tự nới lúc
/// boot, RAM tăng khi đang chạy cho phiên KHÔNG root (host cắm + guest agent
/// nạp/online), và guest service sống qua nhiều exec rồi dừng được.
#[test]
#[ignore = "PoC WHP thật: cần gói runtime pkg-g6 (openvmm fork + initramfs fork)"]
fn poc_g6_scratch_memory_service_nonroot() {
    let pkg = PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g6".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!("windagent-vm-g6-{}", std::process::id()));
    let root = VmRoot::with_runtime_root(data_root, pkg);
    let manager = VmManager::new(root.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = manager.probe() {
        eprintln!("bỏ qua: {reason}");
        return;
    }
    let sid = "g6fork";
    let _guard = Guard {
        root: root.clone(),
        sid: sid.to_string(),
    };
    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("dirs");
    let spec = VmSpec {
        processors: 4,
        memory_mib: 2048,
        memory_capacity_mib: Some(4096),
        scratch_gib: 4,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let started = std::time::Instant::now();
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!("boot: {:?}", started.elapsed());
    let pid = status.pid.expect("pid");

    // Scratch: / phải ~4 GiB ngay sau boot.
    let (code, text) = run(&manager, sid, "id -u; df -m / | tail -1", 60);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.starts_with('0'), "phải là workload thường: {text}");
    let root_mib: u64 = text
        .lines()
        .last()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(root_mib > 3000, "scratch chưa được nới: {text}");

    // RAM 2 GiB -> 3 GiB -> 3.5 GiB khi đang chạy, phiên không root.
    for total in [3072u64, 3584] {
        let t = std::time::Instant::now();
        let st = manager
            .set_memory(sid, total, Duration::from_secs(60))
            .expect("set_memory");
        eprintln!("set_memory {total} MiB: {st:?} trong {:?}", t.elapsed());
        let (_, text) = run(&manager, sid, "grep MemTotal /proc/meminfo", 60);
        let kib: u64 = text
            .split_whitespace()
            .nth(1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        assert!(
            kib > (total - 200) * 1024,
            "MemTotal {kib} kB chưa tới ~{total} MiB"
        );
    }
    let res = manager
        .set_resources(sid, None, Duration::from_secs(30))
        .expect("read");
    eprintln!("resources: {res:?}");
    // Giảm RAM: kernel chưa có MEMORY_HOTREMOVE -> lỗi rõ ràng, host không rút.
    let shrink = manager.set_memory(sid, 3072, Duration::from_secs(60));
    eprintln!("giảm RAM -> {shrink:?}");
    let st = manager
        .query_memory(sid, Duration::from_secs(20))
        .expect("query");
    if shrink.is_err() {
        assert_eq!(st.plugged_bytes, 1536 << 20, "host rút RAM guest còn dùng");
    }
    let (ws, private) = host_mem_mib(pid);
    eprintln!("host mem: working set {ws:.0} MiB, private {private:.0} MiB");

    // Guest service: ghi nhịp vào /work, sống qua các exec, dừng được.
    manager
        .start_service(
            sid,
            "ticker",
            "i=0; while :; do i=$((i+1)); echo tick $i > /work/ticker.txt; echo log $i; sleep 0.3; done",
        )
        .expect("start_service");
    for round in 0..3 {
        let (code, text) = run(&manager, sid, "sleep 1; cat /work/ticker.txt", 60);
        assert_eq!(code, Some(0), "{text}");
        eprintln!("vòng {round}: {}", text.trim());
    }
    let tick = std::fs::read_to_string(paths.work_dir().join("ticker.txt")).unwrap_or_default();
    assert!(tick.starts_with("tick "), "service không ghi: {tick:?}");
    let list = manager.services(sid).expect("services");
    eprintln!("services: {list:?}");
    assert!(list.iter().any(|s| s.name == "ticker" && s.running));
    let log = manager.service_log(sid, "ticker", 200).expect("log");
    eprintln!("log: {:?}", String::from_utf8_lossy(&log));
    assert!(String::from_utf8_lossy(&log).contains("log "));
    manager.stop_service(sid, "ticker").expect("stop");
    let list = manager.services(sid).expect("services");
    eprintln!("sau stop: {list:?}");
    assert!(!list.iter().any(|s| s.name == "ticker" && s.running));
    // Wrapper PID 1 phải nhận SIGTERM và thoát 143, không bị SIGKILL (9)
    // sau thời gian chờ hay tự sập (11) vì trap lồng nhau.
    let ticker = list.iter().find(|s| s.name == "ticker").expect("ticker");
    assert!(
        ticker.exit_code == Some(143) || ticker.signal == Some(15),
        "dịch vụ phải dừng bằng SIGTERM: {ticker:?}"
    );
}
