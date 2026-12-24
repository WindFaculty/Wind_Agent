//! E2E thật trên WHP cho guestd (G6 agent-vm): chạy binary unit-test musl của
//! `windagent-guestd` (test Linux: spawn/PTY/signal/timeout/inotify/sync_copy/
//! health) bên trong máy ảo nvx thật.
//!
//! Build binary test rồi chạy:
//! `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo test -p windagent-guestd --lib --target x86_64-unknown-linux-musl --no-run`
//! `WINDAGENT_GUESTD_TEST_BIN=<target/x86_64-unknown-linux-musl/debug/deps/windagent_guestd-*> cargo test -p windagent-vm --test guestd_linux_e2e -- --ignored --nocapture`
//! `WINDAGENT_GUEST_TEST_ARGS` thêm tham số (vd bộ lọc test) cho binary test.
//! (đặt `WINDAGENT_VM_G6_PKG` để ghi đè gói runtime, mặc định
//! `D:\data\agent-research\runtime-test\pkg-g6`; nên đặt `TMP=TEMP=D:\wt`).

use std::time::Duration;

use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

struct CleanupGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        if std::thread::panicking() {
            eprintln!(
                "giữ data_root để điều tra: {}",
                self.root.data_root.display()
            );
        } else {
            let _ = std::fs::remove_dir_all(&self.root.data_root);
        }
    }
}

#[test]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + binary test musl của guestd — chạy với --ignored"]
fn guestd_test_linux_chay_trong_may_ao_that() {
    let test_bin = std::path::PathBuf::from(
        std::env::var("WINDAGENT_GUESTD_TEST_BIN")
            .expect("đặt WINDAGENT_GUESTD_TEST_BIN tới binary unit-test musl của windagent-guestd"),
    );
    assert!(
        test_bin.is_file(),
        "không thấy binary test: {}",
        test_bin.display()
    );
    let runtime_root = std::path::PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g6".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!(
        "windagent-guestd-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, runtime_root);
    let manager = VmManager::new(root.clone());
    let sid = "guestd-e2e";
    let _guard = CleanupGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("session dirs");
    std::fs::copy(&test_bin, paths.work_dir().join("guestd-tests")).expect("chép binary test");
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let status = manager
        .ensure_vm(sid, &VmSpec::default(), &shares)
        .expect("ensure_vm");
    assert_eq!(status.state.as_str(), "running");

    // Tham số thêm cho binary test (vd bộ lọc khi chạy binary test của nvx).
    let extra = std::env::var("WINDAGENT_GUEST_TEST_ARGS").unwrap_or_default();
    let script = format!(
        "cp /work/guestd-tests /tmp/guestd-tests && chmod +x /tmp/guestd-tests \
         && cd /tmp && /tmp/guestd-tests --test-threads=1 {extra} 2>&1"
    );
    let out = manager
        .exec(sid, &script, "/", Duration::from_secs(300), &|| false)
        .expect("exec binary test guestd");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!("{text}");
    assert_eq!(out.exit_code, Some(0), "test guestd trong guest hỏng");
    assert!(text.contains("test result: ok"), "{text}");
    manager.stop(sid, Duration::from_secs(120)).expect("stop");
}
