//! Plan and Spec file storage, ULID generation, `tasks.md` parsing and
//! `<proposed_plan>` tag extraction (DES-G5-202, DES-G5-203, ADR-G5-005).
//!
//! Plans live under `<workspace>/.windagent/plans/<plan_id>.md` and specs live
//! under `<workspace>/.windagent/specs/<spec_id>/{requirements,design,tasks}.md`.
//! Both are written atomically (temp file in the same directory + sync +
//! rename), bypassing ChangeSets so plan/spec edits never clutter the code
//! review queue.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windagent_session_api::{SpecTask, SpecTaskStatus};
use windagent_types::ErrorCode;
use windagent_workspace::paths::{path_string, relative_under};
use windagent_workspace::registry::Workspace;

/// Maximum content size accepted by a single `write_plan` call (DES-G5-014).
pub const MAX_WRITE_PLAN_BYTES: usize = 128 * 1024;
/// Relative plan root inside a workspace.
pub const PLANS_DIR_REL: &str = ".windagent/plans";
/// Relative spec root inside a workspace.
pub const SPECS_DIR_REL: &str = ".windagent/specs";

const SPEC_STATE_FILE: &str = ".state.json";
const MAX_SPEC_ID_LEN: usize = 48;
const CROCKFORD_BASE32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// One proposed plan persisted in a session's event log (`PlanProposed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedPlanRecord {
    pub plan_id: String,
    pub path: String,
    pub title: Option<String>,
    pub text: String,
}

/// Allowed files inside `.windagent/specs/<spec_id>/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecFile {
    Requirements,
    Design,
    Tasks,
}

impl SpecFile {
    /// Parses the model-facing `file` parameter (accepts both short names from
    /// DES-G5-014 and explicit `.md` names). Rejects any other file name or
    /// path-like value.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        match trimmed {
            "requirements" | "requirements.md" => Ok(Self::Requirements),
            "design" | "design.md" => Ok(Self::Design),
            "tasks" | "tasks.md" => Ok(Self::Tasks),
            _ => Err(format!(
                "Tên tệp spec không hợp lệ: `{trimmed}`. Chỉ cho phép requirements.md, design.md hoặc tasks.md."
            )),
        }
    }

    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Requirements => "requirements.md",
            Self::Design => "design.md",
            Self::Tasks => "tasks.md",
        }
    }
}

/// Outcome of writing a lightweight plan file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanWriteResult {
    pub plan_id: String,
    pub path: String,
    pub title: Option<String>,
    pub text: String,
    pub task_count: usize,
}

/// Outcome of writing one spec file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecWriteResult {
    pub spec_id: String,
    pub path: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
    pub warnings: Vec<String>,
}

/// Full spec state read from disk for `spec/get` and `plan/execute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecRecord {
    pub spec_id: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
    pub requirements: Option<String>,
    pub design: Option<String>,
    pub tasks_markdown: Option<String>,
}

/// Result of parsing `tasks.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTasks {
    pub tasks: Vec<SpecTask>,
    pub warnings: Vec<String>,
    pub blocked_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSpecState {
    tasks_markdown: String,
    tasks: Vec<SpecTask>,
}

/// Generates a 26-character Crockford Base32 ULID (48-bit UTC millisecond
/// timestamp + 80 bits of CSPRNG randomness).
#[must_use]
pub fn new_ulid() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
        & 0x0000_FFFF_FFFF_FFFF;

    // Combine random bytes from two v4 UUIDs avoiding their version/variant bits
    // so all 80 randomness bits are unbiased CSPRNG output.
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let rand_bytes: [u8; 10] = [
        ab[0], ab[1], ab[2], ab[3], ab[4], ab[5], bb[0], bb[1], bb[2], bb[3],
    ];

    let mut out = [0u8; 26];
    // Encode 48-bit timestamp into the first 10 Base32 characters (big-endian).
    let mut ts = millis;
    for slot in (0..10).rev() {
        out[slot] = CROCKFORD_BASE32[(ts & 0x1F) as usize];
        ts >>= 5;
    }
    // Encode 80-bit randomness (10 bytes = 16 Base32 characters).
    let mut rand_val: u128 = 0;
    for byte in rand_bytes {
        rand_val = (rand_val << 8) | u128::from(byte);
    }
    for slot in (10..26).rev() {
        out[slot] = CROCKFORD_BASE32[(rand_val & 0x1F) as usize];
        rand_val >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ASCII ULID")
}

