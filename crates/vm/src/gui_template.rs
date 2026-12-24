//! Template scratch GUI (G6 agent-vm): ảnh scratch ext4 đã cài sẵn desktop
//! headless (Xvfb + openbox + D-Bus + AT-SPI + x11vnc) và `cua-driver` Linux
//! (trycua/cua, MIT) để phiên `gui` không phải apt mỗi lần.
//!
//! KHUNG CỦA LEAD (hợp đồng cố định): hằng số, đường dẫn và `template_ready`.
//! Giai đoạn P4 hiện thực phần build (`build_template` …) trong module này.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths::VmRoot;
use crate::saved::GUEST_WORK_TARGET;

/// Phiên bản cua-driver ghim cho template.
pub const CUA_DRIVER_VERSION: &str = "0.76.7";
/// Tên asset bản phát hành Linux x86_64 (binary + thư viện đi kèm).
pub const CUA_DRIVER_ASSET: &str = "cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz";
/// URL tải asset (GitHub release của trycua/cua).
pub const CUA_DRIVER_URL: &str = "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.76.7/cua-driver-rs-0.76.7-linux-x86_64-binary.tar.gz";
/// SHA256 của asset, lead đã tải và đo 2026-12-17. Sai khớp = từ chối dùng.
pub const CUA_DRIVER_SHA256: &str =
    "6a6a4a4227b36a8e3e68f1ca7baa3fec38353622ec0d8b8694fbf74a9ef922f8";
/// Phiên bản template; đổi khi danh sách gói/kịch bản build đổi.
pub const TEMPLATE_VERSION: &str = "gui-1+cua-driver-0.76.7";

/// Bản ghi đi kèm template (`<template>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiTemplateManifest {
    pub version: String,
    pub cua_driver_version: String,
    pub cua_driver_sha256: String,
    pub created_ms: u64,
    pub size_bytes: u64,
}

/// Thư mục chứa template GUI: `<data_root>/templates/`.
#[must_use]
pub fn templates_dir(root: &VmRoot) -> PathBuf {
    root.data_root.join("templates")
}

/// Đường dẫn ảnh template của phiên bản hiện tại.
#[must_use]
pub fn template_path(root: &VmRoot) -> PathBuf {
    templates_dir(root).join(format!("{TEMPLATE_VERSION}.ext4"))
}

/// Đường dẫn bản ghi JSON của template hiện tại.
#[must_use]
pub fn manifest_path(root: &VmRoot) -> PathBuf {
    templates_dir(root).join(format!("{TEMPLATE_VERSION}.json"))
}

/// Đọc bản ghi template nếu có và khớp phiên bản hiện tại.
#[must_use]
pub fn read_manifest(root: &VmRoot) -> Option<GuiTemplateManifest> {
    let text = std::fs::read_to_string(manifest_path(root)).ok()?;
    let manifest: GuiTemplateManifest = serde_json::from_str(&text).ok()?;
    (manifest.version == TEMPLATE_VERSION).then_some(manifest)
}

/// Template dùng được: ảnh tồn tại và bản ghi khớp phiên bản.
#[must_use]
pub fn template_ready(root: &VmRoot) -> bool {
    template_path(root).is_file() && read_manifest(root).is_some()
}

/// Template cho một đặc tả: chỉ phiên `gui` và template sẵn sàng.
#[must_use]
pub fn template_for(root: &VmRoot, gui: bool) -> Option<PathBuf> {
    (gui && template_ready(root)).then(|| template_path(root))
}

/// Các gói cài trong template (giữ trong một hằng số để test và khi đổi
/// phiên bản template chỉ sửa một chỗ).
pub const GUI_PACKAGES: &[&str] = &[
    "xvfb",
    "openbox",
    "x11vnc",
    "xdotool",
    "xterm",
    "dbus",
    "dbus-x11",
    "at-spi2-core",
    "libatk-adaptor",
    "libgtk-3-0",
    "zenity",
    "x11-utils",
    "x11-xserver-utils",
    "xauth",
    "fonts-dejavu-core",
    "ca-certificates",
    "libx11-6",
    "libxext6",
    "libxtst6",
    "libxi6",
    "libxrandr2",
    "libxfixes3",
    "libxcomposite1",
    "libxdamage1",
    "libxkbcommon0",
    "libxcb1",
    "libdbus-1-3",
];

