//! E2E smoke thật trên WHP cho đợt V5 — đánh dấu `#[ignore]` vì cần
//! Hypervisor Platform + gói nvx đã ghim trên máy thật. Chạy bằng:
//! `cargo test -p windagent-vm --test vm_e2e -- --ignored --nocapture`
//! Gốc dữ liệu mặc định `D:\code_ca_nhan\Root_Agent`, ghi đè bằng biến môi
//! trường `WINDAGENT_VM_SMOKE_ROOT`.
//!
//! Kịch bản (mục 5 kế hoạch hoàn thiện G6):
//! 1. Boot VM, exec `echo hi && uname -a` trong guest.
//! 2. Host sửa tệp → hợp nhất + đồng bộ xuống guest → exec `cat` thấy bản mới (H2).
//! 3. Guest tạo tệp mới → đồng bộ về `work\` → `import_plan` thấy tệp đó.
//! 4. Dừng êm + xóa dữ liệu phiên smoke.

use std::path::{Path, PathBuf};
use std::time::Duration;

use windagent_vm::manifest::file_sig;
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("mkdir dst");
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir.strip_prefix(src).expect("rel").to_path_buf();
        let read = std::fs::read_dir(&dir).expect("readdir");
        for entry in read.flatten() {
            let path = entry.path();
            let target = dst.join(&rel).join(entry.file_name());
            let meta = std::fs::symlink_metadata(&path).expect("meta");
            if meta.is_dir() {
                std::fs::create_dir_all(&target).expect("mkdir sub");
                stack.push(path);
            } else if meta.is_file() {
                std::fs::copy(&path, &target).expect("copy file");
            }
        }
    }
}

#[test]
#[ignore = "smoke WHP thật: cần Hypervisor Platform + gói nvx — chạy với --ignored"]
fn smoke_whep_boot_exec_merge_import() {
    let data_root = std::env::var("WINDAGENT_VM_SMOKE_ROOT")
        .unwrap_or_else(|_| r"D:\code_ca_nhan\Root_Agent".to_string());
    let root = VmRoot::new(PathBuf::from(data_root));
    let manager = VmManager::new(root);
    match manager.probe() {
        windagent_vm::runtime::ProbeResult::Available => {}
        windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
            eprintln!("bỏ qua smoke WHP: {reason}");
            return;
        }
    }
    let sid = "g6smoke";
    let tmp = std::env::temp_dir().join(format!("windagent-vm-smoke-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    std::fs::write(ws.join("a.txt"), "v1-host\n").expect("write a");
    std::fs::write(ws.join("b.txt"), "b-v1\n").expect("write b");

    let paths = manager.paths(sid).expect("paths");
    let _ = manager.delete(sid, true); // dọn phiên smoke cũ nếu còn
    paths.create_dirs().expect("session dirs");
    copy_tree(&ws, &paths.work_dir());
    manager.stage_manifest(sid, &ws).expect("stage manifest");

    let spec = VmSpec::default();
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let started = std::time::Instant::now();
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!(
        "boot+ready: {:?} state={} pid={:?}",
        started.elapsed(),
        status.state.as_str(),
        status.pid
    );
    assert_eq!(status.state.as_str(), "running");

    // 1) exec cơ bản trong guest.
    let out = manager
        .exec(
            sid,
            "echo hi && uname -a",
            "/tmp/work",
            Duration::from_secs(120),
            &|| false,
        )
        .expect("exec uname");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!(
        "exec[echo hi && uname -a] exit={:?} out={text:?}",
        out.exit_code
    );
    assert_eq!(out.exit_code, Some(0));
    assert!(text.contains("hi"), "thiếu 'hi': {text}");
    assert!(text.contains("Linux"), "uname không thấy Linux: {text}");

    // 1b) T1 vòng review 3: thư mục làm việc phải nằm trên scratch, không
    // nằm trong RAM. Đo thật 2026-12-13: /tmp là overlayfs (upper = scratch
    // ext4), không phải tmpfs — assert lại để chống hồi quy nếu image đổi.
    let probe = manager
        .exec(
            sid,
            "stat -f -c '%n %T' /tmp /var/tmp; mkdir -p /tmp/work && touch /tmp/work/probe && echo TMP_OK",
            "/",
            Duration::from_secs(60),
            &|| false,
        )
        .expect("exec fstype probe");
    let probe_text = String::from_utf8_lossy(&probe.stdout).into_owned()
        + &String::from_utf8_lossy(&probe.stderr);
    eprintln!("fstype probe exit={:?} out={probe_text:?}", probe.exit_code);
    assert_eq!(probe.exit_code, Some(0), "{probe_text}");
    assert!(
        probe_text.contains("/tmp overlayfs"),
        "/tmp phải là overlayfs trên scratch (không phải tmpfs trong RAM): {probe_text}"
    );
    assert!(!probe_text.contains("tmpfs"), "/tmp là tmpfs: {probe_text}");
    assert!(probe_text.contains("TMP_OK"), "{probe_text}");

    // 2) H2: host sửa a.txt → merge + sync xuống guest → cat thấy bản mới.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(ws.join("a.txt"), "v2-host\n").expect("host sửa a");
    let report = manager.merge_host_into_work(sid, &ws).expect("merge");
    eprintln!("merge sau sửa host: {report:?}");
    assert!(report.copied_to_work.contains(&"a.txt".to_string()));
    manager.sync_work_to_guest(sid).expect("sync xuống guest");
    let cat = manager
        .exec(
            sid,
            "cat a.txt",
            "/tmp/work",
            Duration::from_secs(120),
            &|| false,
        )
        .expect("exec cat");
    let cat_text = String::from_utf8_lossy(&cat.stdout).into_owned();
    eprintln!("exec[cat a.txt] = {cat_text:?}");
    assert!(
        cat_text.contains("v2-host"),
        "guest chưa thấy bản host mới: {cat_text}"
    );

    // 3) Guest tạo tệp mới → sync về work\ → import_plan thấy to_copy.
    let made = manager
        .exec(
            sid,
            "printf 'guest-made\\n' > made-by-guest.txt",
            "/tmp/work",
            Duration::from_secs(120),
            &|| false,
        )
        .expect("exec tạo tệp");
    assert_eq!(made.exit_code, Some(0));
    manager.sync_guest_to_work(sid).expect("sync về work");
    assert!(
        paths.work_dir().join("made-by-guest.txt").is_file(),
        "work\\ chưa có made-by-guest.txt sau sync"
    );
    assert!(file_sig(&paths.work_dir().join("made-by-guest.txt")).is_some());
    let plan = manager.import_plan(sid, &ws).expect("import plan");
    eprintln!("import_plan: {plan:?}");
    assert!(
        plan.to_copy.contains(&"made-by-guest.txt".to_string()),
        "import_plan thiếu made-by-guest.txt: {plan:?}"
    );
    assert!(
        plan.conflicts.is_empty(),
        "không kỳ vọng xung đột: {plan:?}"
    );

    // 4) Dọn dẹp: dừng êm + xóa dữ liệu phiên smoke.
    let stopped = manager.stop(sid, Duration::from_secs(120)).expect("stop");
    eprintln!("sau stop: state={}", stopped.state.as_str());
    manager.delete(sid, true).expect("delete smoke session");
    assert!(!paths.dir().exists(), "thư mục phiên smoke phải bị xóa");
    let _ = std::fs::remove_dir_all(&tmp);
    eprintln!("SMOKE_WHP_OK");
}