/// Validates a `spec_id` against DES-G5-203 slug rules:
/// lowercase ASCII letters, digits, hyphens; 1..=48 chars; no leading/trailing
/// hyphen; no path separators or reserved Windows device names.
pub fn validate_spec_id(spec_id: &str) -> Result<(), String> {
    if spec_id.is_empty() || spec_id.len() > MAX_SPEC_ID_LEN {
        return Err(format!(
            "spec_id phải dài từ 1 đến {MAX_SPEC_ID_LEN} ký tự: `{spec_id}`"
        ));
    }
    if spec_id.starts_with('-') || spec_id.ends_with('-') {
        return Err(format!(
            "spec_id không được bắt đầu hoặc kết thúc bằng dấu gạch nối: `{spec_id}`"
        ));
    }
    if !spec_id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!(
            "spec_id chỉ được gồm chữ thường, số và dấu gạch nối: `{spec_id}`"
        ));
    }
    if windagent_platform::fs::is_device_name(spec_id) {
        return Err(format!(
            "spec_id trùng tên thiết bị dành riêng: `{spec_id}`"
        ));
    }
    Ok(())
}

/// Derives a unique `spec_id` slug from the title of `requirements.md`
/// (DES-G5-203: lowercase, digits, hyphens, max 48 chars, numeric suffix on collision).
#[must_use]
pub fn derive_spec_id(workspace: &Workspace, requirements_content: &str) -> String {
    let raw_title = extract_heading_title(requirements_content)
        .or_else(|| {
            requirements_content
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();

    let mut base = slugify(&raw_title, MAX_SPEC_ID_LEN);
    if base.is_empty() || windagent_platform::fs::is_device_name(&base) {
        base = "spec".to_string();
    }

    let specs_dir = workspace.root().join(".windagent").join("specs");
    if !specs_dir.join(&base).exists() {
        return base;
    }
    for suffix in 2u32..=10_000 {
        let tail = format!("-{suffix}");
        let max_prefix = MAX_SPEC_ID_LEN.saturating_sub(tail.len());
        let mut prefix: String = base.chars().take(max_prefix).collect();
        while prefix.ends_with('-') {
            prefix.pop();
        }
        let candidate = if prefix.is_empty() {
            format!("spec-{suffix}")
        } else {
            format!("{prefix}{tail}")
        };
        if !specs_dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("spec-{}", &new_ulid().to_ascii_lowercase()[..16])
}

/// Extracts the first markdown `# Heading` text from a document.
#[must_use]
pub fn extract_heading_title(markdown: &str) -> Option<String> {
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            let heading = rest.trim_start_matches('#').trim();
            if !heading.is_empty() {
                return Some(heading.to_string());
            }
        }
    }
    None
}

fn slugify(input: &str, max_len: usize) -> String {
    let mut slug = String::new();
    let mut prev_hyphen = true;
    for ch in input.chars() {
        let folded = fold_ascii_char(ch);
        if folded.is_ascii_alphanumeric() {
            slug.push(folded.to_ascii_lowercase());
            prev_hyphen = false;
        } else if !prev_hyphen {
            slug.push('-');
            prev_hyphen = true;
        }
        if slug.len() >= max_len {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

fn fold_ascii_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ' | 'ặ'
        | 'ẳ' | 'ẵ' | 'À' | 'Á' | 'Ạ' | 'Ả' | 'Ã' | 'Â' | 'Ầ' | 'Ấ' | 'Ậ' | 'Ẩ' | 'Ẫ' | 'Ă'
        | 'Ằ' | 'Ắ' | 'Ặ' | 'Ẳ' | 'Ẵ' => 'a',
        'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' | 'È' | 'É' | 'Ẹ' | 'Ẻ'
        | 'Ẽ' | 'Ê' | 'Ề' | 'Ế' | 'Ệ' | 'Ể' | 'Ễ' => 'e',
        'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' | 'Ì' | 'Í' | 'Ị' | 'Ỉ' | 'Ĩ' => 'i',
        'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ' | 'ợ'
        | 'ở' | 'ỡ' | 'Ò' | 'Ó' | 'Ọ' | 'Ỏ' | 'Õ' | 'Ô' | 'Ồ' | 'Ố' | 'Ộ' | 'Ổ' | 'Ỗ' | 'Ơ'
        | 'Ờ' | 'Ớ' | 'Ợ' | 'Ở' | 'Ỡ' => 'o',
        'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' | 'Ù' | 'Ú' | 'Ụ' | 'Ủ'
        | 'Ũ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ự' | 'Ử' | 'Ữ' => 'u',
        'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' | 'Ỳ' | 'Ý' | 'Ỵ' | 'Ỷ' | 'Ỹ' => 'y',
        'đ' | 'Đ' => 'd',
        other => other,
    }
}

/// Resolves and verifies that a plan file path stays canonically inside
/// `<workspace>/.windagent/plans/` (including symlink/junction checks).
pub fn resolve_plan_target(
    workspace: &Workspace,
    file_name: &str,
) -> Result<(PathBuf, String), String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
        || file_name.contains(':')
    {
        return Err(format!("Tên tệp plan không hợp lệ: `{file_name}`"));
    }
    let rel = format!("{PLANS_DIR_REL}/{file_name}");
    resolve_confined(
        workspace,
        &rel,
        &workspace.root().join(".windagent").join("plans"),
    )
}

/// Resolves and verifies that a spec file path stays canonically inside
/// `<workspace>/.windagent/specs/<spec_id>/` (including symlink/junction checks).
pub fn resolve_spec_target(
    workspace: &Workspace,
    spec_id: &str,
    file: SpecFile,
) -> Result<(PathBuf, String), String> {
    validate_spec_id(spec_id)?;
    let rel = format!("{SPECS_DIR_REL}/{spec_id}/{}", file.file_name());
    let expected_root = workspace
        .root()
        .join(".windagent")
        .join("specs")
        .join(spec_id);
    resolve_confined(workspace, &rel, &expected_root)
}

fn resolve_confined(
    workspace: &Workspace,
    rel: &str,
    expected_root: &Path,
) -> Result<(PathBuf, String), String> {
    let resolved = windagent_workspace::paths::resolve(workspace, rel, None)
        .map_err(|error| format!("Đường dẫn vượt khỏi gốc plan/spec: {error}"))?;
    if resolved.outside {
        return Err("Đường dẫn nằm ngoài workspace.".to_string());
    }
    // Check containment against the canonical workspace root + expected subpath
    // so symlinks or junctions redirecting inside the workspace are also refused.
    let Some(suffix) = relative_under(expected_root, &resolved.absolute) else {
        return Err(format!(
            "Đường dẫn `{rel}` thoát khỏi thư mục plan/spec cho phép."
        ));
    };
    if suffix.as_os_str().is_empty() {
        return Err(format!("Đường dẫn `{rel}` không hợp lệ."));
    }
    Ok((resolved.absolute, resolved.display))
}

/// Writes a lightweight plan to `.windagent/plans/<plan_id>.md` atomically.
pub fn write_plan_file(
    workspace: &Workspace,
    title: Option<&str>,
    body: &str,
) -> Result<PlanWriteResult, String> {
    if body.trim().is_empty() {
        return Err("Nội dung plan không được để trống.".to_string());
    }
    if body.len() > MAX_WRITE_PLAN_BYTES {
        return Err(format!(
            "Nội dung plan vượt quá giới hạn {} byte (nhận {} byte).",
            MAX_WRITE_PLAN_BYTES,
            body.len()
        ));
    }
    let clean_title = title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| extract_heading_title(body));

    let text = match &clean_title {
        Some(title_text) if !body.trim_start().starts_with('#') => {
            format!("# {title_text}\n\n{body}")
        }
        _ => body.to_string(),
    };
    if text.len() > MAX_WRITE_PLAN_BYTES {
        return Err(format!(
            "Nội dung plan vượt quá giới hạn {} byte (nhận {} byte).",
            MAX_WRITE_PLAN_BYTES,
            text.len()
        ));
    }

    windagent_store::ensure_workspace_gitignore(workspace.root())
        .map_err(|error| format!("Không tạo được .windagent/.gitignore: {error}"))?;
    let plan_id = new_ulid();
    let file_name = format!("{plan_id}.md");
    let (absolute, display) = resolve_plan_target(workspace, &file_name)?;
    write_atomic(&absolute, text.as_bytes())?;
    let task_count = count_markdown_tasks(&text);

    Ok(PlanWriteResult {
        plan_id,
        path: display,
        title: clean_title,
        text,
        task_count,
    })
}

