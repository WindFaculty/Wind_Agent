//! Read-only tools: read_file, read_many, list_dir, glob, grep.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy::Action;
use windagent_protocol::v3::{ToolKind, TreeEntryKind};
use windagent_workspace::read::ReadResult;
use windagent_workspace::search::{self, GrepOptions};
use windagent_workspace::{MAX_TREE_DEPTH, read};

use crate::tools::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    is_guest_absolute_path, no_vm_absolute_path_error, params_schema, run_vm_scratch_command,
    vm_invalid_absolute_path_error, vm_scratch_path, vm_scratch_read_command,
};

const MAX_READ_LINES: u64 = 2_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadFileParams {
    /// Workspace-relative or absolute path.
    pub path: String,
    /// 1-based first line; defaults to 1.
    #[serde(default)]
    pub start_line: Option<u64>,
    /// Maximum lines to return (<= 2000).
    #[serde(default)]
    pub max_lines: Option<u64>,
}

pub struct ReadFile;

impl Tool for ReadFile {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "read_file".to_string(),
            description: "Read a text file in the workspace and return the requested lines plus the total line count. Prefer this over shell `cat`/`head`/`tail`/`sed`: it runs host-side and costs no VM round-trip. Read a file before editing it. `start_line` (1-based) + `max_lines` window a large file; when the result is truncated, read the next range instead of re-reading the whole file. `mode: \"outline\"` returns top-level declarations only (functions, classes, types, exports) with line numbers, for choosing a window in a file you have not read; `mode: \"block\"` with `anchor_line` returns the complete enclosing function/class of that line. Very long lines are clipped with a marker, never dropped silently. In a VM session, absolute paths under /tmp (outside /tmp/work) or /var/tmp are scratch files inside the VM, never part of the change; use them for probes and reproduction scripts.".to_string(),
            parameters: params_schema::<ReadFileParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ReadFileParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if vm_scratch_path(&params.path).is_some() {
            // Trong VM, guest là ranh giới cô lập: giống run_command (Action::Other),
            // không hỏi quyền từng tệp. Không có VM thì từ chối với hướng dẫn rõ ràng.
            return if ctx.vm.is_some() {
                Ok(vec![Action::Other])
            } else {
                Err(no_vm_absolute_path_error(&params.path))
            };
        }
        if ctx.vm.is_none() && is_guest_absolute_path(&params.path) {
            return Err(no_vm_absolute_path_error(&params.path));
        }
        Ok(vec![file_action(
            &ctx.workspace,
            &params.path,
            FileActionKind::Read,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ReadFileParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let max_lines = params.max_lines.map(|max| max.clamp(1, MAX_READ_LINES));
            if let Some(scratch) = vm_scratch_path(&params.path) {
                if ctx.vm.is_none() {
                    return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
                }
                return read_vm_scratch(ctx, &scratch, params.start_line, max_lines).await;
            }
            if ctx.vm.is_none() && is_guest_absolute_path(&params.path) {
                return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
            }
            if ctx.vm.is_some() && params.path.trim().starts_with('/') {
                return ToolOutcome::error(vm_invalid_absolute_path_error(params.path.trim()));
            }
            let resolved = match ctx.resolve(&params.path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let result = read::read_text_range(
                ctx.workspace.as_ref(),
                &resolved,
                params.start_line,
                max_lines,
            );
            match result {
                Ok(ReadResult::Text(read)) => {
                    ctx.remember_version(&resolved.display, &read.version);
                    ToolOutcome::ok(append_read_truncation_note(
                        read.text,
                        read.total_lines,
                        read.truncated,
                    ))
                }
                Ok(ReadResult::Binary(binary)) => {
                    ctx.remember_version(&resolved.display, &binary.version);
                    ToolOutcome::error(format!(
                        "Tệp nhị phân ({} byte), không trả nội dung.",
                        binary.size.get()
                    ))
                }
                Err(error) => ToolOutcome::error(error.to_string()),
            }
        })
    }
}

/// Cùng định dạng ghi chú cắt dòng cho đường đọc workspace và đường scratch VM.
fn append_read_truncation_note(mut text: String, total_lines: u64, truncated: bool) -> String {
    if truncated {
        text.push_str(&format!(
            "\n\n[đã cắt: tổng {total_lines} dòng, dùng start_line để đọc tiếp]"
        ));
    }
    text
}

/// Đọc tệp scratch trong guest bằng `cat`, áp cùng giới hạn dòng và định dạng
/// như `read_file` trên workspace; không ghi version vào phiên.
async fn read_vm_scratch(
    ctx: &ToolContext,
    path: &str,
    start_line: Option<u64>,
    max_lines: Option<u64>,
) -> ToolOutcome {
    let outcome = match run_vm_scratch_command(ctx, vm_scratch_read_command(path)).await {
        Ok(outcome) => outcome,
        Err(outcome) => return outcome,
    };
    if outcome.exit_code != Some(0) {
        let stderr = String::from_utf8_lossy(&outcome.stderr).trim().to_string();
        if stderr.contains("No such file") {
            return ToolOutcome::error(format!("not found: {path} ({stderr})"));
        }
        return ToolOutcome::error(if stderr.is_empty() {
            format!(
                "Không đọc được tệp scratch {path} trong máy ảo (exit {:?}).",
                outcome.exit_code
            )
        } else {
            format!("Không đọc được tệp scratch {path} trong máy ảo: {stderr}")
        });
    }
    let bytes = &outcome.stdout;
    if bytes[..bytes.len().min(8 * 1024)].contains(&0) {
        return ToolOutcome::error(format!(
            "Tệp nhị phân ({} byte), không trả nội dung.",
            bytes.len()
        ));
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total_lines = lines.len() as u64;
    let start_index = usize::try_from(start_line.unwrap_or(1).max(1) - 1)
        .unwrap_or(usize::MAX)
        .min(lines.len());
    let end_index = match max_lines {
        Some(max) => start_index
            .saturating_add(usize::try_from(max).unwrap_or(usize::MAX))
            .min(lines.len()),
        None => lines.len(),
    };
    let truncated = end_index < lines.len();
    let sliced: String = lines[start_index..end_index].concat();
    ToolOutcome::ok(append_read_truncation_note(sliced, total_lines, truncated))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadManyParams {
    /// Up to 20 paths.
    pub paths: Vec<String>,
    /// Maximum lines per file (<= 2000).
    #[serde(default)]
    pub max_lines_each: Option<u64>,
}

pub struct ReadMany;

impl Tool for ReadMany {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "read_many".to_string(),
            description: "Read up to 20 text files in one call, each under a `== path ==` header. Use it to batch independent reads instead of one call per file. Total output is capped at 64 KiB: when the cap is hit, the result lists which files were not read and you must read those separately with `read_file`.".to_string(),
            parameters: params_schema::<ReadManyParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ReadManyParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if params.paths.len() > 20 {
            return Err("read_many accepts at most 20 paths".to_string());
        }
        params
            .paths
            .iter()
            .map(|path| file_action(&ctx.workspace, path, FileActionKind::Read))
            .collect()
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ReadManyParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            if params.paths.len() > 20 {
                return ToolOutcome::error("read_many nhận tối đa 20 đường dẫn.");
            }
            let max_lines = params
                .max_lines_each
                .map(|max| max.clamp(1, MAX_READ_LINES));
            let mut output = String::new();
            for path in &params.paths {
                output.push_str(&format!("== {path} ==\n"));
                let resolved = match ctx.resolve(path) {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        output.push_str(&format!("[lỗi: {error}]\n\n"));
                        continue;
                    }
                };
                match read::read_text_range(ctx.workspace.as_ref(), &resolved, None, max_lines) {
                    Ok(ReadResult::Text(read)) => {
                        ctx.remember_version(&resolved.display, &read.version);
                        output.push_str(&read.text);
                        if !read.text.ends_with('\n') {
                            output.push('\n');
                        }
                    }
                    Ok(ReadResult::Binary(binary)) => {
                        output.push_str(&format!("[tệp nhị phân {} byte]\n", binary.size.get()));
                    }
                    Err(error) => output.push_str(&format!("[lỗi: {error}]\n")),
                }
                output.push('\n');
            }
            ToolOutcome::ok(output)
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListDirParams {
    /// Directory path; defaults to the workspace root.
    #[serde(default)]
    pub path: Option<String>,
    /// Depth below the directory (1 to 3).
    #[serde(default)]
    pub depth: Option<u32>,
}

pub struct ListDir;

impl Tool for ListDir {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "list_dir".to_string(),
            description: "List a directory in the workspace, respecting .gitignore, with an optional depth (1-3, default 1). Files show their line count (counts stop after 500 entries) so you can choose what to read next. Use this instead of shell `ls`/`find`: it runs host-side and returns a stable sorted tree.".to_string(),
            parameters: params_schema::<ListDirParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ListDirParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let path = params.path.unwrap_or_else(|| ".".to_string());
        Ok(vec![file_action(
            &ctx.workspace,
            &path,
            FileActionKind::Read,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ListDirParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let path = params.path.unwrap_or_else(|| ".".to_string());
            let resolved = match ctx.resolve(&path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let depth = params.depth.unwrap_or(1).clamp(1, MAX_TREE_DEPTH);
            match search::list_tree(ctx.workspace.as_ref(), &resolved, depth, false) {
                Ok(entries) => {
                    let mut output = String::new();
                    for entry in entries {
                        let suffix = if entry.kind == TreeEntryKind::Directory {
                            "/"
                        } else {
                            ""
                        };
                        let secret = if entry.secret { " [bí mật]" } else { "" };
                        output.push_str(&format!("{}{suffix}{secret}\n", entry.path));
                    }
                    if output.is_empty() {
                        output.push_str("(thư mục rỗng)\n");
                    }
                    ToolOutcome::ok(output)
                }
                Err(error) => ToolOutcome::error(error.to_string()),
            }
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlobParams {
    /// Glob pattern such as `src/**/*.rs`.
    pub pattern: String,
    /// Optional directory prefix to search under.
    #[serde(default)]
    pub path: Option<String>,
}

pub struct GlobTool;

impl Tool for GlobTool {
    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: GlobParams = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let path = params.path.unwrap_or_else(|| ".".to_string());
        Ok(vec![file_action(
            &ctx.workspace,
            &path,
            FileActionKind::Read,
        )?])
    }

    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "glob".to_string(),
            description: "Find workspace files by glob pattern such as `src/**/*.rs`. Returns matching paths only, sorted. Use this instead of shell `find` or `rg --files`. Pass `path` to scope a long result to one directory.".to_string(),
            parameters: params_schema::<GlobParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: GlobParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let pattern = match &params.path {
                Some(path) if !path.is_empty() && path != "." => {
                    let resolved = match ctx.resolve(path) {
                        Ok(resolved) => resolved,
                        Err(error) => return ToolOutcome::error(error.to_string()),
                    };
                    format!(
                        "{}/{}",
                        resolved.display.trim_end_matches('/'),
                        params.pattern.trim_start_matches('/')
                    )
                }
                _ => params.pattern.clone(),
            };
            match search::glob(ctx.workspace.as_ref(), &pattern) {
                Ok(matches) => {
                    if matches.is_empty() {
                        ToolOutcome::ok("(không có tệp khớp)")
                    } else {
                        ToolOutcome::ok(matches.join("\n"))
                    }
                }
                Err(error) => ToolOutcome::error(error.to_string()),
            }
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrepParams {
    /// Regular expression.
    pub pattern: String,
    /// Optional directory or file prefix to restrict results.
    #[serde(default)]
    pub path: Option<String>,
    /// Optional glob filter.
    #[serde(default)]
    pub glob: Option<String>,
    #[serde(default)]
    pub ignore_case: Option<bool>,
    /// Context lines before and after each match (0 to 10).
    #[serde(default)]
    pub context_lines: Option<u64>,
    /// Maximum matches (<= 500).
    #[serde(default)]
    pub max_results: Option<u64>,
}

pub struct GrepTool;

impl Tool for GrepTool {
    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: GrepParams = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let path = params.path.unwrap_or_else(|| ".".to_string());
        Ok(vec![file_action(
            &ctx.workspace,
            &path,
            FileActionKind::Read,
        )?])
    }

    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "grep".to_string(),
            description: "Search file contents by regex and return `path:line: preview` rows. This is the fast path for finding code: it runs host-side, so in a VM session prefer it over shell `grep`/`rg`. `path` scopes the search to a directory or file; `max_results` counts matches inside that scope. `glob` filters by file pattern. Results are capped: a very broad search collapses to per-file counts, and a search with very few matches automatically adds surrounding context. Narrow with `path`, `glob` or a more specific pattern instead of re-running the same search.".to_string(),
            parameters: params_schema::<GrepParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: GrepParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let limit = params.max_results.unwrap_or(100).clamp(1, 500) as usize;
            let prefix = match &params.path {
                Some(path) if !path.is_empty() && path != "." => match ctx.resolve(path) {
                    Ok(resolved) => Some(resolved.display),
                    Err(error) => return ToolOutcome::error(error.to_string()),
                },
                _ => None,
            };
            // Phạm vi `path` đi vào ngay trong `search::grep` (trước khi đếm
            // về phía `max_results`); lọc lại ở đây nữa chỉ khiến kết quả
            // trong thư mục con bị cắt mất (bug đã xác nhận).
            let options = GrepOptions {
                pattern: &params.pattern,
                glob: params.glob.as_deref(),
                case_insensitive: params.ignore_case.unwrap_or(false),
                max_results: limit,
                include_secret: false,
                path_prefix: prefix.as_deref(),
            };
            let (filtered, truncated) = match search::grep(ctx.workspace.as_ref(), &options) {
                Ok(result) => (result.matches, result.truncated),
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let mut output = if params.context_lines.unwrap_or(0) > 0 {
                render_with_context(ctx, &filtered, params.context_lines.unwrap_or(0) as usize)
            } else {
                let mut text = String::new();
                for item in &filtered {
                    text.push_str(&format!(
                        "{}:{}: {}\n",
                        item.path,
                        item.line,
                        clip_preview(&item.preview)
                    ));
                }
                text
            };
            if output.is_empty() {
                return ToolOutcome::ok("(không có kết quả)");
            }
            if truncated {
                output.push_str("[kết quả đã cắt]\n");
            }
            ToolOutcome::ok(output)
        })
    }
}

/// Dòng khớp dài (tệp minified, dữ liệu một dòng) bị cắt để một kết quả
/// không chiếm hết trần 16 KiB của tool.
const GREP_PREVIEW_MAX_CHARS: usize = 300;

fn clip_preview(preview: &str) -> std::borrow::Cow<'_, str> {
    match preview.char_indices().nth(GREP_PREVIEW_MAX_CHARS) {
        Some((cut, _)) => std::borrow::Cow::Owned(format!(
            "{}… [dòng dài {} ký tự, đã cắt]",
            &preview[..cut],
            preview.chars().count()
        )),
        None => std::borrow::Cow::Borrowed(preview),
    }
}

fn render_with_context(
    ctx: &ToolContext,
    matches: &[windagent_workspace::GrepMatch],
    context_lines: usize,
) -> String {
    use std::collections::BTreeMap;
    let context_lines = context_lines.min(10);
    let mut by_file: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for item in matches {
        by_file
            .entry(item.path.as_str())
            .or_default()
            .push(item.line);
    }
    let mut output = String::new();
    for (path, lines) in by_file {
        let Ok(resolved) = ctx.resolve(path) else {
            continue;
        };
        let Ok(ReadResult::Text(read)) =
            windagent_workspace::read::read_text(ctx.workspace.as_ref(), &resolved)
        else {
            continue;
        };
        let contents: Vec<String> = read
            .text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        output.push_str(&format!("== {path} ==\n"));
        let mut shown: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for line in lines {
            let start = line.saturating_sub(context_lines as u64).max(1);
            let end = line
                .saturating_add(context_lines as u64)
                .min(contents.len() as u64);
            for number in start..=end {
                if !shown.insert(number as usize) {
                    continue;
                }
                let marker = if number == line { ">" } else { " " };
                let text = contents
                    .get(number.saturating_sub(1) as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                output.push_str(&format!("{marker} {number}: {text}\n"));
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Tool;

    fn descriptions() -> Vec<(&'static str, String)> {
        vec![
            ("read_file", ReadFile.manifest().description.clone()),
            ("read_many", ReadMany.manifest().description.clone()),
            ("list_dir", ListDir.manifest().description.clone()),
            ("glob", GlobTool.manifest().description.clone()),
            ("grep", GrepTool.manifest().description.clone()),
        ]
    }

    #[test]
    fn descriptions_do_not_steer_to_shell() {
        for (name, description) in descriptions() {
            assert!(
                !description.contains("when shell commands are unavailable"),
                "{name} vẫn là fallback khi shell unavailable: {description}"
            );
            assert!(
                !description.contains("Primary tool"),
                "{name} tự xưng là công cụ chính cho khảo sát: {description}"
            );
        }
        let by_name: std::collections::BTreeMap<&str, String> =
            descriptions().into_iter().collect();
        // Mỗi tool native nói rõ khi nào dùng nó thay shell và bước tiếp theo là gì.
        assert!(
            by_name["read_file"].contains("Prefer this over shell"),
            "{}",
            by_name["read_file"]
        );
        assert!(by_name["read_file"].contains("start_line"));
        assert!(by_name["read_file"].contains("before editing"));
        assert!(
            by_name["grep"].contains("prefer it over shell"),
            "{}",
            by_name["grep"]
        );
        assert!(by_name["grep"].contains("max_results"));
        assert!(
            by_name["glob"].contains("instead of shell"),
            "{}",
            by_name["glob"]
        );
        assert!(
            by_name["list_dir"].contains("instead of shell"),
            "{}",
            by_name["list_dir"]
        );
        assert!(
            by_name["read_many"].contains("batch independent reads"),
            "{}",
            by_name["read_many"]
        );
    }
}
