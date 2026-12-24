use super::*;

/// Biến môi trường trỏ tệp binary guestd Linux dùng trong máy ảo.
pub(super) const GUESTD_BIN_ENV: &str = "WINDAGENT_GUESTD_BIN";

/// Tên tệp binary guestd đặt cạnh tiến trình host (bản musl tĩnh).
pub(crate) const GUESTD_BINARY_NAME: &str = "windagent-guestd-linux-x86_64";

/// Hạn chờ daemon guestd nối về host sau khi khởi động dịch vụ.
pub(crate) const GUESTD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Hạn chờ daemon cũ tự nối lại khi gắn lại VM đang chạy bằng token đã lưu.
pub(crate) const GUESTD_REATTACH_TIMEOUT: Duration = Duration::from_secs(15);

/// Tên tệp token phiên guestd trong thư mục phiên (không nằm trong `work\`).
pub(crate) const GUESTD_TOKEN_FILE: &str = "guestd.token";

/// Hạn lấy `ListExecs` từ guestd cho `vm/exec_list`.
pub(super) const GUESTD_LIST_TIMEOUT: Duration = Duration::from_secs(2);

/// Dữ liệu tối đa một lần ghi stdin/terminal gửi xuống guestd (sau giải mã).
pub(crate) const MAX_GUESTD_INPUT_BYTES: usize = 64 * 1024;

/// Thư mục con bị loại khỏi theo dõi inotify của guestd.
pub(super) const GUESTD_WATCH_EXCLUDES: &[&str] =
    &["target", "node_modules", ".windagent-cache", ".windagent"];

/// Thời gian chờ giữa SIGTERM và SIGKILL khi hủy lệnh guestd.
/// Lý do tắt guestd khi phiên không chạy root: dịch vụ cần ghi
/// `/run/windagent` (người dùng workload không ghi được).
pub(crate) const GUESTD_NEEDS_ROOT: &str = "Daemon guest cần root trong máy ảo";

pub(super) const GUESTD_KILL_DELAY: Duration = Duration::from_secs(2);

/// Hạn an toàn chờ exit sau khi đã gửi SIGKILL cho lệnh guestd.
pub(super) const GUESTD_GIVE_UP: Duration = Duration::from_secs(5);

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn file_matches_sha256(path: &Path, expected: &str) -> bool {
    std::fs::read(path)
        .map(|bytes| sha256_hex(&bytes) == expected)
        .unwrap_or(false)
}

/// Tìm binary `windagent-guestd` của host theo thứ tự: biến môi trường →
/// `<runtime_root>/guest/windagent-guestd` → cạnh tiến trình host. Thiếu thì
/// trả lý do tiếng Việt để tính năng guestd báo `supported = false`.
pub(super) fn guestd_binary_path_with(
    root: &VmRoot,
    env_path: Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(path) = env_path
        && path.is_file()
    {
        return Ok(path);
    }
    let runtime = root.runtime_root.join("guest").join("windagent-guestd");
    if runtime.is_file() {
        return Ok(runtime);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(GUESTD_BINARY_NAME);
        if beside.is_file() {
            return Ok(beside);
        }
    }
    Err(format!(
        "Không tìm thấy binary windagent-guestd cho máy ảo (đã tìm {GUESTD_BIN_ENV}, {} và {GUESTD_BINARY_NAME} cạnh tiến trình host)",
        runtime.display()
    ))
}

pub(crate) fn guestd_binary_path(root: &VmRoot) -> Result<PathBuf, String> {
    let env_path = std::env::var_os(GUESTD_BIN_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    guestd_binary_path_with(root, env_path)
}

/// Lệnh dịch vụ nvx chạy daemon guestd trong guest (ngắn dưới 4096 byte).
/// Token chỉ đi vào guest qua script này, không ghi tệp.
pub(crate) fn guestd_service_command(port: u16, token: &str, session_id: &str) -> String {
    format!(
        "mkdir -p /run/windagent && cp {GUEST_WORK_TARGET}/{SHARE_BINARY_REL} /run/windagent/guestd && chmod 755 /run/windagent/guestd && exec env {ENV_ADDR}=10.0.0.1:{port} {ENV_TOKEN}={token} {ENV_SESSION}={session_id} /run/windagent/guestd"
    )
}

pub(crate) fn redact_guestd_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, "***")
}