/// Writes one of `requirements.md`, `design.md`, or `tasks.md` under
/// `.windagent/specs/<spec_id>/` atomically.
pub fn write_spec_file(
    workspace: &Workspace,
    spec_id: Option<&str>,
    file: SpecFile,
    content: &str,
) -> Result<SpecWriteResult, String> {
    if content.len() > MAX_WRITE_PLAN_BYTES {
        return Err(format!(
            "Nội dung spec vượt quá giới hạn {} byte (nhận {} byte).",
            MAX_WRITE_PLAN_BYTES,
            content.len()
        ));
    }
    let resolved_spec_id = match spec_id.map(str::trim).filter(|value| !value.is_empty()) {
        Some(id) => {
            validate_spec_id(id)?;
            id.to_string()
        }
        None => {
            if file != SpecFile::Requirements {
                return Err(format!(
                    "Cần cung cấp spec_id khi ghi {}.",
                    file.file_name()
                ));
            }
            derive_spec_id(workspace, content)
        }
    };

    windagent_store::ensure_workspace_gitignore(workspace.root())
        .map_err(|error| format!("Không tạo được .windagent/.gitignore: {error}"))?;
    let (absolute, display) = resolve_spec_target(workspace, &resolved_spec_id, file)?;
    write_atomic(&absolute, content.as_bytes())?;

    let (tasks, warnings) = if file == SpecFile::Tasks {
        let parsed = parse_tasks_md(content);
        save_spec_state(workspace, &resolved_spec_id, content, &parsed.tasks)?;
        (parsed.tasks, parsed.warnings)
    } else {
        let existing_tasks = load_spec_tasks_if_present(workspace, &resolved_spec_id);
        (existing_tasks, Vec::new())
    };

    Ok(SpecWriteResult {
        requirements_path: format!("{SPECS_DIR_REL}/{resolved_spec_id}/requirements.md"),
        design_path: format!("{SPECS_DIR_REL}/{resolved_spec_id}/design.md"),
        tasks_path: format!("{SPECS_DIR_REL}/{resolved_spec_id}/tasks.md"),
        spec_id: resolved_spec_id,
        path: display,
        tasks,
        warnings,
    })
}

