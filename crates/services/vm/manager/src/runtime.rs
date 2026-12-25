//! Dựng `Runtime` của nvx từ gói đã ghim trong `Root_Agent\runtime`
//! (bin/openvmm.exe, guest/vmlinux, initramfs) và kiểm tra Hypervisor
//! Platform. Port từ `vmctl` P8/P7, có thêm đường root-workload:
//! khi `root_workload=true` và gói có `guest/initramfs-root.cpio.gz`
//! (initramfs đã vá ở POC-G6-007, đóng gói lại bởi `tools/vm-patch`),
//! boot line mang thêm token `nvx_workload_root=1` và identity `0:0`.
//! Không có initramfs đã vá thì root bị từ chối rõ ràng thay vì âm thầm
//! chạy bằng UID thường.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use nvx::host::agent::compatibility;
use nvx::host::runtime::{
    ArtifactIdentity, Hypervisor, LaunchOptions, Runtime, RuntimeIdentity, probe_hypervisor,
};
use sha2::{Digest, Sha256};

use crate::error::{VmError, VmResult};
use crate::paths::VmRoot;
use crate::spec::VmSpec;

pub const INITRAMFS_LAYERED: &str = "guest/initramfs.cpio.gz";
pub const INITRAMFS_ROOT: &str = "guest/initramfs-root.cpio.gz";
/// UUID ảnh Ubuntu erofs của gói đã ghim (xem poc/p1 RESULT.md phía chủ dự án).
pub const IMAGE_UUID: &str = "575c918c-0be0-ebce-21ca-3206680a0406";

/// Kết quả probe máy chủ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    /// WHP khả dụng và gói nvx đã ghim có mặt.
    Available,
    /// Thiếu WHP hoặc thiếu gói — kèm lý do để UI rơi về chế độ host.
    Unavailable(String),
}

impl ProbeResult {
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable(m) => Some(m),
        }
    }
}

/// Kiểm tra WHP + gói nvx (không boot máy ảo nào).
#[must_use]
pub fn probe(root: &VmRoot) -> ProbeResult {
    if !root.package_present() {
        return ProbeResult::Unavailable(format!(
            "gói nvx đã ghim không có mặt tại {} (cần bin/openvmm.exe, guest/vmlinux, SHA256SUMS)",
            root.runtime_root.display()
        ));
    }
    match probe_hypervisor(Hypervisor::Whp) {
        Ok(()) => ProbeResult::Available,
        Err(e) => ProbeResult::Unavailable(format!(
            "Hypervisor Platform (WHP) không khả dụng: {e}. Hãy bật tính năng 'Nền tảng máy ảo' trên Windows (cần quyền quản trị + khởi động lại), nếu không phiên sẽ rơi về chế độ host."
        )),
    }
}

/// Digest của `rel` trong SHA256SUMS của gói.
fn digest_from_sums(root: &Path, rel: &str) -> VmResult<String> {
    let text = std::fs::read_to_string(root.join("SHA256SUMS"))?;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if let (Some(h), Some(p)) = (it.next(), it.next())
            && p == rel
        {
            return Ok(h.to_string());
        }
    }
    Err(VmError::invalid(format!("{rel} không có trong SHA256SUMS")))
}

/// Cache digest theo tiến trình: (đường dẫn chuẩn hoá, dung lượng, thời điểm
/// sửa). `build_runtime` chạy ở mọi lần `exec` nên không đọc lại + băm lại
/// initramfs ~9 MB mỗi lần; tệp đổi nội dung (đổi dung lượng hoặc mtime) thì
/// khóa đổi và digest được tính lại.
type DigestKey = (PathBuf, u64, SystemTime);
type DigestCache = HashMap<DigestKey, String>;

static DIGESTS: OnceLock<Mutex<DigestCache>> = OnceLock::new();

fn digest_cache() -> &'static Mutex<DigestCache> {
    DIGESTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Digest tính trực tiếp từ tệp (dùng cho initramfs-root tự đóng gói lại,
/// vốn không nằm trong SHA256SUMS gốc của gói), có memo hoá theo
/// (đường dẫn, dung lượng, mtime).
fn digest_of_file(path: &Path) -> VmResult<String> {
    let metadata = std::fs::metadata(path)?;
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key = (
        canonical,
        metadata.len(),
        metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
    );
    {
        let cache = digest_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(digest) = cache.get(&key) {
            return Ok(digest.clone());
        }
    }
    let bytes = std::fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut cache = digest_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Chỉ giữ khóa mới nhất cho mỗi đường dẫn để cache không phình khi tệp
    // bị thay nhiều lần trong một tiến trình dài.
    cache.retain(|(cached_path, _, _), _| cached_path != &key.0);
    cache.insert(key, digest.clone());
    Ok(digest)
}

/// Chọn initramfs theo chế độ root. Trả (đường dẫn tương đối trong gói, dùng-đã-vá).
fn select_initramfs(root: &VmRoot, root_workload: bool) -> VmResult<&'static str> {
    if root_workload {
        if root.runtime_root.join(INITRAMFS_ROOT).is_file() {
            Ok(INITRAMFS_ROOT)
        } else {
            Err(VmError::unavailable(
                "bật root trong guest cần gói nvx biến thể có guest/initramfs-root.cpio.gz \
                 (bản vá root-workload ở tools/vm-patch). Hãy đóng gói biến thể đó hoặc tắt root cho phiên này.",
            ))
        }
    } else {
        Ok(INITRAMFS_LAYERED)
    }
}