/// Chép binary guestd vào `<work>/.windagent/bin/windagent-guestd` (bỏ qua
/// nếu cùng kích thước + SHA256) để script dịch vụ dùng bản trong share.
pub(crate) fn install_guestd_binary(work_dir: &Path, source: &Path) -> Result<(), String> {
    let dest = work_dir.join(SHARE_BINARY_REL);
    let src_meta = source
        .metadata()
        .map_err(|error| format!("không đọc được binary {}: {error}", source.display()))?;
    if let Ok(dst_meta) = dest.metadata()
        && dst_meta.len() == src_meta.len()
    {
        let src_bytes = std::fs::read(source)
            .map_err(|error| format!("không đọc được binary {}: {error}", source.display()))?;
        if let Ok(dst_bytes) = std::fs::read(&dest)
            && sha256_hex(&src_bytes) == sha256_hex(&dst_bytes)
        {
            return Ok(());
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("không tạo được thư mục {}: {error}", parent.display()))?;
    }
    std::fs::copy(source, &dest).map_err(|error| {
        format!(
            "không chép được binary guestd {} -> {}: {error}",
            source.display(),
            dest.display()
        )
    })?;
    Ok(())
}

/// Biến môi trường cho lệnh con của guestd giống `VmManager::exec_with`:
/// `PATH` chuẩn Debian và env phiên GUI khi bật `gui`.
pub(crate) fn guestd_spawn_env(gui: bool) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_string(), GUEST_PATH.to_string())];
    if gui {
        env.extend(windagent_vm::gui_session::gui_exec_env());
    }
    env
}

pub(crate) fn new_guestd_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) fn guestd_spawn_error(error: GuestdError) -> String {
    match error {
        GuestdError::Rejected(ref op) if op.code == GuestdErrorCode::Busy => format!(
            "Máy ảo đang chạy quá nhiều lệnh đồng thời (tối đa {MAX_RUNNING_EXECS} lệnh): {}",
            op.message
        ),
        other => format!("Không chạy được lệnh trong máy ảo qua daemon guest: {other}"),
    }
}

/// Trạng thái đồng bộ/khả dụng guestd của một phiên (bộ nhớ host).
#[derive(Debug, Clone, Default)]
pub(super) struct GuestdSessionState {
    pub(super) watch_id: Option<String>,
    pub(super) boot_id: Option<String>,
    /// Lý do tiếng Việt gần nhất khi guestd không bật/chưa nối.
    pub(super) reason: Option<String>,
    /// Đã thử và lỗi trong lần chạy VM hiện tại: fallback tới lần boot sau.
    pub(super) failed_for_run: bool,
    /// Listener dùng token đã lưu của phiên (VM có thể đang chạy daemon cũ):
    /// chờ daemon tự nối lại trước khi quyết định dừng/chạy lại dịch vụ.
    pub(super) reused_token: bool,
}

/// Token phiên guestd chỉ gồm 64 ký tự hex như `random_token`.
pub(super) fn valid_guestd_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Đọc token phiên đã lưu; tệp hỏng/sai dạng trả `None` và không log nội dung.
pub(crate) fn read_guestd_token(manager: &VmManager, session_id: &str) -> Option<String> {
    let paths = manager.paths(session_id).ok()?;
    let token = std::fs::read_to_string(paths.dir().join(GUESTD_TOKEN_FILE)).ok()?;
    let token = token.trim().to_string();
    valid_guestd_token(&token).then_some(token)
}

/// Lưu token phiên nguyên tử vào `<session_dir>/guestd.token`.
///
/// Mô hình tin cậy: token là bí mật xác thực listener loopback guestd của
/// phiên; tệp nằm trong thư mục phiên riêng tư của người dùng (AppData, ACL
/// chỉ chủ sở hữu trên Windows), ngoài thư mục chia sẻ `work\` nên guest không
/// đọc được. Mọi tiến trình chạy cùng tài khoản người dùng vẫn đọc được — đó
/// là biên tin cậy của hồ sơ người dùng; tệp bị xóa khi xóa phiên VM.
pub(crate) fn write_guestd_token(
    manager: &VmManager,
    session_id: &str,
    token: &str,
) -> Result<(), String> {
    if !valid_guestd_token(token) {
        return Err("token guestd không hợp lệ".to_string());
    }
    let paths = manager
        .paths(session_id)
        .map_err(|error| error.to_string())?;
    paths.create_dirs().map_err(|error| error.to_string())?;
    let path = paths.dir().join(GUESTD_TOKEN_FILE);
    if std::fs::read_to_string(&path)
        .ok()
        .is_some_and(|existing| existing.trim() == token)
    {
        return Ok(());
    }
    windagent_vm::saved::write_atomic(&path, token.as_bytes())
        .map_err(|error| format!("không ghi được tệp token guestd: {error}"))
}

pub(crate) fn remove_guestd_token(manager: &VmManager, session_id: &str) {
    if let Ok(paths) = manager.paths(session_id) {
        let _ = std::fs::remove_file(paths.dir().join(GUESTD_TOKEN_FILE));
    }
}