/// Loads a spec from `<workspace>/.windagent/specs/<spec_id>/`.
pub fn load_spec(workspace: &Workspace, spec_id: &str) -> Result<SpecRecord, ErrorCode> {
    if validate_spec_id(spec_id).is_err() {
        return Err(ErrorCode::NotFound);
    }
    let (req_abs, req_display) = resolve_spec_target(workspace, spec_id, SpecFile::Requirements)
        .map_err(|_| ErrorCode::NotFound)?;
    let (design_abs, design_display) = resolve_spec_target(workspace, spec_id, SpecFile::Design)
        .map_err(|_| ErrorCode::NotFound)?;
    let (tasks_abs, tasks_display) = resolve_spec_target(workspace, spec_id, SpecFile::Tasks)
        .map_err(|_| ErrorCode::NotFound)?;

    let requirements = fs::read_to_string(&req_abs).ok();
    let design = fs::read_to_string(&design_abs).ok();
    let tasks_markdown = fs::read_to_string(&tasks_abs).ok();
    if requirements.is_none() && design.is_none() && tasks_markdown.is_none() {
        return Err(ErrorCode::NotFound);
    }

    let tasks = match &tasks_markdown {
        Some(markdown) => load_tasks_with_state(workspace, spec_id, markdown),
        None => Vec::new(),
    };

    Ok(SpecRecord {
        spec_id: spec_id.to_string(),
        requirements_path: req_display,
        design_path: design_display,
        tasks_path: tasks_display,
        tasks,
        requirements,
        design,
        tasks_markdown,
    })
}

/// Updates the status of one task in a spec (`spec/update_task`).
///
/// Refuses marking a task `Done` when any dependency in `depends_on` is not
/// `Done` (`ErrorCode::DependencyUnmet { task_ids }`).
pub fn update_spec_task(
    workspace: &Workspace,
    spec_id: &str,
    task_id: &str,
    status: SpecTaskStatus,
) -> Result<SpecRecord, ErrorCode> {
    let mut record = load_spec(workspace, spec_id)?;
    let Some(index) = record.tasks.iter().position(|task| task.id == task_id) else {
        return Err(ErrorCode::NotFound);
    };

    if status == SpecTaskStatus::Done {
        let unmet = unmet_dependencies(&record.tasks, &record.tasks[index]);
        if !unmet.is_empty() {
            return Err(ErrorCode::DependencyUnmet { task_ids: unmet });
        }
    }

    record.tasks[index].status = status;
    record.tasks[index].blocked = status == SpecTaskStatus::Blocked;

    let updated_markdown = match &record.tasks_markdown {
        Some(markdown) => sync_tasks_markdown_checkboxes(markdown, &record.tasks),
        None => render_tasks_markdown(&record.tasks),
    };
    let (tasks_abs, _) = resolve_spec_target(workspace, spec_id, SpecFile::Tasks)
        .map_err(|_| ErrorCode::Internal)?;
    write_atomic(&tasks_abs, updated_markdown.as_bytes()).map_err(|_| ErrorCode::Internal)?;
    save_spec_state(workspace, spec_id, &updated_markdown, &record.tasks)
        .map_err(|_| ErrorCode::Internal)?;
    record.tasks_markdown = Some(updated_markdown);
    Ok(record)
}

/// Returns the list of dependency task IDs of `task` that are not yet `Done`.
#[must_use]
pub fn unmet_dependencies(all_tasks: &[SpecTask], task: &SpecTask) -> Vec<String> {
    let done_ids: HashSet<&str> = all_tasks
        .iter()
        .filter(|entry| entry.status == SpecTaskStatus::Done)
        .map(|entry| entry.id.as_str())
        .collect();
    task.depends_on
        .iter()
        .filter(|dep| !done_ids.contains(dep.as_str()))
        .cloned()
        .collect()
}

