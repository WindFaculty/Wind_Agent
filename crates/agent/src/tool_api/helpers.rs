//! Pure tool helpers shared by concrete tools and lower agent layers.

use schemars::JsonSchema;
use serde_json::Value;
use windagent_policy::{Action, CanonicalPath, PathFacts, is_protected_path, is_secret_path};
use windagent_workspace::paths::PathError;
use windagent_workspace::registry::Workspace;

use super::contract::{ToolContext, ToolOutcome};

/// Bản host của một mô tả: thay từng đoạn nói về VM.
pub fn host_description(full: &str, cuts: &[(&str, &str)]) -> String {
    cuts.iter()
        .fold(full.to_string(), |text, (from, to)| text.replace(from, to))
}

/// Inlines every local `#/$defs/<Name>` reference and drops `$defs` and the
/// top-level description, so a weak model sees each nested object's fields
/// where they are used (used for the autonomous-only spec schema).
#[must_use]
pub fn inline_schema_refs(mut schema: Value) -> Value {
    fn resolve(value: &mut Value, defs: &serde_json::Map<String, Value>, depth: usize) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(reference)) = map.get("$ref")
                    && let Some(name) = reference.strip_prefix("#/$defs/")
                    && let Some(def) = defs.get(name)
                    && depth < 16
                {
                    let mut replacement = def.clone();
                    resolve(&mut replacement, defs, depth + 1);
                    map.remove("$ref");
                    // A definition's own description is a Rust doc comment
                    // written for maintainers; only the use site's
                    // description reaches the model.
                    if let Value::Object(fields) = replacement {
                        for (key, field) in fields {
                            if key != "description" {
                                map.entry(key).or_insert(field);
                            }
                        }
                    }
                }
                for field in map.values_mut() {
                    resolve(field, defs, depth);
                }
            }
            Value::Array(items) => {
                for item in items {
                    resolve(item, defs, depth);
                }
            }
            _ => {}
        }
    }
    let defs = schema
        .as_object_mut()
        .and_then(|map| map.remove("$defs"))
        .and_then(|defs| match defs {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    if let Some(map) = schema.as_object_mut() {
        map.remove("description");
        map.remove("title");
        map.remove("$schema");
    }
    resolve(&mut schema, &defs, 0);
    schema
}

/// Generates a JSON Schema for a `deny_unknown_fields` params struct.
#[must_use]
pub fn params_schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileActionKind {
    Read,
    Write,
    Delete,
}

/// `path#name` and `path:line`: only the path part is mapped.
pub fn vm_relative_id(id: &str) -> Result<String, String> {
    let end = id.find(['#', ':']).unwrap_or(id.len());
    Ok(format!("{}{}", vm_relative_path(&id[..end])?, &id[end..]))
}

pub fn vm_relative_path(input: &str) -> Result<&str, String> {
    let input = input.trim();
    let path = match input {
        "/tmp/work" | "/tmp/work/" => ".",
        _ => input.strip_prefix("/tmp/work/").unwrap_or(input).trim(),
    };
    if path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':') {
        return Err(vm_invalid_absolute_path_error(input));
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        return Err(vm_invalid_absolute_path_error(input));
    }
    Ok(path)
}

/// Đường dẫn scratch hợp lệ trong guest: dưới `/tmp/` (ngoài `/tmp/work`) hoặc
/// `/var/tmp/`, không chứa thành phần `..` hay byte NUL, có tên tệp ở cuối.
/// Trả về đường dẫn đã trim; `None` cho mọi đường dẫn khác (kể cả `/tmp/work`).
pub fn vm_scratch_path(input: &str) -> Option<String> {
    let path = input.trim();
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    if path == "/tmp/work" || path.starts_with("/tmp/work/") {
        return None;
    }
    let rest = path
        .strip_prefix("/tmp/")
        .or_else(|| path.strip_prefix("/var/tmp/"))?;
    if rest.is_empty()
        || rest.ends_with('/')
        || matches!(rest.rsplit('/').next(), None | Some("" | "."))
    {
        return None;
    }
    Some(path.to_string())
}

