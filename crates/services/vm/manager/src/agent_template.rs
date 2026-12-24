//! Template nền "agent base" (G7, ADR-G7-004): ảnh scratch ext4 đã cài sẵn
//! công cụ nền (git, build-essential, python3, ripgrep, curl, ca-certificates,
//! pkg-config), rustup stable (minimal), Node LTS và Bun để mọi phiên agent
//! dùng chung mà không phải cài lại.
//!
//! Cùng cách làm với [`crate::gui_template`]: boot một VM tạm (root), chạy
//! script cài đặt, dừng êm rồi sao chép thưa `scratch.img` thành template
//! kèm manifest JSON (phiên bản, sha256 kịch bản, ngày, kích thước).
//! Build là thao tác tường minh (`agent_vm/build_template`), không bao giờ
//! tự chạy khi boot.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{VmError, VmResult};
use crate::export::ShareSpec;
use crate::manager::VmManager;
use crate::paths::VmRoot;
use crate::saved::GUEST_WORK_TARGET;
use crate::spec::{VmNetworkPreset, VmSpec};

/// Phiên bản template nền agent; đổi khi danh sách gói/kịch bản build đổi.
pub const TEMPLATE_VERSION: &str = "agent-1";
/// Danh sách gói cài trong template (một chỗ để test và khi đổi phiên bản).
pub const AGENT_PACKAGES: &[&str] = &[
    "git",
    "build-essential",
    "python3",
    "ripgrep",
    "curl",
    "ca-certificates",
    "pkg-config",
];
/// Toolchain Rust cài qua rustup (profile minimal).
pub const RUSTUP_TOOLCHAIN: &str = "stable";
/// Kênh Node cài từ NodeSource.
pub const NODE_CHANNEL: &str = "lts";

/// Bản ghi đi kèm template (`<template>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTemplateManifest {
    pub version: String,
    pub packages: Vec<String>,
    pub rustup_toolchain: String,
    pub node_channel: String,
    pub bun: bool,
    /// SHA256 của kịch bản build (dấu vân tay công thức); khác là template cũ.
    pub sha256: String,
    pub created_ms: u64,
    pub size_bytes: u64,
}

