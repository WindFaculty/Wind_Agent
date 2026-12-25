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
use crate::shipped::ShippedPackage;

/// Revision nvx đã ghim trong `Cargo.toml` của crate này; gói runtime phải
/// khớp revision này (kiểm tra qua SHA256SUMS của gói).
pub const NVX_PINNED_REV: &str = "e4854584a9a4";

/// Tên thư mục gói nvx đã ghim dưới `<data_root>/runtime/`.
pub const NVX_PACKAGE_DIRNAME: &str = "nvx-v0.1.0-dev.e4854584a9a4";

/// PATH cho mọi lệnh exec trong guest (chuẩn Debian, có `/usr/local/bin`).
pub const GUEST_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Tệp đĩa của một phiên G6 (mỗi phiên một VM).
pub const SESSION_DISK_FILE: &str = "scratch.img";
/// Tệp đĩa cố định của máy ảo dùng chung (ADR-G7-004): `vms/<vm>/disk.img`.
pub const AGENT_VM_DISK_FILE: &str = "disk.img";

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

    /// Thứ tự: thư mục người dùng đặt, biến môi trường (xem [`Self::from_env`]),
    /// rồi `<profile>/vm-data`. Không có gói tường minh thì dùng gói đi kèm ứng
    /// dụng; bản phát triển không có gói đó nên tìm trong thư mục dữ liệu, kể cả
    /// thư mục con theo tag của bản phát hành đã ghim.
    #[must_use]
    pub fn choose(data: Option<PathBuf>, runtime: Option<PathBuf>, profile_root: &Path) -> Self {
        let env = Self::from_env();
        let data = data
            .or_else(|| env.as_ref().map(|root| root.data_root.clone()))
            .unwrap_or_else(|| profile_root.join("vm-data"));
        let shipped = || Some(ShippedPackage::of_this_program()?.home(&data));
        match runtime
            .or_else(|| env.map(|root| root.runtime_root))
            .or_else(shipped)
        {
            Some(runtime) => Self::with_runtime_root(data, runtime),
            None => Self::new(data),
        }
    }

    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.data_root.join("sessions")
    }

    /// Thư mục dữ liệu các máy ảo dùng chung (ADR-G7-004): `vms/<tên>/`.
    #[must_use]
    pub fn vms_dir(&self) -> PathBuf {
        self.data_root.join("vms")
    }

    pub fn session_paths(&self, session_id: &str) -> VmResult<SessionPaths> {
        SessionPaths::new(self.clone(), session_id)
    }

    /// Đường dẫn máy ảo dùng chung tên `name` (`vms/<name>/`), cùng bố cục
    /// thư mục với một phiên (`scratch.img`, `vm/`, `saved-vm.json`, ...).
    pub fn agent_vm_paths(&self, name: &str) -> VmResult<SessionPaths> {
        SessionPaths::with_base(
            self.clone(),
            self.vms_dir(),
            name,
            "tên máy ảo",
            AGENT_VM_DISK_FILE,
        )
    }

    /// Máy này có gói nvx không: đã ở trên đĩa, hoặc đi kèm ứng dụng và sẽ được
    /// chép ra ở lần khởi động máy ảo đầu tiên.
    #[must_use]
    pub fn package_present(&self) -> bool {
        self.on_disk() || self.shipped().is_some()
    }

    /// Gói đi kèm ứng dụng, nếu gốc này dùng gói đó.
    fn shipped(&self) -> Option<&'static ShippedPackage> {
        ShippedPackage::behind(&self.data_root, &self.runtime_root)
    }

    /// Chép gói đi kèm ứng dụng ra đĩa khi chưa có bản chép.
    pub fn prepare_package(&self) -> VmResult<()> {
        self.shipped()
            .map_or(Ok(()), |package| package.copy_to(&self.runtime_root))
    }

    /// Một tệp của gói; chưa có bản chép thì chỉ vào tệp trong thư mục cài.
    #[must_use]
    pub fn package_file(&self, name: &str) -> PathBuf {
        let copy = self.runtime_root.join(name);
        match self.shipped() {
            Some(package) if !copy.is_file() => package.file(name),
            _ => copy,
        }
    }

    /// Gói nvx có sẵn sàng trên đĩa không (kiểm tra tệp tối thiểu).
    #[must_use]
    fn on_disk(&self) -> bool {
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
    /// Thư mục cha chứa `<session_id>/` (`sessions/` hoặc `vms/`).
    base: PathBuf,
    session_id: String,
    /// Tên tệp đĩa trong thư mục này: `scratch.img` (G6) hoặc `disk.img` (G7).
    disk_file: &'static str,
}

impl SessionPaths {
    pub fn new(root: VmRoot, session_id: &str) -> VmResult<Self> {
        let base = root.sessions_dir();
        Self::with_base(root, base, session_id, "mã phiên", SESSION_DISK_FILE)
    }

    /// Dựng đường dẫn dưới một thư mục cha bất kỳ (dùng cho `vms/<tên>/`).
    pub fn with_base(
        root: VmRoot,
        base: PathBuf,
        session_id: &str,
        kind: &'static str,
        disk_file: &'static str,
    ) -> VmResult<Self> {
        if !valid_session_id(session_id) {
            return Err(VmError::invalid(format!(
                "{kind} không hợp lệ: {session_id:?} (chỉ chữ, số, '-' và '_', không chứa '..')"
            )));
        }
        Ok(Self {
            root,
            base,
            session_id: session_id.to_string(),
            disk_file,
        })
    }

    #[must_use]
    pub fn root(&self) -> &VmRoot {
        &self.root
    }

    /// Thư mục cha chứa thư mục của máy/phiên này.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base
    }

    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub fn dir(&self) -> PathBuf {
        self.base.join(&self.session_id)
    }

    /// Thư mục chia sẻ duy nhất ↔ guest `/work`.
    #[must_use]
    pub fn work_dir(&self) -> PathBuf {
        self.dir().join("work")
    }

    /// Tệp đĩa của phiên/máy ảo (`scratch.img` với phiên G6, `disk.img` với
    /// máy ảo dùng chung G7).
    #[must_use]
    pub fn scratch_img(&self) -> PathBuf {
        self.dir().join(self.disk_file)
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
        std::fs::create_dir_all(&self.base)?;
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

    #[test]
    fn agent_vm_paths_nam_trong_vms_va_chan_ten_xau() {
        let root = VmRoot::new(PathBuf::from(r"D:\Root_Agent"));
        assert_eq!(root.vms_dir(), PathBuf::from(r"D:\Root_Agent\vms"));
        let paths = root.agent_vm_paths("default").expect("valid");
        assert_eq!(paths.dir(), PathBuf::from(r"D:\Root_Agent\vms\default"));
        assert_eq!(
            paths.scratch_img(),
            PathBuf::from(r"D:\Root_Agent\vms\default\disk.img")
        );
        assert_eq!(
            paths.saved_vm_json(),
            PathBuf::from(r"D:\Root_Agent\vms\default\saved-vm.json")
        );
        assert_eq!(paths.base_dir(), root.vms_dir().as_path());
        assert!(root.agent_vm_paths("../x").is_err());
        assert!(root.agent_vm_paths("a/b").is_err());
        assert!(root.agent_vm_paths("").is_err());
    }
}