/// True cho đường dẫn tuyệt đối kiểu guest (`/tmp/...`, `/var/tmp/...`), kể cả
/// `/tmp/work` của workspace trong VM. Dùng để từ chối khi không có VM.
pub fn is_guest_absolute_path(input: &str) -> bool {
    let path = input.trim();
    path == "/tmp"
        || path == "/var/tmp"
        || path.starts_with("/tmp/")
        || path.starts_with("/var/tmp/")
}

/// Lỗi đường dẫn tuyệt đối khi phiên không có VM: phải dùng đường tương đối,
/// tệp scratch chỉ có trong phiên VM.
pub fn no_vm_absolute_path_error(input: &str) -> String {
    format!(
        "invalid path {input}: use a path relative to the workspace root \
         (absolute paths inside the workspace are also accepted); \
         scratch files under /tmp are only available in VM sessions"
    )
}

/// Lỗi đường dẫn tuyệt đối không hợp lệ trong phiên VM.
pub fn vm_invalid_absolute_path_error(input: &str) -> String {
    format!(
        "invalid path {input}: use a path relative to the workspace root \
         (the VM's /tmp/work), or a scratch path under /tmp (outside /tmp/work) \
         or /var/tmp with write_file/read_file"
    )
}

/// Lỗi khi `edit`/`apply_patch` nhắm vào tệp scratch trong VM.
pub fn vm_scratch_edit_error(input: &str) -> String {
    format!(
        "invalid path {}: edit/apply_patch do not support VM scratch files; \
         write the whole scratch file again with write_file",
        input.trim()
    )
}

/// Trích-quote một chuỗi cho shell POSIX: bọc nháy đơn, escape nháy đơn bằng `'\''`.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Base64 chuẩn có padding (không thêm dependency chỉ cho một chỗ dùng).
pub fn base64_encode(data: &[u8]) -> String {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Lệnh guest ghi toàn bộ nội dung xuống tệp scratch: tạo thư mục cha rồi giải
/// base64 để bảo toàn byte chính xác kể cả khi nội dung dài.
pub fn vm_scratch_write_command(path: &str, content: &str) -> String {
    let dir = path.rsplit_once('/').map_or("/tmp", |(dir, _)| dir);
    format!(
        "mkdir -p {} && printf '%s' '{}' | base64 -d > {}",
        shell_quote(dir),
        base64_encode(content.as_bytes()),
        shell_quote(path)
    )
}

/// Lệnh guest đọc tệp scratch.
#[must_use]
pub fn vm_scratch_read_command(path: &str) -> String {
    format!("cat {}", shell_quote(path))
}

/// Chạy một lệnh scratch qua backend VM của phiên. Lỗi transport, hủy, bị từ
/// chối và timeout được chuyển thành `ToolOutcome` sẵn sàng trả về.
pub(crate) async fn run_vm_scratch_command(
    ctx: &ToolContext,
    command: String,
) -> Result<crate::vm_exec::VmExecOutcome, ToolOutcome> {
    let Some(vm) = ctx.vm.clone() else {
        return Err(ToolOutcome::error(
            "scratch files are only available in VM sessions",
        ));
    };
    let request = crate::vm_exec::VmExecRequest {
        turn_id: ctx.turn_id.clone(),
        tool_call_id: ctx.tool_call_id.clone(),
        command,
        cwd_host: ctx.workspace.display_root().to_path_buf(),
        timeout: std::time::Duration::from_secs(ctx.session.command_timeout_s().clamp(1, 1800)),
        session_id: ctx.session.id().clone(),
        progress: None,
    };
    match vm.exec(request, ctx.cancel.clone()).await {
        Err(message) => Err(ToolOutcome::error(format!(
            "Không chạy được lệnh trong máy ảo: {message}"
        ))),
        Ok(outcome) if outcome.cancelled => Err(ToolOutcome::cancelled()),
        Ok(outcome) if outcome.rejected => Err(ToolOutcome::error(
            "Máy ảo từ chối lệnh (guest agent không nhận workload này).",
        )),
        Ok(outcome) if outcome.timed_out => Err(ToolOutcome::error(
            "Lệnh trong máy ảo vượt quá thời gian cho phép và đã bị dừng.",
        )),
        Ok(outcome) => Ok(outcome),
    }
}

/// Builds a file policy action from workspace facts.
pub fn file_action(
    workspace: &Workspace,
    path: &str,
    kind: FileActionKind,
) -> Result<Action, String> {
    let profile_root = workspace.profile().root().to_string_lossy().into_owned();
    let workspace_root = workspace.display_root().to_string_lossy().into_owned();
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&workspace.root().join(name).to_string_lossy()))
        .collect();
    let (canonical, inside, secret) =
        match windagent_workspace::paths::resolve(workspace, path, None) {
            Ok(resolved) => {
                let canonical = resolved.absolute.to_string_lossy().into_owned();
                let secret = resolved.secret || is_secret_path(&canonical, &secret_dirs);
                (canonical, true, secret)
            }
            Err(PathError::OutsideWorkspace { path }) => {
                let secret = is_secret_path(&path, &secret_dirs);
                (path, false, secret)
            }
            Err(error) => return Err(error.to_string()),
        };
    let facts = PathFacts {
        inside_workspace: inside,
        is_secret: secret,
        is_protected: is_protected_path(&canonical, &profile_root, &workspace_root),
    };
    let path = CanonicalPath::new(&canonical);
    Ok(match kind {
        FileActionKind::Read => Action::ReadFile { path, facts },
        FileActionKind::Write => Action::WriteFile { path, facts },
        FileActionKind::Delete => Action::DeleteFile { path, facts },
    })
}