/// Marks a spec task `Running` when `plan/execute` launches it.
pub fn mark_spec_task_running(
    workspace: &Workspace,
    spec_id: &str,
    task_id: &str,
) -> Result<SpecRecord, ErrorCode> {
    update_spec_task(workspace, spec_id, task_id, SpecTaskStatus::Running)
}

/// If a spec task is still `Running` when its turn finishes, resets it back to
/// `Pending` (DES-G5-203) and returns the updated `SpecRecord`.
pub fn reset_running_spec_task(
    workspace: &Workspace,
    spec_id: &str,
    task_id: &str,
) -> Result<Option<SpecRecord>, ErrorCode> {
    let record = load_spec(workspace, spec_id)?;
    let is_still_running = record
        .tasks
        .iter()
        .any(|task| task.id == task_id && task.status == SpecTaskStatus::Running);
    if !is_still_running {
        return Ok(None);
    }
    let updated = update_spec_task(workspace, spec_id, task_id, SpecTaskStatus::Pending)?;
    Ok(Some(updated))
}

/// Parses `tasks.md` into `SpecTask`s following DES-G5-203:
/// - `- [ ] T1 Title` / `- [x] T2 Title (depends: T1)`
/// - 2-space nesting sets `parent_id`
/// - malformed non-blank, non-heading lines are skipped with warnings
/// - any `[x]` task whose dependencies are not all done is recorded not done
///   (`Pending`) with `blocked: true` and a warning naming the blocked task IDs.
#[must_use]
pub fn parse_tasks_md(content: &str) -> ParsedTasks {
    struct RawTask {
        id: String,
        title: String,
        checked: bool,
        depends_on: Vec<String>,
        parent_id: Option<String>,
    }

    let mut raw_tasks: Vec<RawTask> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut indent_stack: Vec<(usize, String)> = Vec::new();

    for (zero_idx, raw_line) in content.lines().enumerate() {
        let line_no = zero_idx + 1;
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed == "---"
            || trimmed == "***"
            || (trimmed.starts_with("<!--") && trimmed.ends_with("-->"))
        {
            continue;
        }

        let indent = leading_indent_spaces(line);
        let rest = &line[leading_whitespace_bytes(line)..];
        let Some((checked, after_box)) = parse_checkbox_prefix(rest) else {
            warnings.push(format!(
                "Dòng {line_no} trong tasks.md không khớp định dạng task và đã được bỏ qua."
            ));
            continue;
        };

        let ordinal = raw_tasks.len() + 1;
        let (id, after_id) = parse_task_id_prefix(after_box, ordinal);
        let (title, depends_on) = split_depends_suffix(after_id);
        if title.is_empty() {
            warnings.push(format!(
                "Dòng {line_no} trong tasks.md thiếu tiêu đề task và đã được bỏ qua."
            ));
            continue;
        }

        while indent_stack
            .last()
            .is_some_and(|(stack_indent, _)| *stack_indent + 2 > indent)
        {
            indent_stack.pop();
        }
        let parent_id = indent_stack.last().map(|(_, parent)| parent.clone());
        indent_stack.push((indent, id.clone()));

        raw_tasks.push(RawTask {
            id,
            title,
            checked,
            depends_on,
            parent_id,
        });
    }

    // Propagate completion only along outgoing edges. Missing dependencies
    // and cycles never reach zero. Keep file order when emitting the result.
    let mut done_flags = vec![false; raw_tasks.len()];
    let mut remaining = vec![0; raw_tasks.len()];
    let mut dependents: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut ready = Vec::new();
    for (idx, task) in raw_tasks.iter().enumerate() {
        if !task.checked {
            continue;
        }
        remaining[idx] = task.depends_on.len();
        if remaining[idx] == 0 {
            ready.push(idx);
        }
        for dep in &task.depends_on {
            dependents.entry(dep).or_default().push(idx);
        }
    }
    while let Some(idx) = ready.pop() {
        done_flags[idx] = true;
        // Each ID releases its edges only once, even in a file with repeated IDs.
        if let Some(children) = dependents.remove(raw_tasks[idx].id.as_str()) {
            for child in children {
                remaining[child] -= 1;
                if remaining[child] == 0 {
                    ready.push(child);
                }
            }
        }
    }

    let mut tasks = Vec::with_capacity(raw_tasks.len());
    let mut blocked_ids = Vec::new();
    for (idx, raw) in raw_tasks.into_iter().enumerate() {
        let is_done = done_flags[idx];
        let blocked = raw.checked && !is_done;
        if blocked {
            blocked_ids.push(raw.id.clone());
        }
        tasks.push(SpecTask {
            id: raw.id,
            title: raw.title,
            status: if is_done {
                SpecTaskStatus::Done
            } else {
                SpecTaskStatus::Pending
            },
            blocked,
            depends_on: raw.depends_on,
            parent_id: raw.parent_id,
        });
    }

    if !blocked_ids.is_empty() {
        warnings.push(format!(
            "Các task đánh dấu [x] nhưng phụ thuộc chưa hoàn thành nên bị ghi nhận chưa xong (blocked): {}",
            blocked_ids.join(", ")
        ));
    }

    ParsedTasks {
        tasks,
        warnings,
        blocked_ids,
    }
}

