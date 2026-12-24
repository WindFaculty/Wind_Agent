use super::*;

/// Tìm đường dẫn binary Linux musl `windagent-guest-runtime` theo thứ tự ưu tiên:
/// 1. Biến môi trường `WINDAGENT_GUEST_RUNTIME_BIN` (nếu đặt phải tồn tại).
/// 2. Cạnh tệp thực thi hiện tại (`<exe_dir>/windagent-guest-runtime`,
///    `<exe_dir>/resources/windagent-guest-runtime`, `<exe_dir>/guest/windagent-guest-runtime`).
/// 3. Trong gốc VM (`<runtime_root>/windagent-guest-runtime`,
///    `<data_root>/bin/windagent-guest-runtime`).
/// 4. Đầu ra build phát triển của `tools/guest-build/build.ps1`:
///    `target/x86_64-unknown-linux-musl/{release,debug}/windagent-guest-runtime`
///    khi đi ngược từ thư mục exe hoặc gốc repo lúc biên dịch.
pub fn find_guest_runtime_binary(vm_root: &VmRoot) -> Result<PathBuf, String> {
    if let Ok(raw) = std::env::var(GUEST_RUNTIME_BIN_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Ok(candidate);
            }
            return Err(format!(
                "{GUEST_RUNTIME_BIN_ENV} trỏ tới tệp không tồn tại: {}",
                candidate.display()
            ));
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(GUEST_RUNTIME_BIN_NAME));
        candidates.push(dir.join("resources").join(GUEST_RUNTIME_BIN_NAME));
        candidates.push(dir.join("guest").join(GUEST_RUNTIME_BIN_NAME));
        for ancestor in dir.ancestors().take(6) {
            candidates.push(
                ancestor
                    .join("target")
                    .join("x86_64-unknown-linux-musl")
                    .join("release")
                    .join(GUEST_RUNTIME_BIN_NAME),
            );
            candidates.push(
                ancestor
                    .join("target")
                    .join("x86_64-unknown-linux-musl")
                    .join("debug")
                    .join(GUEST_RUNTIME_BIN_NAME),
            );
        }
    }

    candidates.push(vm_root.runtime_root.join(GUEST_RUNTIME_BIN_NAME));
    candidates.push(vm_root.data_root.join("bin").join(GUEST_RUNTIME_BIN_NAME));

    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR")
        && let Some(repo_root) = Path::new(manifest_dir).parent().and_then(Path::parent)
    {
        candidates.push(
            repo_root
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("release")
                .join(GUEST_RUNTIME_BIN_NAME),
        );
        candidates.push(
            repo_root
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("debug")
                .join(GUEST_RUNTIME_BIN_NAME),
        );
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    Err(format!(
        "Không tìm thấy binary Linux `{GUEST_RUNTIME_BIN_NAME}`. Hãy đặt {GUEST_RUNTIME_BIN_ENV} hoặc build bằng `tools/guest-build/build.ps1`."
    ))
}

/// Bảo đảm binary `windagent-guest-runtime` trong `AgentVm` khớp mã băm SHA-256
/// với bản đi kèm host; chỉ gọi `upgrade_binary` khi khác phiên bản.
pub async fn ensure_guest_runtime_installed(
    agent_vm: &AgentVmService,
    vm_name: &str,
) -> Result<String, String> {
    let bin_path = find_guest_runtime_binary(agent_vm.vm_root())?;
    let path_for_read = bin_path.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path_for_read))
        .await
        .map_err(|error| format!("tác vụ đọc binary guest-runtime bị hủy: {error}"))?
        .map_err(|error| {
            format!(
                "Không đọc được binary guest-runtime tại {}: {error}",
                bin_path.display()
            )
        })?;
    let sha = sha256_hex(&bytes);
    let sha8 = sha.get(..8).unwrap_or("00000000");
    let expected_target = format!("{GUEST_RUNTIME_BIN_NAME}.{sha8}");

    if let Ok(Some(current)) = agent_vm
        .installed_binary_target(vm_name, GUEST_RUNTIME_BIN_NAME)
        .await
        && current == expected_target
    {
        return Ok(GUEST_RUNTIME_BIN_GUEST_PATH.to_string());
    }

    agent_vm
        .upgrade_binary(vm_name, GUEST_RUNTIME_BIN_NAME, &bin_path)
        .await
}
