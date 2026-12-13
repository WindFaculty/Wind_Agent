//! Bố cục thư mục dữ liệu máy ảo (ADR-G6-001): mọi thứ của một phiên nằm
//! trọn trong `<data_root>/sessions/<session_id>/` để xóa từng phiên dễ dàng
//! và không bao giờ chia sẻ ra ngoài.
//!
//! ```text
//! <data_root>/
//!   runtime/                 gói nvx đã ghim (bin/, guest/, SHA256SUMS)
//!   sessions/<id>/
//!     work/                  thư mục chia sẻ duy nhất ↔ guest /work
//!     scratch.img            ext4 thưa của phiên (mã làm việc nằm trên này qua /tmp/work)
//!     vm/                    VmDir của nvx (OpenVMM tự quản)
//!     saved-vm.json          capability điều khiển (bọc DPAPI nếu khả dụng)
//!     vm.json                bản ghi cấu hình phiên (spec đã áp dụng)
//! ```

use std::path::{Path, PathBuf};

use crate::error::{VmError, VmResult};

/// Revision nvx đã ghim trong `Cargo.toml` của crate này; gói runtime phải
/// khớp revision này (kiểm tra qua SHA256SUMS của gói).
pub const NVX_PINNED_REV: &str = "e4854584a9a4";

/// Tên thư mục gói nvx đã ghim dưới `<data_root>/runtime/`.
pub const NVX_PACKAGE_DIRNAME: &str = "nvx-v0.1.0-dev.e4854584a9a4";

/// Gốc dữ liệu máy ảo + vị trí gói nvx đã ghim.
#[derive(Debug, Clone)]
pub struct VmRoot {
    /// Thư mục chứa `sessions/` và `runtime/` (mặc định do cấu hình/host quyết).
    pub data_root: PathBuf,
    /// Thư mục gói nvx (chứa `bin/openvmm.exe`, `guest/vmlinux`, `SHA256SUMS`).
    pub runtime_root: PathBuf,
}

impl VmRoot {
    /// Tìm thư mục gói nvx thật trong `<data_root>/runtime/`: bản phát hành
    /// đã ghim nằm trong thư mục con `nvx-0.1.0-windows-whp/` của thư mục
    /// theo tag, một số cách đóng gói khác đặt tệp trực tiếp. Chọn ứng cử
    /// đầu tiên có `bin/openvmm.exe`; không có thì trả ứng cử đầu (để thông
    /// báo lỗi chỉ đúng chỗ người dùng cần kiểm tra).
    #[must_use]
    pub fn resolve_package_root(data_root: &Path) -> PathBuf {
        let base = data_root.join("runtime");
        let candidates = [
            base.join(NVX_PACKAGE_DIRNAME).join("nvx-0.1.0-windows-whp"),
            base.join("nvx-0.1.0-windows-whp"),
            base.join(NVX_PACKAGE_DIRNAME),
        ];
        for cand in &candidates {
            if cand.join("bin/openvmm.exe").is_file() {
                return cand.clone();
            }
        }
        candidates[0].clone()
    }

    #[must_use]
    pub fn new(data_root: PathBuf) -> Self {
        let runtime_root = Self::resolve_package_root(&data_root);
        Self {
            data_root,
            runtime_root,
        }
    }

    #[must_use]
    pub fn with_runtime_root(data_root: PathBuf, runtime_root: PathBuf) -> Self {
        Self {
            data_root,
            runtime_root,
        }
    }

    /// Môi trường ghi đè: `WINDAGENT_VM_DATA_ROOT`, `WINDAGENT_NVX_RUNTIME_ROOT`.
    /// Trả `None` nếu cả hai cùng vắng (host sẽ dùng mặc định trong profile).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let data = std::env::var_os("WINDAGENT_VM_DATA_ROOT").map(PathBuf::from);
        let runtime = std::env::var_os("WINDAGENT_NVX_RUNTIME_ROOT").map(PathBuf::from);
        match (data, runtime) {
            (Some(d), Some(r)) => Some(Self::with_runtime_root(d, r)),
            (Some(d), None) => Some(Self::new(d)),
            (None, Some(r)) => Some(Self {
                data_root: PathBuf::from("vm-data"),
                runtime_root: r,
            }),
            (None, None) => None,
        }
    }

    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.data_root.join("sessions")
    }

    pub fn session_paths(&self, session_id: &str) -> VmResult<SessionPaths> {
        SessionPaths::new(self.clone(), session_id)
    }

    /// Gói nvx có sẵn sàng trên đĩa không (kiểm tra tệp tối thiểu).
    #[must_use]
    pub fn package_present(&self) -> bool {
        self.runtime_root.join("bin/openvmm.exe").is_file()
            && self.runtime_root.join("guest/vmlinux").is_file()
            && self.runtime_root.join("SHA256SUMS").is_file()
    }
}