/// Counts markdown checkbox items (`- [ ]` / `- [x]`) in a document.
#[must_use]
pub fn count_markdown_tasks(markdown: &str) -> usize {
    markdown
        .lines()
        .filter(|line| parse_checkbox_prefix(line.trim_start()).is_some())
        .count()
}

/// Extracts the first balanced `<proposed_plan>…</proposed_plan>` block from
/// assistant text. Returns `None` when absent, unclosed, or empty.
/// Returns `Some((stripped_assistant_text, plan_body))` when found.
#[must_use]
pub fn extract_proposed_plan_tag(text: &str) -> Option<(String, String)> {
    const OPEN: &str = "<proposed_plan>";
    const CLOSE: &str = "</proposed_plan>";
    let open_start = text.find(OPEN)?;
    let content_start = open_start + OPEN.len();
    let close_rel = text[content_start..].find(CLOSE)?;
    let close_start = content_start + close_rel;
    let close_end = close_start + CLOSE.len();

    let inner = text[content_start..close_start].trim();
    if inner.is_empty() {
        return None;
    }

    let before = text[..open_start].trim_end();
    let after = text[close_end..].trim_start();
    let stripped = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_string(),
        (true, false) => after.to_string(),
        (false, false) => format!("{before}\n\n{after}"),
    };
    Some((stripped, inner.to_string()))
}

fn leading_indent_spaces(line: &str) -> usize {
    let mut spaces = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => spaces += 1,
            '\t' => spaces += 2,
            _ => break,
        }
    }
    spaces
}

