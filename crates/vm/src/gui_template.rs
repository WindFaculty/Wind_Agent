//! Template scratch GUI (G6 agent-vm): ảnh scratch ext4 đã cài sẵn desktop
//! headless (Xvfb + openbox + D-Bus + AT-SPI + x11vnc) và `cua-driver` Linux
//! (trycua/cua, MIT) để phiên `gui` không phải apt mỗi lần.
//!
//! KHUNG CỦA LEAD (hợp đồng cố định): hằng số, đường dẫn và `template_ready`.
//! Giai đoạn P4 hiện thực phần build (`build_template` …) trong module này.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths::VmRoot;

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
}
