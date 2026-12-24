//! PH21: per-employee `SOUL.md` / `MEMORY.md` documents for the company tier.
//!
//! Stored under `<profile>/company/employees/<storage_key>/` (never inside a
//! workspace), created with defaults on employee seed/upsert, injected into
//! the company context pack (MEMORY wrapped as untrusted) and editable only
//! through `company/employee/doc/get|update`.

use std::path::{Path, PathBuf};

use windagent_company_api::{EmployeeDocKind, EmployeeProfile};
use windagent_protocol::redaction::redact_secrets;
use windagent_store::ProfileRoot;
use windagent_types::{EmployeeId, ErrorCode, SafeU64};

pub const MAX_SOUL_BYTES: usize = 2048;
pub const MAX_EMPLOYEE_MEMORY_BYTES: usize = 4096;

#[must_use]
pub fn max_bytes(kind: EmployeeDocKind) -> usize {
    match kind {
        EmployeeDocKind::Soul => MAX_SOUL_BYTES,
        EmployeeDocKind::Memory => MAX_EMPLOYEE_MEMORY_BYTES,
    }
}

#[must_use]
pub fn doc_file_name(kind: EmployeeDocKind) -> &'static str {
    match kind {
        EmployeeDocKind::Soul => "SOUL.md",
        EmployeeDocKind::Memory => "MEMORY.md",
    }
}

#[must_use]
pub fn doc_path(
    profile_root: &ProfileRoot,
    employee_id: &EmployeeId,
    kind: EmployeeDocKind,
) -> PathBuf {
    profile_root
        .employee_dir(employee_id.as_str())
        .join(doc_file_name(kind))
}

fn default_soul(employee: &EmployeeProfile) -> String {
    format!(
        "# {name}\n\nVai trò: {title} ({role}).\nPhòng ban: {department}.\n\nBạn làm việc chăm chỉ, trung thực và ngắn gọn. Tuân thủ chính sách bảo mật của host; không lưu bí mật vào MEMORY.md.\n",
        name = employee.name,
        title = employee.title,
        role = employee.role_template,
        department = employee.department_id.as_str(),
    )
}

/// Creates missing SOUL.md / MEMORY.md with defaults; never overwrites.
pub fn ensure_docs(
    profile_root: &ProfileRoot,
    employee: &EmployeeProfile,
) -> Result<(), ErrorCode> {
    let dir = profile_root.employee_dir(employee.id.as_str());
    std::fs::create_dir_all(&dir).map_err(|_| ErrorCode::Internal)?;
    let soul_path = dir.join(doc_file_name(EmployeeDocKind::Soul));
    if !soul_path.exists() {
        windagent_agent::plan::write_atomic(&soul_path, default_soul(employee).as_bytes())
            .map_err(|_| ErrorCode::Internal)?;
    }
    let memory_path = dir.join(doc_file_name(EmployeeDocKind::Memory));
    if !memory_path.exists() {
        windagent_agent::plan::write_atomic(&memory_path, b"").map_err(|_| ErrorCode::Internal)?;
    }
    Ok(())
}

fn file_updated_ms(path: &Path) -> SafeU64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| SafeU64::saturating(u64::try_from(duration.as_millis()).unwrap_or(0)))
        .unwrap_or_else(|| SafeU64::new(0))
}

/// Reads one employee document, creating the default first if missing.
pub fn read_doc(
    profile_root: &ProfileRoot,
    employee: &EmployeeProfile,
    kind: EmployeeDocKind,
) -> Result<(String, SafeU64), ErrorCode> {
    ensure_docs(profile_root, employee)?;
    let path = doc_path(profile_root, &employee.id, kind);
    let content = std::fs::read_to_string(&path).map_err(|_| ErrorCode::Internal)?;
    Ok((content, file_updated_ms(&path)))
}

/// Normalizes + validates content for an employee document update.
pub fn sanitize_content(kind: EmployeeDocKind, raw: &str) -> Result<String, ErrorCode> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.len() > max_bytes(kind) {
        return Err(ErrorCode::InvalidParams);
    }
    if normalized
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(ErrorCode::InvalidParams);
    }
    let (clean, changed) = redact_secrets(&normalized);
    if changed {
        // Never persist secret-like text in SOUL.md / MEMORY.md.
        return Err(ErrorCode::InvalidParams);
    }
    Ok(clean)
}

/// Saves one employee document (bounded, secret-free, optional stale check).
pub fn update_doc(
    profile_root: &ProfileRoot,
    employee: &EmployeeProfile,
    kind: EmployeeDocKind,
    content: &str,
    expected_updated_ms: Option<SafeU64>,
) -> Result<(String, SafeU64), ErrorCode> {
    ensure_docs(profile_root, employee)?;
    let path = doc_path(profile_root, &employee.id, kind);
    if let Some(expected) = expected_updated_ms {
        let current = file_updated_ms(&path);
        if current != expected {
            return Err(ErrorCode::LifecycleConflict);
        }
    }
    let clean = sanitize_content(kind, content)?;
    windagent_agent::plan::write_atomic(&path, clean.as_bytes())
        .map_err(|_| ErrorCode::Internal)?;
    Ok((clean, file_updated_ms(&path)))
}

/// Reads both documents for prompt injection with per-document caps
/// (secrets redacted, control characters removed). Missing/empty → `None`.
pub fn prompt_docs(
    profile_root: &ProfileRoot,
    employee: &EmployeeProfile,
) -> (Option<String>, Option<String>) {
    ensure_docs(profile_root, employee).ok();
    let soul = read_capped(
        &doc_path(profile_root, &employee.id, EmployeeDocKind::Soul),
        MAX_SOUL_BYTES,
    );
    let memory = read_capped(
        &doc_path(profile_root, &employee.id, EmployeeDocKind::Memory),
        MAX_EMPLOYEE_MEMORY_BYTES,
    );
    (soul, memory)
}

fn read_capped(path: &Path, max: usize) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let (redacted, _) = redact_secrets(cleaned.trim());
    if redacted.trim().is_empty() {
        return None;
    }
    let mut end = redacted.len().min(max);
    while end > 0 && !redacted.is_char_boundary(end) {
        end -= 1;
    }
    Some(redacted[..end].to_string())
}
