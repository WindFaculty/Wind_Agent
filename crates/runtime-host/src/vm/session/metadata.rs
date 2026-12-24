use super::*;

pub(super) static META_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Trạng thái bền của một phiên `VmSessionProxy`, lưu cạnh `<sid>.jsonl` để
/// host nhận biết phiên máy ảo dùng chung, gắn lại exec và bù sự kiện sau khi
/// ứng dụng khởi động lại.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmProxyMetadata {
    pub version: u32,
    pub session_id: String,
    pub vm_name: String,
    pub workspace_root: String,
    pub model_ref: ModelRef,
    pub last_acked_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    #[serde(default)]
    pub pack_manifest: PackManifest,
    #[serde(default)]
    pub closed: bool,
    /// Phiên có bật GUI (`params.vm.gui`) để gắn lại dịch vụ GUI sau khi host mở lại.
    #[serde(default)]
    pub gui_enabled: bool,
    /// Phiên của một worker: lượt chạy do bộ điều phối quyết định, thay đổi về
    /// thẳng worktree của worker.
    #[serde(default)]
    pub worker: bool,
}

/// Đường dẫn tệp metadata proxy ứng với đường dẫn event log `<sid>.jsonl`.
#[must_use]
pub fn metadata_path_for(log_path: &Path) -> PathBuf {
    let mut name = log_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session.jsonl".to_string());
    if let Some(stem) = name.strip_suffix(".jsonl") {
        name = format!("{stem}.vm_proxy.json");
    } else {
        name.push_str(".vm_proxy.json");
    }
    log_path.with_file_name(name)
}

/// Kiểm tra một phiên có tệp metadata proxy máy ảo dùng chung hay không.
#[must_use]
pub fn has_proxy_metadata(log_path: &Path) -> bool {
    metadata_path_for(log_path).is_file()
}

/// Phiên còn chạy tiếp được trong máy ảo dùng chung.
#[must_use]
pub fn lives_in_shared_vm(log_path: &Path) -> bool {
    matches!(read_proxy_metadata(log_path), Ok(Some(meta)) if !meta.closed)
}

/// Quyết định định tuyến phiên vào đường máy ảo dùng chung hay đường cũ
/// (mỗi phiên một VM): proxy đang nạp thắng, sau đó metadata bền.
pub(crate) fn resolve_shared_vm(
    proxy_vm: Option<&str>,
    metadata_vm: Option<&str>,
) -> Option<String> {
    proxy_vm.or(metadata_vm).map(str::to_string)
}

/// Tên AgentVm dùng chung của phiên (nếu phiên thuộc đường dùng chung), dò
/// proxy đang nạp trước rồi tới metadata bền cạnh event log.
pub async fn shared_vm_name(state: &crate::vm::Machines, actor: &SessionActor) -> Option<String> {
    let proxy_vm = state
        .vm_sessions
        .get(actor.session.id())
        .await
        .map(|proxy| proxy.vm_name().to_string());
    let metadata_vm = if proxy_vm.is_none() {
        read_proxy_metadata(actor.session.log_path())
            .ok()
            .flatten()
            .map(|meta| meta.vm_name)
    } else {
        None
    };
    resolve_shared_vm(proxy_vm.as_deref(), metadata_vm.as_deref())
}

/// Như [`shared_vm_name`] nhưng theo mã phiên (vd. phiên gốc sau khi đi
/// ngược chuỗi sub-agent).
pub async fn shared_vm_name_for_session(
    state: &crate::vm::Machines,
    session_id: &SessionId,
) -> Option<String> {
    if let Some(proxy) = state.vm_sessions.get(session_id).await {
        return Some(proxy.vm_name().to_string());
    }
    let actor = state.session(session_id)?;
    shared_vm_name(state, &actor).await
}

/// Đọc metadata proxy của phiên từ đĩa (nếu có).
pub fn read_proxy_metadata(log_path: &Path) -> Result<Option<VmProxyMetadata>, String> {
    let path = metadata_path_for(log_path);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("Không đọc được metadata proxy {}: {error}", path.display()))?;
    let meta = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Metadata proxy {} bị hỏng: {error}", path.display()))?;
    Ok(Some(meta))
}

pub(super) fn save_proxy_metadata(path: &Path, meta: &VmProxyMetadata) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Không tạo được thư mục lưu metadata proxy {}: {error}",
                parent.display()
            )
        })?;
    }
    let encoded = serde_json::to_vec_pretty(meta)
        .map_err(|error| format!("Lỗi tuần tự hóa metadata proxy: {error}"))?;
    let seq = META_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, &encoded)
        .map_err(|error| format!("Không ghi được tệp tạm metadata proxy: {error}"))?;
    if let Err(rename_err) = std::fs::rename(&tmp, path) {
        // Trên Windows, rename đè tệp đang mở đôi lúc thất bại: dự phòng ghi trực tiếp.
        let write_res = std::fs::write(path, &encoded);
        let _ = std::fs::remove_file(&tmp);
        write_res.map_err(|error| {
            format!(
                "Không cập nhật được metadata proxy {} (rename: {rename_err}; write: {error})",
                path.display()
            )
        })?;
    }
    Ok(())
}