/// Đường dẫn của một phiên máy ảo. `session_id` được kiểm tra chặt để không
/// bao giờ thoát khỏi thư mục `sessions/` (chống `..`, `/`, ký tự lạ).
#[derive(Debug, Clone)]
pub struct SessionPaths {
    root: VmRoot,
    session_id: String,
}

impl SessionPaths {
    pub fn new(root: VmRoot, session_id: &str) -> VmResult<Self> {
        if !valid_session_id(session_id) {
            return Err(VmError::invalid(format!(
                "mã phiên không hợp lệ: {session_id:?} (chỉ chữ, số, '-' và '_', không chứa '..')"
            )));
        }
        Ok(Self {
            root,
            session_id: session_id.to_string(),
        })
    }

    #[must_use]
    pub fn root(&self) -> &VmRoot {
        &self.root
    }

    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub fn dir(&self) -> PathBuf {
        self.root.sessions_dir().join(&self.session_id)
    }

    /// Thư mục chia sẻ duy nhất ↔ guest `/work`.
    #[must_use]
    pub fn work_dir(&self) -> PathBuf {
        self.dir().join("work")
    }

    #[must_use]
    pub fn scratch_img(&self) -> PathBuf {
        self.dir().join("scratch.img")
    }

    #[must_use]
    pub fn vm_dir(&self) -> PathBuf {
        self.dir().join("vm")
    }

    #[must_use]
    pub fn saved_vm_json(&self) -> PathBuf {
        self.dir().join("saved-vm.json")
    }

    /// Bản ghi cấu hình đã áp dụng cho phiên (JSON, không chứa bí mật).
    #[must_use]
    pub fn vm_json(&self) -> PathBuf {
        self.dir().join("vm.json")
    }

    /// Manifest cơ sở đồng bộ phía host (ngoài thư mục chia sẻ `work\`).
    #[must_use]
    pub fn host_manifest_json(&self) -> PathBuf {
        self.dir().join("host-manifest.json")
    }

    #[must_use]
    pub fn exists(&self) -> bool {
        self.dir().is_dir()
    }

    /// Tạo cây thư mục phiên với thư mục riêng tư (chỉ chủ sở hữu) để
    /// `saved-vm.json` thừa hưởng ACL khi bọc DPAPI không khả dụng.
    pub fn create_dirs(&self) -> VmResult<()> {
        std::fs::create_dir_all(self.root.sessions_dir())?;
        nvx::host::vm::create_private_dir(&self.dir())?;
        std::fs::create_dir_all(self.work_dir())?;
        Ok(())
    }

    /// Kiểm tra đường dẫn nằm trong thư mục phiên này (dùng trước khi xóa).
    #[must_use]
    pub fn contains(&self, candidate: &Path) -> bool {
        let base = self.dir();
        candidate.starts_with(&base)
    }
}

/// Mã phiên chỉ gồm ký tự an toàn cho tên thư mục.
#[must_use]
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Đặt tên phiên theo UUId của protocol (dấu `-` được giữ nguyên).
#[must_use]
pub fn session_dirname(session_id: &str) -> String {
    session_id.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_chap_nhan_ky_tu_an_toan() {
        assert!(valid_session_id("0f8fad5b-d9cb--design"));
        assert!(valid_session_id("abc_123"));
        assert!(!valid_session_id(""));
        assert!(!valid_session_id(".."));
        assert!(!valid_session_id("../etc"));
        assert!(!valid_session_id("a/b"));
        assert!(!valid_session_id("a\\b"));
        assert!(!valid_session_id("a:b"));
    }

    #[test]
    fn session_paths_nam_trong_data_root() {
        let root = VmRoot::new(PathBuf::from(r"D:\Root_Agent"));
        let paths = root.session_paths("s-1").expect("valid");
        assert_eq!(
            paths.work_dir(),
            PathBuf::from(r"D:\Root_Agent\sessions\s-1\work")
        );
        assert!(root.session_paths("../x").is_err());
    }
}