/// Thư mục chứa template (`<data_root>/templates/`, dùng chung với GUI).
#[must_use]
pub fn templates_dir(root: &VmRoot) -> PathBuf {
    crate::gui_template::templates_dir(root)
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

/// SHA256 (hex) của kịch bản build hiện tại.
#[must_use]
pub fn script_sha256() -> String {
    let digest = Sha256::digest(template_build_script().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Đọc bản ghi template nếu có, khớp phiên bản và dấu vân tay kịch bản.
#[must_use]
pub fn read_manifest(root: &VmRoot) -> Option<AgentTemplateManifest> {
    let text = std::fs::read_to_string(manifest_path(root)).ok()?;
    let manifest: AgentTemplateManifest = serde_json::from_str(&text).ok()?;
    (manifest.version == TEMPLATE_VERSION && manifest.sha256 == script_sha256()).then_some(manifest)
}

/// Template dùng được: ảnh tồn tại và bản ghi khớp phiên bản/kịch bản.
#[must_use]
pub fn template_ready(root: &VmRoot) -> bool {
    template_path(root).is_file() && read_manifest(root).is_some()
}

/// Template để boot AgentVm (chỉ khi đã sẵn sàng).
#[must_use]
pub fn template_for(root: &VmRoot) -> Option<PathBuf> {
    template_ready(root).then(|| template_path(root))
}

/// Script POSIX sh thuần chạy trong máy ảo tạm để cài toolchain nền.
/// In các mốc `@@progress <chữ>` để host chuyển cho callback tiến độ.
#[must_use]
pub fn template_build_script() -> String {
    let packages = AGENT_PACKAGES.join(" ");
    format!(
        r#"set -eu
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export DEBIAN_FRONTEND=noninteractive
echo '@@progress cập nhật danh sách gói hệ thống'
apt-get -o APT::Sandbox::User=root update
echo '@@progress cài gói công cụ nền'
apt-get -o APT::Sandbox::User=root install -y --no-install-recommends {packages}
echo '@@progress cài rustup stable (minimal)'
export CARGO_HOME=/usr/local/cargo RUSTUP_HOME=/usr/local/rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain {RUSTUP_TOOLCHAIN} --no-modify-path
for tool in cargo rustc rustdoc rustup; do
  printf '#!/bin/sh\nexport CARGO_HOME=/usr/local/cargo RUSTUP_HOME=/usr/local/rustup\nexec /usr/local/cargo/bin/%s "$@"\n' "$tool" > "/usr/local/bin/$tool"
  chmod 755 "/usr/local/bin/$tool"
done
echo '@@progress cài Node LTS'
curl -fsSL https://deb.nodesource.com/setup_{NODE_CHANNEL}.x | bash -
apt-get -o APT::Sandbox::User=root install -y --no-install-recommends nodejs
echo '@@progress cài Bun'
export BUN_INSTALL=/usr/local/bun
curl -fsSL https://bun.sh/install | bash
ln -sf /usr/local/bun/bin/bun /usr/local/bin/bun
echo '@@progress ghi cấu hình môi trường'
cat > /etc/profile.d/windagent-agent.sh <<'EOF'
export CARGO_HOME=/usr/local/cargo
export RUSTUP_HOME=/usr/local/rustup
export BUN_INSTALL=/usr/local/bun
export PATH=/usr/local/bin:$PATH
EOF
git --version
rustc --version
cargo --version
node --version
bun --version
printf '%s\n' '{TEMPLATE_VERSION}' > /etc/windagent-agent-template
echo '@@progress dọn dẹp'
apt-get clean
rm -rf /var/lib/apt/lists/*
sync
echo '@@progress hoàn tất'
"#
    )
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn temp_session_id() -> String {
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
    format!("agtpl-{hex}")
}

/// Dọn phiên tạm kể cả khi build lỗi giữa chừng.
struct TempSessionGuard<'a> {
    manager: &'a VmManager,
    session_id: String,
}

impl Drop for TempSessionGuard<'_> {
    fn drop(&mut self) {
        let _ = self.manager.delete(&self.session_id, true);
    }
}

/// Build template nền agent một lần: boot phiên tạm (root, 16 GiB scratch),
/// cài công cụ + toolchain, dừng êm rồi sao chép thưa `scratch.img` thành
/// template kèm manifest. Blocking — runtime-host gọi qua `spawn_blocking`.
pub fn build_template(
    manager: &VmManager,
    progress: &dyn Fn(&str),
) -> VmResult<AgentTemplateManifest> {
    let root = manager.root().clone();
    // Phiên tạm luôn nằm dưới `sessions/` (G6), không phải `vms/`.
    let manager = &VmManager::new(root.clone());
    let dir = templates_dir(&root);
    std::fs::create_dir_all(&dir)?;
    let log_path = dir.join(format!("build-agent-{}.log", now_epoch_ms()));
    let step = |name: &str, detail: String| VmError::Nvx {
        kind: None,
        message: format!(
            "build template nền agent lỗi ở bước {name}: {detail} (log build: {})",
            log_path.display()
        ),
    };

    let session_id = temp_session_id();
    let _guard = TempSessionGuard {
        manager,
        session_id: session_id.clone(),
    };
    progress("đang chuẩn bị máy ảo tạm");
    let paths = manager
        .paths(&session_id)
        .map_err(|e| step("tạo thư mục phiên tạm", e.to_string()))?;
    paths
        .create_dirs()
        .map_err(|e| step("tạo thư mục phiên tạm", e.to_string()))?;
    let spec = VmSpec {
        root_workload: true,
        network: VmNetworkPreset::Default,
        processors: 2,
        memory_mib: 4096,
        scratch_gib: 16,
        gui: false,
        ..VmSpec::default()
    };
    let shares = [ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
    manager
        .ensure_vm(&session_id, &spec, &shares)
        .map_err(|e| step("boot máy ảo tạm", e.to_string()))?;

    progress("đang cài công cụ nền và toolchain trong máy ảo tạm (có thể mất vài phút)");
    let outcome = manager
        .exec(
            &session_id,
            &template_build_script(),
            "/",
            std::time::Duration::from_secs(60 * 60),
            &|| false,
        )
        .map_err(|e| step("chạy script build", e.to_string()))?;
    write_build_log(&log_path, &outcome).map_err(|e| step("ghi log build", e.to_string()))?;
    for line in String::from_utf8_lossy(&outcome.stdout).lines() {
        if let Some(message) = line.trim().strip_prefix("@@progress ") {
            progress(message.trim());
        }
    }
    if outcome.timed_out || outcome.cancelled {
        return Err(step(
            "chạy script build",
            "quá thời hạn 60 phút".to_string(),
        ));
    }
    if outcome.exit_code != Some(0) {
        let stderr = String::from_utf8_lossy(&outcome.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        return Err(step(
            "chạy script build",
            format!("mã thoát {:?}: {tail}", outcome.exit_code),
        ));
    }

    progress("dừng máy ảo tạm");
    manager
        .stop(&session_id, std::time::Duration::from_secs(120))
        .map_err(|e| step("dừng máy ảo tạm", e.to_string()))?;

    progress("lưu template");
    let scratch = paths.scratch_img();
    let template = template_path(&root);
    let tmp = dir.join(format!("{TEMPLATE_VERSION}.ext4.tmp"));
    let _ = std::fs::remove_file(&tmp);
    crate::sparse::copy_sparse(&scratch, &tmp)
        .map_err(|e| step("sao chép scratch thành template", e.to_string()))?;
    let size_bytes = std::fs::metadata(&tmp)
        .map_err(|e| step("đọc kích thước template", e.to_string()))?
        .len();
    if let Err(error) = std::fs::rename(&tmp, &template) {
        let _ = std::fs::remove_file(&tmp);
        return Err(step("lưu tệp template", error.to_string()));
    }
    let manifest = AgentTemplateManifest {
        version: TEMPLATE_VERSION.to_string(),
        packages: AGENT_PACKAGES.iter().map(|p| (*p).to_string()).collect(),
        rustup_toolchain: RUSTUP_TOOLCHAIN.to_string(),
        node_channel: NODE_CHANNEL.to_string(),
        bun: true,
        sha256: script_sha256(),
        created_ms: now_epoch_ms(),
        size_bytes,
    };
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| step("ghi manifest template", e.to_string()))?;
    crate::saved::write_atomic(&manifest_path(&root), &bytes)
        .map_err(|e| step("ghi manifest template", e.to_string()))?;
    progress("xong");
    Ok(manifest)
}

fn write_build_log(path: &Path, outcome: &crate::manager::ExecOutcome) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(outcome.stdout.len() + outcome.stderr.len() + 32);
    bytes.extend_from_slice(&outcome.stdout);
    if !outcome.stderr.is_empty() {
        bytes.extend_from_slice(b"\n--- stderr ---\n");
        bytes.extend_from_slice(&outcome.stderr);
    }
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_chi_san_sang_khi_co_anh_va_manifest_dung_phien_ban_va_sha() {
        let dir = std::env::temp_dir().join(format!("wa-agtpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = VmRoot {
            data_root: dir.clone(),
            runtime_root: dir.join("runtime"),
        };
        assert!(!template_ready(&root));
        assert_eq!(template_for(&root), None);
        std::fs::create_dir_all(templates_dir(&root)).unwrap();
        std::fs::write(template_path(&root), b"x").unwrap();
        assert!(!template_ready(&root), "thiếu manifest");
        let good = AgentTemplateManifest {
            version: TEMPLATE_VERSION.to_string(),
            packages: AGENT_PACKAGES.iter().map(|p| (*p).to_string()).collect(),
            rustup_toolchain: RUSTUP_TOOLCHAIN.to_string(),
            node_channel: NODE_CHANNEL.to_string(),
            bun: true,
            sha256: script_sha256(),
            created_ms: 1,
            size_bytes: 1,
        };
        let mut stale = good.clone();
        stale.sha256 = "00".repeat(32);
        std::fs::write(manifest_path(&root), serde_json::to_string(&stale).unwrap()).unwrap();
        assert!(!template_ready(&root), "sha kịch bản khác");
        let mut wrong_version = good.clone();
        wrong_version.version = "agent-0".into();
        std::fs::write(
            manifest_path(&root),
            serde_json::to_string(&wrong_version).unwrap(),
        )
        .unwrap();
        assert!(!template_ready(&root), "sai phiên bản");
        std::fs::write(manifest_path(&root), serde_json::to_string(&good).unwrap()).unwrap();
        assert!(template_ready(&root));
        assert_eq!(template_for(&root), Some(template_path(&root)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_build_co_du_goi_toolchain_va_moc_tien_do() {
        let script = template_build_script();
        assert!(script.contains("set -eu"), "{script}");
        assert!(script.contains("export DEBIAN_FRONTEND=noninteractive"));
        assert!(script.contains("apt-get -o APT::Sandbox::User=root update"));
        for package in AGENT_PACKAGES {
            assert!(
                script.contains(package),
                "script thiếu gói {package}: {script}"
            );
        }
        assert!(
            script.contains("https://sh.rustup.rs"),
            "thiếu cài rustup: {script}"
        );
        assert!(script.contains("--profile minimal"), "{script}");
        assert!(script.contains("--default-toolchain stable"), "{script}");
        assert!(
            script.contains("deb.nodesource.com/setup_lts.x"),
            "thiếu Node LTS: {script}"
        );
        assert!(script.contains("https://bun.sh/install"), "thiếu Bun");
        assert!(script.contains(
            "apt-get -o APT::Sandbox::User=root install -y --no-install-recommends nodejs"
        ));
        assert!(script.contains("/etc/windagent-agent-template"));
        assert!(script.contains(TEMPLATE_VERSION));
        assert!(script.contains("apt-get clean"));
        assert!(script.contains("rm -rf /var/lib/apt/lists/*"));
        assert!(script.contains("@@progress "));
        assert_eq!(script_sha256().len(), 64);
    }

    #[test]
    fn ma_phien_tam_hop_le_va_ngan_gon() {
        let id = temp_session_id();
        assert!(id.starts_with("agtpl-"), "{id}");
        assert_eq!(id.len(), "agtpl-".len() + 8, "{id}");
        assert!(crate::paths::valid_session_id(&id), "{id}");
        assert_ne!(temp_session_id(), temp_session_id());
    }
}
