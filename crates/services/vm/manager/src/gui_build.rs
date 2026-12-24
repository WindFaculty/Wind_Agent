//! Build template scratch GUI (G6 agent-vm): phiên tạm cài desktop headless + cua-driver.

use std::path::Path;
use std::time::Duration;

use crate::error::{VmError, VmResult};
use crate::export::ShareSpec;
use crate::gui_template::{
    CUA_DRIVER_ASSET, CUA_DRIVER_SHA256, CUA_DRIVER_VERSION, GuiTemplateManifest, TEMPLATE_VERSION,
    manifest_path, now_epoch_ms, temp_session_id, template_build_script, template_path,
    templates_dir,
};
use crate::manager::VmManager;
use crate::saved::GUEST_WORK_TARGET;
use crate::spec::{VmNetworkPreset, VmSpec};

/// Dọn phiên tạm kể cả khi build lỗi giữa chừng: kill VM còn chạy và xóa
/// thư mục phiên (không bao giờ để lại máy ảo mồ côi).
struct TempSessionGuard<'a> {
    manager: &'a VmManager,
    session_id: String,
}

impl Drop for TempSessionGuard<'_> {
    fn drop(&mut self) {
        let _ = self.manager.delete(&self.session_id, true);
    }
}

/// Build template scratch GUI một lần: boot phiên tạm (root, 16 GiB scratch),
/// cài desktop headless + `cua-driver` từ `tarball`, dừng êm rồi sao chép
/// thưa `scratch.img` thành template kèm manifest. Blocking — runtime-host
/// gọi qua `spawn_blocking`.
pub fn build_template(
    manager: &VmManager,
    tarball: &Path,
    progress: &dyn Fn(&str),
) -> VmResult<GuiTemplateManifest> {
    let root = manager.root().clone();
    let dir = templates_dir(&root);
    std::fs::create_dir_all(&dir)?;
    let log_path = dir.join(format!("build-{}.log", now_epoch_ms()));
    let step = |name: &str, detail: String| VmError::Nvx {
        kind: None,
        message: format!(
            "build template GUI lỗi ở bước {name}: {detail} (log build: {})",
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
    let cache_dir = paths.work_dir().join(".windagent").join("cache");
    std::fs::create_dir_all(&cache_dir)
        .map_err(|e| step("chép tarball cua-driver vào work", e.to_string()))?;
    std::fs::copy(tarball, cache_dir.join(CUA_DRIVER_ASSET))
        .map_err(|e| step("chép tarball cua-driver vào work", e.to_string()))?;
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

    progress("đang cài gói và cua-driver trong máy ảo tạm (có thể mất vài phút)");
    let outcome = manager
        .exec(
            &session_id,
            &template_build_script(),
            "/",
            Duration::from_secs(30 * 60),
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
            "quá thời hạn 30 phút".to_string(),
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
        .stop(&session_id, Duration::from_secs(120))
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
    let manifest = GuiTemplateManifest {
        version: TEMPLATE_VERSION.to_string(),
        cua_driver_version: CUA_DRIVER_VERSION.to_string(),
        cua_driver_sha256: CUA_DRIVER_SHA256.to_string(),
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
