use super::*;

pub(super) fn emergency_outcome(value: serde_json::Value) -> ControlOutcome {
    ControlOutcome::EmergencyStop {
        already_stopped: value
            .get("already_stopped")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        revoked_approvals: value
            .get("revoked_approvals")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    }
}

pub(super) fn mission_prompt(draft: &MissionDraft) -> String {
    if draft.constraints.is_empty() && draft.acceptance_criteria.is_empty() {
        return draft.goal.trim().to_string();
    }

    let mut prompt = draft.goal.trim().to_string();
    if !draft.constraints.is_empty() {
        prompt.push_str("\n\nConstraints (must follow):");
        for constraint in &draft.constraints {
            prompt.push_str("\n- ");
            prompt.push_str(constraint.trim());
        }
    }
    if !draft.acceptance_criteria.is_empty() {
        prompt.push_str("\n\nAcceptance criteria:");
        for criterion in &draft.acceptance_criteria {
            prompt.push_str("\n- ");
            prompt.push_str(criterion.trim());
        }
    }
    prompt
}

/// Load app settings; a corrupt file is preserved as `.corrupt-<ts>` and
/// defaults are used instead of failing to start.
pub(super) fn load_settings(path: &Path) -> Result<DesktopSettings, AppError> {
    if !path.is_file() {
        return Ok(DesktopSettings::default());
    }
    let text = fs::read_to_string(path)?;
    match serde_json::from_str(&text) {
        Ok(settings) => Ok(settings),
        Err(_) => {
            let backup =
                path.with_extension(format!("corrupt-{}", utc_timestamp().replace(':', "-")));
            let _ = fs::rename(path, backup);
            Ok(DesktopSettings::default())
        }
    }
}

/// `%LOCALAPPDATA%\WindAgent`, falling back to the temp dir.
pub(super) fn default_base_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| PathBuf::from(value).join("WindAgent"))
        .unwrap_or_else(std::env::temp_dir)
}

/// Find a product binary: explicit override, packaged Tauri resources, sibling
/// of this executable, then the cargo target dir (tests run from `target/<profile>/deps`).
pub(super) fn locate_binary(name: &str, env_var: &str) -> Result<PathBuf, AppError> {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let target_tagged_name = if cfg!(windows) {
        format!("{name}-{}.exe", env!("WIND_BUILD_TARGET"))
    } else {
        format!("{name}-{}", env!("WIND_BUILD_TARGET"))
    };
    if let Ok(explicit) = std::env::var(env_var) {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
    }
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            for candidate in [
                dir.join("resources").join("binaries").join(&file_name),
                dir.join("resources")
                    .join("binaries")
                    .join(&target_tagged_name),
                dir.join("binaries").join(&file_name),
                dir.join("binaries").join(&target_tagged_name),
                dir.join("resources").join(&file_name),
            ] {
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
            let sibling = dir.join(&file_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
            if let Some(target_dir) = dir.parent() {
                let in_target = target_dir.join(&file_name);
                if in_target.is_file() {
                    return Ok(in_target);
                }
            }
        }
    }
    Err(AppError::HostUnavailable(format!(
        "{file_name} was not found next to this executable; set {env_var} to its path"
    )))
}

pub(super) fn detach(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

pub(super) fn tcp_reachable(endpoint: &str) -> std::io::Result<bool> {
    Ok(tcp_probe(endpoint)?.is_some())
}

/// Timed TCP connect, the only network measurement this app makes without a
/// provider client.
///
/// It is deliberately a **connect** and not an API round trip: `latency_ms` is
/// the time to complete the handshake with the endpoint's host, so the label the
/// renderer puts on it has to say so. Returning `None` covers both "the name did
/// not resolve" and "the connect timed out", which the caller cannot tell apart
/// and must not present as a successful probe.
///
/// The authority has to be extracted properly, not just un-schemed. A provider
/// endpoint is a URL with a path -- `https://openrouter.ai/api/v1` -- and
/// handing the whole remainder to `to_socket_addrs` yields "invalid socket
/// address" for every real provider. A missing port is filled from the scheme
/// rather than left off, because `to_socket_addrs` rejects a bare host too.
pub(super) fn tcp_probe(endpoint: &str) -> std::io::Result<Option<u64>> {
    use std::net::{TcpStream, ToSocketAddrs};
    let Some(hostport) = tcp_probe_authority(endpoint) else {
        return Ok(None);
    };
    let Some(address) = hostport.to_socket_addrs()?.next() else {
        return Ok(None);
    };
    let started = Instant::now();
    if TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_err() {
        return Ok(None);
    }
    Ok(Some(started.elapsed().as_millis() as u64))
}

pub(super) fn tcp_probe_authority(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim();
    let (secure, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        (false, rest)
    } else {
        // No scheme: the caller gave a bare authority. `https` is the safer
        // default for a provider, and it only picks the port, not the protocol.
        (true, trimmed)
    };
    // Everything from the first path/query/fragment separator is not part of
    // the host.
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim();
    if authority.is_empty() {
        return None;
    }
    // A bracketed IPv6 literal keeps its colons; only a bare host gets a port.
    let has_port = authority
        .rfind(':')
        .is_some_and(|at| at > authority.rfind(']').unwrap_or(0));
    Some(if has_port {
        authority.to_string()
    } else {
        format!("{authority}:{}", if secure { 443 } else { 80 })
    })
}

pub(super) fn build_digest() -> String {
    let Ok(current) = std::env::current_exe() else {
        return "unknown".to_string();
    };
    match fs::read(&current) {
        Ok(bytes) => {
            let digest = Sha256::digest(&bytes);
            format!("sha256:{}", hex(&digest))
        }
        Err(_) => "unknown".to_string(),
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(super) fn utc_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}", now.as_secs())
}

/// Read the tail of a log file with a bounded byte and line budget.
pub(super) fn read_log_tail(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut bytes = text.as_bytes();
    if bytes.len() as u64 > MAX_LOG_TAIL_BYTES {
        let start = bytes.len() - MAX_LOG_TAIL_BYTES as usize;
        bytes = &bytes[start..];
    }
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.len() > MAX_LOG_TAIL_LINES {
        lines = lines.split_off(lines.len() - MAX_LOG_TAIL_LINES);
    }
    lines
}

/// Redact key-like tokens. Returns the redacted text and how many tokens were
/// replaced. Bounded and dependency-free: no secret value is ever resolved.
pub fn redact(text: &str) -> (String, u64) {
    let redacted = wind_platform::observability::redact_text(text);
    let count = redacted
        .matches(wind_platform::observability::REDACTED)
        .count() as u64;
    (redacted, count)
}