/// Dựng `Runtime` cho cấu hình boot sắp tới. `breakaway=true` chỉ dùng cho
/// lệnh CLI kiểm thử tay (đã chứng minh ở P4); host sản phẩm không tự đặt
/// mình vào job KILL_ON_JOB_CLOSE (xem ADR-G6-001, V5 kiểm chứng Tauri).
pub fn build_runtime(root: &VmRoot, spec: &VmSpec, breakaway: bool) -> VmResult<Runtime> {
    root.prepare_package()?;
    let pkg = &root.runtime_root;
    let initramfs_rel = select_initramfs(root, spec.root_workload)?;
    let artifact = |rel: &str, from_file: bool| -> VmResult<ArtifactIdentity> {
        let hex = if from_file {
            digest_of_file(&pkg.join(rel))?
        } else {
            digest_from_sums(pkg, rel)?
        };
        ArtifactIdentity::sha256(&hex).map_err(VmError::from)
    };
    let is_root_variant = initramfs_rel == INITRAMFS_ROOT;
    Ok(Runtime {
        openvmm: pkg.join("bin/openvmm.exe"),
        kernel: pkg.join("guest/vmlinux"),
        initramfs: pkg.join(initramfs_rel),
        identity: RuntimeIdentity::new(
            artifact("bin/openvmm.exe", false)?,
            artifact("guest/vmlinux", false)?,
            artifact(initramfs_rel, is_root_variant)?,
            compatibility().map_err(VmError::from)?,
        ),
        hypervisor: Hypervisor::Whp,
        cpu_profile: None,
        windows_breakaway: breakaway,
        options: LaunchOptions::default(),
    })
}

/// Kiểm tra tương thích runtime đã lưu với runtime hiện tại (dùng trước attach).
pub fn runtime_for_spec(root: &VmRoot, spec: &VmSpec) -> VmResult<Runtime> {
    build_runtime(root, spec, false)
}

/// Boot command line cho workload. Không đặt root: dùng helper của nvx
/// (UID/GID 65534). Có root: dựng tay cùng mẫu + token đã vá nhận diện —
/// chỉ hợp lệ với initramfs đã vá (đã kiểm tra ở `build_runtime`).
pub fn boot_command_line(spec: &VmSpec, create_account: bool) -> VmResult<String> {
    if spec.root_workload {
        let mut line =
            "nvx_sandbox=1 nvx_mode=managed nvx_identity=0:0 nvx_workload_root=1".to_string();
        if create_account {
            line.push_str(" nvx_create_account=1");
        }
        Ok(line)
    } else {
        nvx::host::agent::boot_command_line(65534, 65534, create_account).map_err(VmError::from)
    }
}

/// Gói runtime biến thể root đã đóng gói sẵn chưa.
#[must_use]
pub fn root_variant_present(root: &VmRoot) -> bool {
    root.runtime_root.join(INITRAMFS_ROOT).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::VmSpec;

    #[test]
    fn boot_line_khong_root_dung_uid_thuong() {
        let line = boot_command_line(&VmSpec::default(), false).expect("line");
        assert!(line.contains("65534"), "boot line: {line}");
        assert!(!line.contains("nvx_workload_root"));
    }

    #[test]
    fn boot_line_root_co_token() {
        let spec = VmSpec {
            root_workload: true,
            ..VmSpec::default()
        };
        let line = boot_command_line(&spec, false).expect("line");
        assert!(line.contains("nvx_identity=0:0"));
        assert!(line.contains("nvx_workload_root=1"));
    }

    #[test]
    fn root_khong_co_initramfs_da_va_bi_tu_choi() {
        let root = VmRoot::new(std::env::temp_dir());
        let spec = VmSpec {
            root_workload: true,
            ..VmSpec::default()
        };
        assert!(build_runtime(&root, &spec, false).is_err());
    }

    fn temp_probe_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("wa-digest-test-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).expect("ghi tệp probe");
        path
    }

    #[test]
    fn digest_cung_tep_tra_cung_va_cache_giu_mot_muc() {
        let path = temp_probe_file("same.bin", b"noi dung thu nhat");
        let first = digest_of_file(&path).expect("digest 1");
        let second = digest_of_file(&path).expect("digest 2");
        assert_eq!(first, second);
        // Lần hai phải trúng cache: đúng một khóa cho đường dẫn này.
        let canonical = std::fs::canonicalize(&path).expect("canonical");
        let cache = digest_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = cache.keys().filter(|(p, _, _)| p == &canonical).count();
        assert_eq!(entries, 1, "cache phải giữ đúng một mục cho tệp");
        drop(cache);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn digest_doi_khi_ghi_lai_khac_dung_luong() {
        let path = temp_probe_file("changed.bin", b"abc");
        let before = digest_of_file(&path).expect("digest truoc");
        std::fs::write(&path, b"abc-def-ghi-dai-hon").expect("ghi lai");
        let after = digest_of_file(&path).expect("digest sau");
        assert_ne!(before, after);
        let _ = std::fs::remove_file(&path);
    }
}