/// Extracts the file targets a Codex patch touches, for policy evaluation.
#[must_use]
pub fn patch_targets(patch: &str) -> Vec<(String, FileActionKind)> {
    let mut targets = Vec::new();
    for line in patch.replace("\r\n", "\n").split('\n') {
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Update File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Delete));
        } else if let Some(rest) = line.strip_prefix("*** Move to: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        }
    }
    targets
}

/// Truncates a tool result to `limit` bytes on a UTF-8 boundary.
#[must_use]
pub fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Escapes every case-insensitive `</untrusted>` close tag in untrusted text.
#[must_use]
pub fn escape_untrusted_close(text: &str) -> String {
    const NEEDLE: &str = "</untrusted>";
    let lower = text.to_ascii_lowercase();
    if !lower.contains(NEEDLE) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + NEEDLE.len());
    let mut last = 0;
    for (index, _) in lower.match_indices(NEEDLE) {
        out.push_str(&text[last..index]);
        out.push_str("&lt;/untrusted&gt;");
        last = index + NEEDLE.len();
    }
    out.push_str(&text[last..]);
    out
}

/// Head and tail of a large result, keeping at most `limit` bytes.
#[must_use]
pub fn head_tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let marker = |omitted: usize| format!("\n\n[... đã lược bớt {omitted} byte ...]\n\n");
    let mut head_budget = limit / 2;
    let mut tail_budget = limit / 2;
    loop {
        let mut head_end = head_budget.min(text.len());
        while head_end > 0 && !text.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let mut tail_start = text.len().saturating_sub(tail_budget);
        while tail_start < text.len() && !text.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        if tail_start < head_end {
            tail_start = head_end;
        }
        let omitted = tail_start - head_end;
        let tag = marker(omitted);
        let total = head_end + tag.len() + (text.len() - tail_start);
        if total <= limit {
            let mut out = String::with_capacity(total);
            out.push_str(&text[..head_end]);
            out.push_str(&tag);
            out.push_str(&text[tail_start..]);
            return out;
        }
        let overflow = total - limit;
        if head_budget >= overflow && head_budget > 0 {
            head_budget -= overflow;
        } else if tail_budget > 0 {
            let remaining = overflow.saturating_sub(head_budget);
            head_budget = 0;
            tail_budget = tail_budget.saturating_sub(remaining.max(1));
        } else {
            return truncate_bytes(text, limit).0;
        }
    }
}

/// Path displayed in untrusted blocks.
#[must_use]
pub fn display_path(workspace: &Workspace, path: &str) -> String {
    match windagent_workspace::paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved.display,
        Err(_) => path.to_string(),
    }
}