fn leading_whitespace_bytes(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn parse_checkbox_prefix(trimmed_start: &str) -> Option<(bool, &str)> {
    let after_bullet = trimmed_start
        .strip_prefix("- ")
        .or_else(|| trimmed_start.strip_prefix("* "))?;
    if let Some(rest) = after_bullet.strip_prefix("[ ]") {
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        Some((false, rest.trim()))
    } else if let Some(rest) = after_bullet
        .strip_prefix("[x]")
        .or_else(|| after_bullet.strip_prefix("[X]"))
    {
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        Some((true, rest.trim()))
    } else {
        None
    }
}

fn parse_task_id_prefix(text: &str, ordinal: usize) -> (String, &str) {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix('T') {
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len > 0 {
            let id_end = 1 + digits_len;
            let after_digits = &trimmed[id_end..];
            if let Some(after_sep) = after_digits
                .strip_prefix(' ')
                .or_else(|| after_digits.strip_prefix(": "))
                .or_else(|| after_digits.strip_prefix(". "))
            {
                return (trimmed[..id_end].to_string(), after_sep.trim());
            }
        }
    }
    (format!("T{ordinal}"), trimmed)
}

fn split_depends_suffix(text: &str) -> (String, Vec<String>) {
    let trimmed = text.trim();
    if !trimmed.ends_with(')') {
        return (trimmed.to_string(), Vec::new());
    }
    let Some(open_paren) = trimmed.rfind('(') else {
        return (trimmed.to_string(), Vec::new());
    };
    let inside = &trimmed[open_paren + 1..trimmed.len() - 1];
    let Some((key, value)) = inside.split_once(':') else {
        return (trimmed.to_string(), Vec::new());
    };
    if !key.trim().eq_ignore_ascii_case("depends") {
        return (trimmed.to_string(), Vec::new());
    }
    let deps: Vec<String> = value
        .split([',', ' '])
        .map(str::trim)
        .filter(|dep| !dep.is_empty())
        .map(str::to_string)
        .collect();
    let title = trimmed[..open_paren].trim_end().to_string();
    (title, deps)
}

fn load_spec_tasks_if_present(workspace: &Workspace, spec_id: &str) -> Vec<SpecTask> {
    let Ok((tasks_abs, _)) = resolve_spec_target(workspace, spec_id, SpecFile::Tasks) else {
        return Vec::new();
    };
    let Ok(markdown) = fs::read_to_string(&tasks_abs) else {
        return Vec::new();
    };
    load_tasks_with_state(workspace, spec_id, &markdown)
}

fn load_tasks_with_state(workspace: &Workspace, spec_id: &str, markdown: &str) -> Vec<SpecTask> {
    let state_path = spec_state_path(workspace, spec_id);
    if let Ok(raw) = fs::read_to_string(&state_path)
        && let Ok(state) = serde_json::from_str::<PersistedSpecState>(&raw)
        && state.tasks_markdown == markdown
    {
        return state.tasks;
    }
    parse_tasks_md(markdown).tasks
}

fn save_spec_state(
    workspace: &Workspace,
    spec_id: &str,
    markdown: &str,
    tasks: &[SpecTask],
) -> Result<(), String> {
    let state_path = spec_state_path(workspace, spec_id);
    let payload = PersistedSpecState {
        tasks_markdown: markdown.to_string(),
        tasks: tasks.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|error| format!("Không mã hóa được trạng thái spec: {error}"))?;
    write_atomic(&state_path, &bytes)
}

fn spec_state_path(workspace: &Workspace, spec_id: &str) -> PathBuf {
    workspace
        .root()
        .join(".windagent")
        .join("specs")
        .join(spec_id)
        .join(SPEC_STATE_FILE)
}

fn sync_tasks_markdown_checkboxes(markdown: &str, tasks: &[SpecTask]) -> String {
    let status_by_id: HashMap<&str, SpecTaskStatus> = tasks
        .iter()
        .map(|task| (task.id.as_str(), task.status))
        .collect();
    let mut ordinal = 0usize;
    let mut out_lines: Vec<String> = Vec::new();
    for raw_line in markdown.lines() {
        let line = raw_line.trim_end_matches('\r');
        let ws_bytes = leading_whitespace_bytes(line);
        let rest = &line[ws_bytes..];
        if let Some((_, after_box)) = parse_checkbox_prefix(rest) {
            ordinal += 1;
            let (id, _) = parse_task_id_prefix(after_box, ordinal);
            if let Some(status) = status_by_id.get(id.as_str()) {
                let mark = if *status == SpecTaskStatus::Done {
                    'x'
                } else {
                    ' '
                };
                let bullet = if rest.starts_with("* ") { "* " } else { "- " };
                out_lines.push(format!("{}{bullet}[{mark}] {after_box}", &line[..ws_bytes]));
                continue;
            }
        }
        out_lines.push(line.to_string());
    }
    let mut rendered = out_lines.join("\n");
    if markdown.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

fn render_tasks_markdown(tasks: &[SpecTask]) -> String {
    let mut out = String::new();
    for task in tasks {
        let mark = if task.status == SpecTaskStatus::Done {
            'x'
        } else {
            ' '
        };
        let indent = if task.parent_id.is_some() { "  " } else { "" };
        if task.depends_on.is_empty() {
            out.push_str(&format!("{indent}- [{mark}] {} {}\n", task.id, task.title));
        } else {
            out.push_str(&format!(
                "{indent}- [{mark}] {} {} (depends: {})\n",
                task.id,
                task.title,
                task.depends_on.join(", ")
            ));
        }
    }
    out
}

/// Atomically writes `bytes` to `destination` via a sibling temp file +
/// `sync_all` + `fs::rename`.
pub fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = destination.parent().ok_or_else(|| {
        format!(
            "Đường dẫn không có thư mục cha: {}",
            path_string(destination)
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Không tạo được thư mục {}: {error}", path_string(parent)))?;
    let temp_name = format!(
        ".tmp-{}-{}.part",
        destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plan".to_string()),
        uuid::Uuid::new_v4()
    );
    let temp_path = parent.join(temp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Không ghi được tệp tạm: {error}"));
    }
    if let Err(error) = fs::rename(&temp_path, destination) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "Không đổi tên tệp tạm sang {}: {error}",
            path_string(destination)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use windagent_store::ProfileRoot;
    use windagent_workspace::registry::WorkspaceRegistry;

    fn test_workspace() -> (tempfile::TempDir, Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let ws = registry.open(&repo).expect("open workspace");
        (dir, ws)
    }

    #[test]
    fn ulid_is_26_crockford_base32_chars() {
        let id1 = new_ulid();
        let id2 = new_ulid();
        assert_eq!(id1.len(), 26);
        assert_eq!(id2.len(), 26);
        assert_ne!(id1, id2);
        for id in [&id1, &id2] {
            assert!(
                id.bytes().all(|b| CROCKFORD_BASE32.contains(&b)),
                "invalid char in {id}"
            );
        }
        assert!(id1[..10] <= id2[..10]);
    }

    #[test]
    fn spec_id_validation_and_slug_derivation() {
        let (_dir, ws) = test_workspace();
        assert!(validate_spec_id("plan-mode-v1").is_ok());
        assert!(validate_spec_id("a").is_ok());
        assert!(validate_spec_id("").is_err());
        assert!(validate_spec_id("-leading").is_err());
        assert!(validate_spec_id("trailing-").is_err());
        assert!(validate_spec_id("UPPER").is_err());
        assert!(validate_spec_id("../escape").is_err());
        assert!(validate_spec_id("a/b").is_err());
        assert!(validate_spec_id("con").is_err());
        assert!(validate_spec_id(&"a".repeat(49)).is_err());

        let first = derive_spec_id(&ws, "# Chế độ Plan & Spec\n\nChi tiết");
        assert_eq!(first, "che-do-plan-spec");
        fs::create_dir_all(ws.root().join(".windagent/specs").join(&first)).expect("mkdir");
        let second = derive_spec_id(&ws, "# Chế độ Plan & Spec\n\nChi tiết");
        assert_eq!(second, "che-do-plan-spec-2");
    }

    #[test]
    fn checked_tasks_resolve_forward_edges_but_cycles_and_missing_ids_stay_blocked() {
        let parsed = parse_tasks_md(
            "- [x] T1 Join (depends: T2, T3, T3)\n\
             - [x] T2 Left (depends: T4)\n\
             - [x] T3 Right (depends: T4)\n\
             - [x] T4 Root\n\
             - [x] T5 Cycle (depends: T6)\n\
             - [x] T6 Cycle (depends: T5)\n\
             - [x] T7 Unknown (depends: T99)\n\
             - [x] T8 Child (depends: T7)\n\
             - [x] T9 Self (depends: T9)",
        );
        assert_eq!(parsed.tasks.len(), 9);
        assert!(
            parsed.tasks[..4]
                .iter()
                .all(|task| task.status == SpecTaskStatus::Done)
        );
        assert_eq!(parsed.blocked_ids, ["T5", "T6", "T7", "T8", "T9"]);
        assert!(
            parsed.tasks[4..]
                .iter()
                .all(|task| task.blocked && task.status == SpecTaskStatus::Pending)
        );
    }

    #[test]
    fn parse_tasks_handles_depends_nesting_malformed_and_blocked_checked() {
        let md = "\
# Tasks

- [ ] T1 Khảo sát module đích
  - [ ] T2 Đọc vòng lặp
- [x] T3 Sửa A (depends: T1)
- [x] T4 Kiểm thử (depends: T3)
not a task line
";
        let parsed = parse_tasks_md(md);
        assert_eq!(parsed.tasks.len(), 4);
        assert_eq!(parsed.tasks[0].id, "T1");
        assert_eq!(parsed.tasks[0].status, SpecTaskStatus::Pending);
        assert!(!parsed.tasks[0].blocked);
        assert_eq!(parsed.tasks[0].parent_id, None);

        assert_eq!(parsed.tasks[1].id, "T2");
        assert_eq!(parsed.tasks[1].parent_id.as_deref(), Some("T1"));

        assert_eq!(parsed.tasks[2].id, "T3");
        assert_eq!(parsed.tasks[2].status, SpecTaskStatus::Pending);
        assert!(parsed.tasks[2].blocked);
        assert_eq!(parsed.tasks[2].depends_on, vec!["T1"]);

        assert_eq!(parsed.tasks[3].id, "T4");
        assert_eq!(parsed.tasks[3].status, SpecTaskStatus::Pending);
        assert!(parsed.tasks[3].blocked);
        assert_eq!(parsed.tasks[3].depends_on, vec!["T3"]);

        assert_eq!(parsed.blocked_ids, vec!["T3", "T4"]);
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.contains("T3") && w.contains("T4")),
            "expected blocked warning: {:?}",
            parsed.warnings
        );
        assert!(
            parsed.warnings.iter().any(|w| w.contains("Dòng 7")),
            "expected malformed line warning: {:?}",
            parsed.warnings
        );
    }

    #[test]
    fn proposed_plan_tag_extraction_handles_balanced_and_unclosed() {
        let text = "Intro\n<proposed_plan>\n# My Plan\n- [ ] Step 1\n</proposed_plan>\nOutro";
        let (stripped, body) = extract_proposed_plan_tag(text).expect("extracted");
        assert_eq!(stripped, "Intro\n\nOutro");
        assert_eq!(body, "# My Plan\n- [ ] Step 1");

        let unclosed = "Intro\n<proposed_plan>\n# Incomplete";
        assert!(extract_proposed_plan_tag(unclosed).is_none());

        let empty = "<proposed_plan>   </proposed_plan>";
        assert!(extract_proposed_plan_tag(empty).is_none());
    }

    #[test]
    fn write_plan_enforces_128_kib_limit_and_rejects_disallowed_spec_files() {
        let (_dir, ws) = test_workspace();
        let oversized = "a".repeat(MAX_WRITE_PLAN_BYTES + 1);
        assert!(write_plan_file(&ws, Some("Big"), &oversized).is_err());
        assert!(write_spec_file(&ws, Some("demo"), SpecFile::Design, &oversized).is_err());
        assert!(SpecFile::parse("other.md").is_err());
        assert!(SpecFile::parse("../tasks.md").is_err());
        assert!(SpecFile::parse("tasks.md").is_ok());
        assert!(SpecFile::parse("requirements").is_ok());
    }
}
