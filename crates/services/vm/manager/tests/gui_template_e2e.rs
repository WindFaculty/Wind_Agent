//! E2E thật trên WHP cho template scratch GUI (G6 agent-vm): build template
//! từ tarball cua-driver (apt cài Xvfb/openbox/D-Bus/AT-SPI + cua-driver trong
//! máy ảo tạm), rồi boot một phiên `gui: true` từ bản sao thưa của template và
//! kiểm công cụ GUI trong guest.
//!
//! Chạy bằng:
//! `WINDAGENT_CUA_DRIVER_TARBALL=<đường dẫn cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz> cargo test -p windagent-vm --test gui_template_e2e -- --ignored --nocapture`
//! (đặt `WINDAGENT_VM_G6_PKG` để ghi đè gói runtime khớp fork nvx, mặc định
//! `D:\data\agent-research\runtime-test\pkg-g6`; nên đặt `TMP=TEMP=D:\wt`).
//! Gốc dữ liệu luôn là thư mục tạm mới.
//! Cần Hypervisor Platform + gói nvx đã ghim trên máy thật.

use std::path::Path;
use std::time::Duration;

use windagent_vm::build_template;
use windagent_vm::gui_template::{
    CUA_DRIVER_VERSION, TEMPLATE_VERSION, template_path, template_ready,
};
use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec};

/// RAII dọn dẹp: kill/xóa phiên và gốc dữ liệu tạm kể cả khi test panic.
struct CleanupGuard {
    root: VmRoot,
    sid: String,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let manager = VmManager::new(self.root.clone());
        let _ = manager.kill(&self.sid);
        let _ = manager.delete(&self.sid, true);
        // Giữ data_root khi test hỏng để đọc log build trong templates/.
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

#[cfg(windows)]
fn disk_size(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut high = 0u32;
    // SAFETY: đường dẫn wide sống trong lời gọi; `high` là con trỏ hợp lệ.
    let low = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(wide.as_ptr(), &mut high)
    };
    if low == u32::MAX {
        eprintln!(
            "GetCompressedFileSizeW lỗi ({}) — in kích thước logic thay thế",
            std::io::Error::last_os_error()
        );
        return std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    }
    ((high as u64) << 32) | low as u64
}

#[cfg(not(windows))]
fn disk_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

#[test]
#[ignore = "e2e WHP thật: cần Hypervisor Platform + gói nvx + tarball cua-driver — chạy với --ignored"]
fn build_template_roi_boot_phien_gui_kiem_cong_cu() {
    let tarball = std::env::var("WINDAGENT_CUA_DRIVER_TARBALL")
        .expect("đặt WINDAGENT_CUA_DRIVER_TARBALL tới tệp cua-driver-*.tar.gz");
    let tarball = std::path::PathBuf::from(tarball);
    assert!(
        tarball.is_file(),
        "không thấy tarball cua-driver: {}",
        tarball.display()
    );
    // Gói runtime khớp fork nvx (agent guest mới + initramfs root), như các test G6 khác.
    let runtime_root = std::path::PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g6".to_string()),
    );
    let data_root = std::env::temp_dir().join(format!(
        "windagent-gui-template-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let root = VmRoot::with_runtime_root(data_root, runtime_root);
    eprintln!(
        "gui-template e2e: data_root={}, runtime_root={}",
        root.data_root.display(),
        root.runtime_root.display()
    );
    let manager = VmManager::new(root.clone());
    match manager.probe() {
        windagent_vm::runtime::ProbeResult::Available => {}
        windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
            eprintln!("bỏ qua e2e WHP: {reason}");
            return;
        }
    }
    let sid = "g6gui";
    let _guard = CleanupGuard {
        root: root.clone(),
        sid: sid.to_string(),
    };

    let manifest = build_template(&manager, &tarball, &|message| {
        eprintln!("[build] {message}");
    })
    .expect("build template GUI");
    assert_eq!(manifest.version, TEMPLATE_VERSION);
    assert!(template_ready(&root), "template phải sẵn sàng sau build");
    let path = template_path(&root);
    let logical = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    let on_disk = disk_size(&path);
    eprintln!(
        "template: logical={logical} byte, on_disk={on_disk} byte (manifest size_bytes={})",
        manifest.size_bytes
    );
    assert_eq!(logical, manifest.size_bytes);
    assert!(on_disk < logical, "template phải là tệp thưa trên đĩa");

    let paths = manager.paths(sid).expect("paths");
    paths.create_dirs().expect("session dirs");
    let spec = VmSpec {
        gui: true,
        scratch_gib: 16,
        ..VmSpec::default()
    };
    let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
    let status = manager.ensure_vm(sid, &spec, &shares).expect("ensure_vm");
    eprintln!("boot phiên gui: state={}", status.state.as_str());
    assert_eq!(status.state.as_str(), "running");

    let script = r#"set -e
for c in Xvfb openbox x11vnc dbus-launch zenity cua-driver; do
  command -v "$c" >/dev/null || { echo "thiếu $c"; exit 1; }
done
echo "CUA_VERSION=$(cua-driver --version)"
cat /etc/windagent-gui-template
"#;
    let out = manager
        .exec(sid, script, "/", Duration::from_secs(120), &|| false)
        .expect("exec kiểm công cụ GUI");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    eprintln!("exec kiểm GUI exit={:?} out={text:?}", out.exit_code);
    assert_eq!(out.exit_code, Some(0), "{text}");
    let version_line = text
        .lines()
        .find(|l| l.starts_with("CUA_VERSION="))
        .unwrap_or_default();
    assert!(
        version_line.contains(CUA_DRIVER_VERSION),
        "cua-driver --version phải chứa {CUA_DRIVER_VERSION}: {text}"
    );
    assert!(
        text.contains(TEMPLATE_VERSION),
        "/etc/windagent-gui-template phải chứa {TEMPLATE_VERSION}: {text}"
    );

    let stopped = manager.stop(sid, Duration::from_secs(120)).expect("stop");
    eprintln!("sau stop: state={}", stopped.state.as_str());
    manager.delete(sid, true).expect("delete phiên gui");
    eprintln!("GUI_TEMPLATE_E2E_OK");
}