/// Script POSIX sh thuần chạy trong máy ảo tạm để cài desktop headless và
/// `cua-driver` từ tarball ở `/work/.windagent/cache/<asset>`. In các mốc
/// `@@progress <chữ>` để host chuyển cho callback tiến độ.
#[must_use]
pub fn template_build_script() -> String {
    let packages = GUI_PACKAGES.join(" ");
    let tarball = format!("{GUEST_WORK_TARGET}/.windagent/cache/{CUA_DRIVER_ASSET}");
    format!(
        r#"set -eu
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export DEBIAN_FRONTEND=noninteractive
echo '@@progress cập nhật danh sách gói hệ thống'
apt-get -o APT::Sandbox::User=root update
echo '@@progress cài gói desktop và thư viện X11'
apt-get -o APT::Sandbox::User=root install -y --no-install-recommends {packages}
echo '@@progress giải nén cua-driver'
rm -rf /opt/cua-driver
mkdir -p /opt/cua-driver
tar xzf {tarball} -C /opt/cua-driver
ln -sf /opt/cua-driver/cua-driver /usr/local/bin/cua-driver
ldd_out=$(ldd /opt/cua-driver/cua-driver 2>&1 || true)
missing=$(printf '%s\n' "$ldd_out" | awk '/not found/ {{print $1}}')
if [ -n "$missing" ]; then
  echo "@@progress thiếu thư viện: $missing"
  printf 'thiếu thư viện: %s\n' "$missing" >&2
  exit 1
fi
echo '@@progress kiểm cua-driver'
/usr/local/bin/cua-driver --version
echo '@@progress ghi cấu hình GUI'
cat > /etc/profile.d/windagent-gui.sh <<'EOF'
export DISPLAY=:1
export GTK_MODULES=gail:atk-bridge
export NO_AT_BRIDGE=0
export ACCESSIBILITY_ENABLED=1
export QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1
EOF
printf '%s\n' '{TEMPLATE_VERSION}' > /etc/windagent-gui-template
echo '@@progress dọn dẹp'
apt-get clean
rm -rf /var/lib/apt/lists/*
sync
echo '@@progress hoàn tất'
"#
    )
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn temp_session_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update(SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("guitpl-{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_chi_san_sang_khi_co_anh_va_manifest_dung_phien_ban() {
        let dir = std::env::temp_dir().join(format!("wa-guitpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = VmRoot {
            data_root: dir.clone(),
            runtime_root: dir.join("runtime"),
        };
        assert!(!template_ready(&root));
        std::fs::create_dir_all(templates_dir(&root)).unwrap();
        std::fs::write(template_path(&root), b"x").unwrap();
        assert!(!template_ready(&root), "thiếu manifest");
        let mut m = GuiTemplateManifest {
            version: "gui-0".into(),
            cua_driver_version: CUA_DRIVER_VERSION.into(),
            cua_driver_sha256: CUA_DRIVER_SHA256.into(),
            created_ms: 1,
            size_bytes: 1,
        };
        std::fs::write(manifest_path(&root), serde_json::to_string(&m).unwrap()).unwrap();
        assert!(!template_ready(&root), "sai phiên bản");
        m.version = TEMPLATE_VERSION.into();
        std::fs::write(manifest_path(&root), serde_json::to_string(&m).unwrap()).unwrap();
        assert!(template_ready(&root));
        assert_eq!(template_for(&root, false), None);
        assert_eq!(template_for(&root, true), Some(template_path(&root)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_build_co_du_goi_kiem_tra_va_moc_tien_do() {
        let script = template_build_script();
        assert!(script.contains("set -eu"), "{script}");
        assert!(
            script.contains("export DEBIAN_FRONTEND=noninteractive"),
            "{script}"
        );
        assert!(
            script.contains("apt-get -o APT::Sandbox::User=root update"),
            "{script}"
        );
        assert!(
            script
                .contains("apt-get -o APT::Sandbox::User=root install -y --no-install-recommends"),
            "{script}"
        );
        for package in [
            "xvfb",
            "openbox",
            "x11vnc",
            "xdotool",
            "xterm",
            "dbus",
            "dbus-x11",
            "at-spi2-core",
            "libatk-adaptor",
            "libgtk-3-0",
            "zenity",
            "x11-utils",
            "x11-xserver-utils",
            "xauth",
            "fonts-dejavu-core",
            "ca-certificates",
            "libx11-6",
            "libxext6",
            "libxtst6",
            "libxi6",
            "libxrandr2",
            "libxfixes3",
            "libxcomposite1",
            "libxdamage1",
            "libxkbcommon0",
            "libxcb1",
            "libdbus-1-3",
        ] {
            assert!(GUI_PACKAGES.contains(&package), "thiếu gói {package}");
            assert!(script.contains(package), "script thiếu gói {package}");
        }
        assert!(
            script.contains(&format!(
                "tar xzf /work/.windagent/cache/{CUA_DRIVER_ASSET} -C /opt/cua-driver"
            )),
            "{script}"
        );
        assert!(
            script.contains("ln -sf /opt/cua-driver/cua-driver /usr/local/bin/cua-driver"),
            "{script}"
        );
        assert!(
            script.contains("ldd /opt/cua-driver/cua-driver"),
            "{script}"
        );
        assert!(script.contains("not found"), "{script}");
        assert!(
            script.contains("/usr/local/bin/cua-driver --version"),
            "{script}"
        );
        for export in [
            "export DISPLAY=:1",
            "export GTK_MODULES=gail:atk-bridge",
            "export NO_AT_BRIDGE=0",
            "export ACCESSIBILITY_ENABLED=1",
            "export QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1",
        ] {
            assert!(script.contains(export), "thiếu {export}");
        }
        assert!(
            script.contains("/etc/profile.d/windagent-gui.sh"),
            "{script}"
        );
        assert!(script.contains("/etc/windagent-gui-template"), "{script}");
        assert!(script.contains(TEMPLATE_VERSION), "{script}");
        assert!(script.contains("apt-get clean"), "{script}");
        assert!(script.contains("rm -rf /var/lib/apt/lists/*"), "{script}");
        assert!(script.contains("sync"), "{script}");
        assert!(script.contains("@@progress "), "{script}");
    }

    #[test]
    fn ma_phien_tam_hop_le_va_ngan_gon() {
        let id = temp_session_id();
        assert!(id.starts_with("guitpl-"), "{id}");
        assert_eq!(id.len(), "guitpl-".len() + 8, "{id}");
        assert!(crate::paths::valid_session_id(&id), "{id}");
        assert_ne!(temp_session_id(), temp_session_id());
    }
}
