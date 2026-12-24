//! Read-only tools: read_file, read_many, list_dir, glob, grep.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;
use windagent_workspace::read::ReadResult;
use windagent_workspace::search::{self, GrepOptions};
use windagent_workspace::{MAX_TREE_DEPTH, read};
use windagent_workspace_api::TreeEntryKind;

use crate::tool_api::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    is_guest_absolute_path, no_vm_absolute_path_error, params_schema, run_vm_scratch_command,
    truncate_bytes, vm_invalid_absolute_path_error, vm_scratch_path, vm_scratch_read_command,
};

const MAX_READ_LINES: u64 = 2_000;
const SLICE_MAX_BYTES: usize = 96 * 1024;
const SLICE_LINE_MAX_CHARS: usize = 2_000;
const OUTLINE_MAX_ROWS: usize = 400;
const OUTLINE_MAX_BYTES: usize = 8 * 1024;
const READ_MANY_MAX_BYTES: usize = 64 * 1024;
const LIST_DIR_COUNT_LIMIT: usize = 500;
const LIST_DIR_COUNT_FILE_MAX_BYTES: u64 = 1024 * 1024;
const GREP_BROAD_THRESHOLD: usize = 150;
const GREP_RENDER_MAX_BYTES: usize = 12 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadMode {
    Slice,
    Outline,
    Block,
}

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
    /// `slice` (default), `outline` (signatures only) or `block` (enclosing declaration).
    #[serde(default)]
    pub mode: Option<ReadMode>,
    /// 1-based line inside the declaration `mode: "block"` should return.
    #[serde(default)]
    pub anchor_line: Option<u64>,
}

pub struct ReadFile;

impl Tool for ReadFile {
    fn description_in(&self, profile: crate::tool_api::ToolProfile, vm: bool) -> String {
        let full = &self.manifest_for(profile).description;
        if vm {
            return full.clone();
        }
        crate::tool_api::host_description(
            full,
            &[
                (" and costs no VM round-trip", ""),
                (
                    " In a VM session, absolute paths under /tmp (outside /tmp/work) or /var/tmp are scratch files inside the VM, never part of the change; use them for probes and reproduction scripts.",
                    "",
                ),
            ],
        )
    }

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
            // Trong VM hoặc guest-runtime, guest là ranh giới cô lập: giống
            // run_command (Action::Other), không hỏi quyền từng tệp.
            return if ctx.vm.is_some() || ctx.session.is_guest_mode() {
                Ok(vec![Action::Other])
            } else {
                Err(no_vm_absolute_path_error(&params.path))
            };
        }
        if ctx.vm.is_none() && !ctx.session.is_guest_mode() && is_guest_absolute_path(&params.path)
        {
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
            let mode = params.mode.unwrap_or(ReadMode::Slice);
            if mode == ReadMode::Block {
                match params.anchor_line {
                    Some(anchor) if anchor >= 1 => {}
                    _ => {
                        return ToolOutcome::error(
                            "mode: \"block\" requires anchor_line >= 1 (a line inside the \
                             function/class to return); call read_file with mode: \"outline\" \
                             first if you do not know the line",
                        );
                    }
                }
            }
            let max_lines = params
                .max_lines
                .map(|max| max.clamp(1, MAX_READ_LINES))
                .unwrap_or(MAX_READ_LINES);
            if let Some(scratch) = vm_scratch_path(&params.path) {
                if ctx.session.is_guest_mode() && ctx.vm.is_none() {
                    return read_local_guest_scratch(
                        &scratch,
                        params.start_line,
                        Some(max_lines),
                        mode,
                        params.anchor_line,
                    );
                }
                if ctx.vm.is_none() {
                    return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
                }
                return read_vm_scratch(
                    ctx,
                    &scratch,
                    params.start_line,
                    Some(max_lines),
                    mode,
                    params.anchor_line,
                )
                .await;
            }
            if ctx.vm.is_none()
                && !ctx.session.is_guest_mode()
                && is_guest_absolute_path(&params.path)
            {
                return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
            }
            if ctx.vm.is_some() && params.path.trim().starts_with('/') {
                return ToolOutcome::error(vm_invalid_absolute_path_error(params.path.trim()));
            }
            let resolved = match ctx.resolve(&params.path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            if mode != ReadMode::Slice {
                return read_structured(ctx, &resolved, mode, params.anchor_line);
            }
            let start_line = params.start_line.unwrap_or(1).max(1);
            let result = read::read_text_range(
                ctx.workspace.as_ref(),
                &resolved,
                Some(start_line),
                Some(max_lines),
            );
            match result {
                Ok(ReadResult::Text(read)) => {
                    ctx.remember_version(&resolved.display, &read.version);
                    ToolOutcome::ok(render_slice(
                        &read.text,
                        start_line,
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

/// Cắt một dòng quá dài để một dòng minified không thổi trần đầu ra; luôn kèm
/// dấu hiệu bị cắt, không bao giờ âm thầm bỏ dữ liệu.
pub(super) fn clip_line(line: &str) -> String {
    let total = line.chars().count();
    if total <= SLICE_LINE_MAX_CHARS {
        return line.to_string();
    }
    let mut clipped: String = line.chars().take(SLICE_LINE_MAX_CHARS).collect();
    clipped.push_str(&format!("… [dòng dài {total} ký tự, đã cắt]"));
    clipped
}

/// Dựng cửa sổ slice: giữ nguyên terminator như cũ, cắt từng dòng dài quá
/// 2.000 ký tự, áp trần 96 KiB toàn cục và ghi chú lần đọc tiếp theo chính xác.
fn render_slice(text: &str, start_line: u64, total_lines: u64, truncated: bool) -> String {
    let chunks: Vec<&str> = text.split_inclusive('\n').collect();
    let mut output = String::new();
    let mut shown: u64 = 0;
    let mut byte_truncated = false;
    for (index, raw) in chunks.iter().enumerate() {
        let (body, newline) = match raw.strip_suffix('\n') {
            Some(body) => (body, true),
            None => (*raw, false),
        };
        let (core, carriage) = match body.strip_suffix('\r') {
            Some(core) => (core, true),
            None => (body, false),
        };
        let clipped = clip_line(core);
        let line_len = clipped.len() + usize::from(carriage) + usize::from(newline);
        let more_after = index + 1 < chunks.len() || truncated;
        let reserve = if more_after { 160 } else { 0 };
        if shown > 0 && output.len() + line_len + reserve > SLICE_MAX_BYTES {
            byte_truncated = true;
            break;
        }
        output.push_str(&clipped);
        if carriage {
            output.push('\r');
        }
        if newline {
            output.push('\n');
        }
        shown += 1;
    }
    let has_more = truncated || byte_truncated || shown < chunks.len() as u64;
    if has_more && total_lines > 0 && shown > 0 {
        let end_line = start_line + shown - 1;
        output.push_str(&format!(
            "\n\n[đã cắt: hiển thị dòng {start_line}-{end_line}/{total_lines}; \
             đọc tiếp bằng start_line={}]",
            end_line + 1
        ));
    }
    output
}

/// Đọc toàn bộ tệp (trần 2 MiB) cho các chế độ outline/block.
fn read_structured(
    ctx: &ToolContext,
    resolved: &windagent_workspace::paths::ResolvedPath,
    mode: ReadMode,
    anchor_line: Option<u64>,
) -> ToolOutcome {
    if let Ok(metadata) = std::fs::metadata(&resolved.absolute)
        && metadata.len() > 2 * 1024 * 1024
    {
        return ToolOutcome::error(format!(
            "{} is larger than 2 MiB; use mode: \"slice\" with start_line/max_lines \
             to read a window instead",
            resolved.display
        ));
    }
    match read::read_text(ctx.workspace.as_ref(), resolved) {
        Ok(ReadResult::Text(read)) => {
            ctx.remember_version(&resolved.display, &read.version);
            match mode {
                ReadMode::Outline => ToolOutcome::ok(render_outline(&resolved.display, &read.text)),
                ReadMode::Block => {
                    match render_block(&resolved.display, &read.text, anchor_line.unwrap_or(1)) {
                        Ok(text) => ToolOutcome::ok(text),
                        Err(error) => ToolOutcome::error(error),
                    }
                }
                ReadMode::Slice => {
                    ToolOutcome::ok(render_slice(&read.text, 1, read.total_lines, false))
                }
            }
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
}

/// Đọc tệp scratch trong guest bằng `cat`, áp cùng giới hạn dòng và định dạng
/// như `read_file` trên workspace; không ghi version vào phiên.
async fn read_vm_scratch(
    ctx: &ToolContext,
    path: &str,
    start_line: Option<u64>,
    max_lines: Option<u64>,
    mode: ReadMode,
    anchor_line: Option<u64>,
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
    render_scratch_bytes(
        path,
        &outcome.stdout,
        start_line,
        max_lines,
        mode,
        anchor_line,
    )
}

/// Đọc tệp scratch trực tiếp trên đĩa Linux khi agent chạy bên trong guest-runtime.
fn read_local_guest_scratch(
    path: &str,
    start_line: Option<u64>,
    max_lines: Option<u64>,
    mode: ReadMode,
    anchor_line: Option<u64>,
) -> ToolOutcome {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ToolOutcome::error(format!("not found: {path} ({error})"));
        }
        Err(error) => {
            return ToolOutcome::error(format!("Không đọc được tệp scratch {path}: {error}"));
        }
    };
    render_scratch_bytes(path, &bytes, start_line, max_lines, mode, anchor_line)
}

fn render_scratch_bytes(
    path: &str,
    bytes: &[u8],
    start_line: Option<u64>,
    max_lines: Option<u64>,
    mode: ReadMode,
    anchor_line: Option<u64>,
) -> ToolOutcome {
    if bytes[..bytes.len().min(8 * 1024)].contains(&0) {
        return ToolOutcome::error(format!(
            "Tệp nhị phân ({} byte), không trả nội dung.",
            bytes.len()
        ));
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    match mode {
        ReadMode::Outline => return ToolOutcome::ok(render_outline(path, &text)),
        ReadMode::Block => {
            return match render_block(path, &text, anchor_line.unwrap_or(1)) {
                Ok(rendered) => ToolOutcome::ok(rendered),
                Err(error) => ToolOutcome::error(error),
            };
        }
        ReadMode::Slice => {}
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total_lines = lines.len() as u64;
    let start = start_line.unwrap_or(1).max(1);
    let start_index = usize::try_from(start - 1)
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
    ToolOutcome::ok(render_slice(&sliced, start, total_lines, truncated))
}

/// Một dòng khai báo tìm được trong tệp: số dòng 1-based, tên đã khai báo
/// (nếu có) và chính văn bản dòng đã trim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Declaration {
    pub line: u64,
    pub name: Option<String>,
    pub signature: String,
}

pub(super) fn file_extension(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_ident_start(character: char) -> bool {
    character.is_alphabetic() || character == '_' || character == '$'
}

fn is_ident_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

/// Tách định danh đầu tiên (bỏ qua khoảng trắng và tiền tố raw `r#` của Rust).
fn take_identifier(text: &str) -> Option<(&str, &str)> {
    let text = text
        .trim_start()
        .strip_prefix("r#")
        .unwrap_or(text.trim_start());
    let mut end = None;
    for (index, character) in text.char_indices() {
        let valid = if index == 0 {
            is_ident_start(character)
        } else {
            is_ident_char(character)
        };
        if !valid {
            break;
        }
        end = Some(index + character.len_utf8());
    }
    end.map(|end| (&text[..end], &text[end..]))
}

/// Bỏ các từ bổ trợ đứng trước khai báo (`pub`, `export`, `async`, ...).
/// `static`/`const` không bỏ ở đây vì chúng tự mở đầu một khai báo.
fn strip_modifiers(mut text: &str) -> (&str, bool) {
    let mut stripped = false;
    loop {
        let trimmed = text.trim_start();
        let Some((word, rest)) = take_identifier(trimmed) else {
            return (trimmed, stripped);
        };
        if !matches!(
            word,
            "pub"
                | "public"
                | "private"
                | "protected"
                | "export"
                | "default"
                | "async"
                | "unsafe"
                | "abstract"
                | "final"
                | "override"
                | "virtual"
                | "extern"
                | "declare"
                | "open"
                | "sealed"
                | "data"
                | "inner"
                | "suspend"
                | "operator"
        ) {
            return (trimmed, stripped);
        }
        let mut rest = rest;
        if word == "pub" && rest.trim_start().starts_with('(') {
            // Rust: `pub(crate)`, `pub(in crate::a)`.
            rest = skip_parenthesized(rest.trim_start()).unwrap_or(rest);
        }
        if word == "extern" {
            // `extern "C" fn ...`: bỏ cả literal xâu đi kèm.
            let after = rest.trim_start();
            if let Some(quoted) = after.strip_prefix('"')
                && let Some(close) = quoted.find('"')
            {
                rest = &quoted[close + 1..];
            }
        }
        text = rest;
        stripped = true;
    }
}

const CONTROL_WORDS: &[&str] = &[
    "if", "for", "while", "switch", "catch", "return", "throw", "new", "await", "yield", "sizeof",
    "typeof", "else", "do", "in", "of",
];

/// Tên được khai báo ở đầu dòng, nếu dòng mở đầu một khai báo. Heuristic theo
/// phần mở đầu dòng (đủ dùng cho outline và phân loại định nghĩa): từ khóa
/// `fn`/`func`/`def`/`function`/..., khai báo kiểu, hằng số, và phương thức
/// kiểu Java/C#/TS có hoặc không có kiểu trả về.
pub(super) fn declaration_name(path: &str, raw_line: &str) -> Option<String> {
    let ext = file_extension(path);
    let line = raw_line.trim_start();
    if line.is_empty()
        || line.starts_with('#')
        || line.starts_with("//")
        || line.starts_with("/*")
        || line.starts_with('*')
        || line.starts_with('@')
    {
        return None;
    }
    let (text, had_modifier) = strip_modifiers(line);
    let (word, rest) = take_identifier(text)?;
    match word {
        "fn" | "func" | "function" | "fun" | "def" => {
            if word == "func" && rest.trim_start().starts_with('(') {
                // Phương thức Go: `func (r Recv) Name(...)`.
                let skipped = skip_parenthesized(rest.trim_start())?;
                return take_identifier(skipped).map(|(name, _)| name.to_string());
            }
            if word == "def" {
                // Ruby: `def self.foo`, `def foo=(v)`.
                let token = rest
                    .trim_start()
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()?;
                let token = token.rsplit('.').next()?.trim_end_matches(['=', '?', '!']);
                let (name, _) = take_identifier(token)?;
                return Some(name.to_string());
            }
            return take_identifier(rest).map(|(name, _)| name.to_string());
        }
        "class" | "struct" | "enum" | "interface" | "trait" | "type" | "record" | "protocol"
        | "module" | "object" | "namespace" | "val" | "data" => {
            return take_identifier(rest).map(|(name, _)| name.to_string());
        }
        "const" => {
            let after = rest.trim_start();
            if let Some((_, after_fn)) = take_identifier(after).filter(|(name, _)| *name == "fn") {
                return take_identifier(after_fn).map(|(name, _)| name.to_string());
            }
            return take_identifier(after).map(|(name, _)| name.to_string());
        }
        "static" => {
            // Rust: `static NAME: T = ...` (kèm `mut` tùy chọn).
            let after = rest.trim_start();
            let after = match take_identifier(after) {
                Some(("mut", after_mut)) => after_mut,
                _ => after,
            };
            if ext == "rs"
                && let Some((name, after_name)) = take_identifier(after)
                && matches!(after_name.trim_start().chars().next(), Some(':' | '='))
            {
                return Some(name.to_string());
            }
            // Ngược lại rơi xuống heuristic phương thức bên dưới.
        }
        "var" => return take_identifier(rest).map(|(name, _)| name.to_string()),
        "let"
            if matches!(
                ext.as_str(),
                "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs"
            ) =>
        {
            return take_identifier(rest).map(|(name, _)| name.to_string());
        }
        _ => {}
    }
    if matches!(ext.as_str(), "py" | "pyi" | "rb" | "rs" | "go") {
        return None;
    }
    method_name(text, had_modifier)
}

fn skip_parenthesized(text: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (index, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[index + character.len_utf8()..]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Heuristic phương thức cho các ngôn ngữ kiểu Java/C#/Kotlin/TS/JS: ứng viên
/// là định danh ngay trước `(` đầu tiên, phía trước nó có thể có kiểu trả về.
fn method_name(text: &str, had_modifier: bool) -> Option<String> {
    let paren = text.find('(')?;
    let prefix = text[..paren].trim_end();
    if prefix.contains('=') {
        return None;
    }
    let mut tokens: Vec<&str> = Vec::new();
    let mut rest = prefix;
    while let Some((token, after)) = take_identifier(rest) {
        tokens.push(token);
        rest = after;
        // Bỏ qua các thành phần kiểu không phải định danh (generics, `[]`, `*`).
        rest = rest.trim_start_matches(|c: char| !is_ident_start(c) && !c.is_whitespace());
        if rest.trim_start().is_empty() {
            break;
        }
        rest = rest.trim_start();
        if !rest.starts_with(is_ident_start) && !rest.starts_with("r#") {
            // Còn ký tự lạ (ví dụ `<` của generics): token tiếp theo vẫn là ứng viên.
            if !tokens.is_empty() && rest.contains('(') {
                break;
            }
        }
    }
    let candidate = tokens.last()?;
    if CONTROL_WORDS.contains(candidate) {
        return None;
    }
    let preceding = &tokens[..tokens.len() - 1];
    if preceding.iter().any(|token| CONTROL_WORDS.contains(token)) {
        return None;
    }
    let trimmed = text.trim_end();
    let after_paren = trimmed[paren..].split(')').nth(1).unwrap_or("");
    let declaration_shape = trimmed.ends_with('{')
        || trimmed.ends_with(')')
        || after_paren.trim_start().starts_with(':')
        || after_paren.trim_start().starts_with("throws")
        || after_paren.trim_start().starts_with("where");
    if preceding.is_empty() {
        // `name(...) {` của thân lớp, hoặc có bổ trợ kiểu `public name(...);`
        // (phương thức trừu tượng của interface không bắt đầu bằng lời gọi).
        if declaration_shape || had_modifier {
            return Some(candidate.to_string());
        }
        return None;
    }
    if declaration_shape || had_modifier {
        return Some(candidate.to_string());
    }
    None
}

/// Các dòng outline đưa vào dù không khai báo tên mới: khối `impl` và
/// re-export `pub use`.
fn is_outline_extra(raw_line: &str) -> bool {
    let (text, _) = strip_modifiers(raw_line.trim_start());
    matches!(take_identifier(text), Some(("impl" | "use", _)))
        || raw_line.trim_start().starts_with("export {")
        || raw_line.trim_start().starts_with("export *")
}

/// Mọi dòng khai báo trong tệp, theo thứ tự xuất hiện.
pub(super) fn declarations(path: &str, text: &str) -> Vec<Declaration> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let name = declaration_name(path, line);
        if name.is_none() && !is_outline_extra(line) {
            continue;
        }
        let signature = clip_chars(line.trim(), 200);
        found.push(Declaration {
            line: index as u64 + 1,
            name,
            signature,
        });
    }
    found
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}

/// Cửa sổ outline: chỉ chữ ký khai báo kèm số dòng, trần 400 dòng / 8 KiB.
fn render_outline(path: &str, text: &str) -> String {
    let found = declarations(path, text);
    if found.is_empty() {
        return "(không có khai báo khớp; dùng read_file start_line=... để đọc cửa sổ)".to_string();
    }
    let mut output = String::from("[signatures only - read_file a range for body text]\n");
    let mut capped = false;
    for (index, declaration) in found.iter().enumerate() {
        let row = format!("{}: {}\n", declaration.line, declaration.signature);
        let more = index + 1 < found.len() || found.len() > OUTLINE_MAX_ROWS;
        let reserve = if more || index + 1 >= OUTLINE_MAX_ROWS {
            96
        } else {
            0
        };
        if index >= OUTLINE_MAX_ROWS || output.len() + row.len() + reserve > OUTLINE_MAX_BYTES {
            capped = true;
            break;
        }
        output.push_str(&row);
    }
    if capped {
        output.push_str("... (outline capped; read_file a range for body text)\n");
    }
    output
}

fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Khoảng (start, end) 1-based của khối chứa khai báo/theo thụt lề của nó.
fn declaration_block(
    path: &str,
    lines: &[&str],
    declaration: &Declaration,
) -> Option<(usize, usize)> {
    let ext = file_extension(path);
    let start = (declaration.line as usize).checked_sub(1)?;
    if ext == "py" || ext == "pyi" {
        return python_block(lines, start);
    }
    if ext == "rb" {
        return ruby_block(lines, start);
    }
    brace_block(lines, start)
}

fn python_block(lines: &[&str], start: usize) -> Option<(usize, usize)> {
    let base = indent_len(lines[start]);
    let mut block_start = start;
    while block_start > 0 && lines[block_start - 1].trim_start().starts_with('@') {
        block_start -= 1;
    }
    let mut end = start;
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        if line.trim().is_empty() {
            continue;
        }
        if indent_len(line) > base {
            end = index;
        } else {
            break;
        }
    }
    Some((block_start + 1, end + 1))
}

fn ruby_block(lines: &[&str], start: usize) -> Option<(usize, usize)> {
    let base = indent_len(lines[start]);
    let mut end = start;
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = indent_len(line);
        if indent < base {
            break;
        }
        if indent == base && (trimmed == "end" || trimmed.starts_with("end ")) {
            end = index;
            break;
        }
        end = index;
    }
    Some((start + 1, end + 1))
}

/// short-cut: đếm ngoặc thô theo ký tự (không phân tích chuỗi/comment), đủ cho
/// các ngôn ngữ ngoặc thông thường; nâng cấp khi khối chứa ngoặc trong chuỗi.
fn brace_block(lines: &[&str], start: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut seen_open = false;
    for (index, line) in lines.iter().enumerate().skip(start) {
        for character in line.chars() {
            match character {
                '{' => {
                    depth += 1;
                    seen_open = true;
                }
                '}' if seen_open => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start + 1, index + 1));
                    }
                }
                _ => {}
            }
        }
        if !seen_open && line.contains(';') {
            // Khai báo không thân (prototype/phương thức trừu tượng).
            return None;
        }
    }
    seen_open.then_some((start + 1, lines.len()))
}

/// Khối khai báo bao quanh `anchor_line`, trần 400 dòng.
fn render_block(path: &str, text: &str, anchor_line: u64) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len() as u64;
    if anchor_line < 1 || anchor_line > total {
        return Err(format!(
            "anchor_line {anchor_line} is outside {path} ({total} lines); \
             call read_file with mode: \"outline\" to pick a declaration line"
        ));
    }
    let anchor = anchor_line as usize;
    let mut range = None;
    for declaration in declarations(path, text).iter().rev() {
        if let Some((start, end)) = declaration_block(path, &lines, declaration)
            && (start..=end).contains(&anchor)
        {
            range = Some((start, end));
            break;
        }
    }
    let Some((start, end)) = range else {
        return Err(format!(
            "no enclosing declaration found for line {anchor_line} in {path}; \
             read a window with read_file start_line={anchor_line} instead"
        ));
    };
    let shown_end = end.min(start + 399);
    let mut output = format!("[block lines {start}-{shown_end} of {total}]\n");
    let mut actual_end = shown_end;
    for number in start..=shown_end {
        let clipped = clip_line(lines[number - 1]);
        let reserve = if number < shown_end { 128 } else { 0 };
        if output.len() + clipped.len() + 1 + reserve > SLICE_MAX_BYTES {
            actual_end = number - 1;
            break;
        }
        output.push_str(&clipped);
        output.push('\n');
    }
    if actual_end < start {
        actual_end = start;
        output.push_str(&clip_line(lines[start - 1]));
        output.push('\n');
    }
    if shown_end != actual_end {
        // Đã cắt vì trần byte ngay trong khối 400 dòng đầu.
        output = output.replace(
            &format!("[block lines {start}-{shown_end} of {total}]"),
            &format!("[block lines {start}-{actual_end} of {total}]"),
        );
    }
    if actual_end < end {
        output.push_str(&format!(
            "\n[đã cắt: hiển thị dòng {start}-{actual_end}/{total}; \
             đọc tiếp bằng start_line={}]",
            actual_end + 1
        ));
    }
    Ok(output)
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
            let mut omitted: Vec<String> = Vec::new();
            for (index, path) in params.paths.iter().enumerate() {
                let mut chunk = format!("== {path} ==\n");
                match ctx.resolve(path) {
                    Ok(resolved) => {
                        match read::read_text_range(
                            ctx.workspace.as_ref(),
                            &resolved,
                            None,
                            max_lines,
                        ) {
                            Ok(ReadResult::Text(read)) => {
                                ctx.remember_version(&resolved.display, &read.version);
                                chunk.push_str(&read.text);
                                if !read.text.ends_with('\n') {
                                    chunk.push('\n');
                                }
                            }
                            Ok(ReadResult::Binary(binary)) => {
                                chunk.push_str(&format!(
                                    "[tệp nhị phân {} byte]\n",
                                    binary.size.get()
                                ));
                            }
                            Err(error) => chunk.push_str(&format!("[lỗi: {error}]\n")),
                        }
                        chunk.push('\n');
                    }
                    Err(error) => {
                        chunk.push_str(&format!("[lỗi: {error}]\n\n"));
                    }
                }
                // Trần 64 KiB toàn cục: tệp không vừa trọn thì dừng và liệt kê
                // mọi tệp còn lại là chưa đọc, chừa chỗ cho dòng chú thích cuối.
                let reserve = if index + 1 < params.paths.len() {
                    read_many_omitted_footer(&params.paths[index + 1..]).len()
                } else {
                    0
                };
                if output.len() + chunk.len() + reserve > READ_MANY_MAX_BYTES {
                    omitted = params.paths[index..].to_vec();
                    break;
                }
                output.push_str(&chunk);
            }
            if !omitted.is_empty() {
                output.push_str(&read_many_omitted_footer(&omitted));
            }
            ToolOutcome::ok(output)
        })
    }
}

fn read_many_omitted_footer(paths: &[String]) -> String {
    format!(
        "[đã cắt do đạt trần 64 KiB; chưa đọc: {}. Đọc riêng các tệp này bằng read_file.]\n",
        paths.join(", ")
    )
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
    /// Show per-file line counts (default true; counting stops after 500 files).
    #[serde(default)]
    pub counts: Option<bool>,
}

pub struct ListDir;

/// `.windagent/tmp` hoặc thư mục dưới nó, tính từ gốc workspace.
fn is_scratch_dir(relative: &std::path::Path) -> bool {
    let mut parts = relative.components();
    [".windagent", "tmp"].iter().all(|name| {
        parts
            .next()
            .is_some_and(|part| part.as_os_str().eq_ignore_ascii_case(name))
    })
}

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
            // FW10: tệp nháp bị `.gitignore` riêng bỏ qua để khỏi hiện trong
            // `git status`; hỏi đúng thư mục đó thì vẫn phải thấy.
            let include_ignored = is_scratch_dir(&resolved.relative);
            match search::list_tree(ctx.workspace.as_ref(), &resolved, depth, include_ignored) {
                Ok(entries) => {
                    let show_counts = params.counts.unwrap_or(true);
                    let mut counted = 0usize;
                    let mut output = String::new();
                    for entry in entries {
                        if entry.kind == TreeEntryKind::Directory {
                            output.push_str(&format!("{}/\n", entry.path));
                            continue;
                        }
                        let mut suffix = String::new();
                        if show_counts {
                            let absolute = ctx.workspace.root().join(&entry.path);
                            let size = std::fs::metadata(&absolute).map(|meta| meta.len()).ok();
                            if entry.secret {
                                // Không đọc nội dung tệp bí mật chỉ để đếm dòng.
                                if let Some(size) = size {
                                    suffix = format!(" ({size} bytes)");
                                }
                            } else if counted < LIST_DIR_COUNT_LIMIT
                                && size.is_some_and(|size| size <= LIST_DIR_COUNT_FILE_MAX_BYTES)
                            {
                                counted += 1;
                                if let Ok(bytes) = std::fs::read(&absolute) {
                                    let newlines =
                                        bytes.iter().filter(|byte| **byte == b'\n').count();
                                    let lines = newlines
                                        + usize::from(
                                            !bytes.is_empty() && bytes.last() != Some(&b'\n'),
                                        );
                                    suffix = format!(" ({lines} lines)");
                                } else if let Some(size) = size {
                                    suffix = format!(" ({size} bytes)");
                                }
                            } else if let Some(size) = size {
                                suffix = format!(" ({size} bytes)");
                            }
                        }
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
    fn description_in(&self, profile: crate::tool_api::ToolProfile, vm: bool) -> String {
        let full = &self.manifest_for(profile).description;
        if vm {
            return full.clone();
        }
        crate::tool_api::host_description(
            full,
            &[(", so in a VM session prefer it over shell `grep`/`rg`", "")],
        )
    }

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
            let requested_context = params.context_lines.unwrap_or(0);
            let broad = filtered.len() > GREP_BROAD_THRESHOLD;
            let mut output = if broad {
                render_broad_counts(&filtered, truncated)
            } else if requested_context > 0 {
                render_with_context(ctx, &filtered, requested_context.min(10) as usize)
            } else if filtered.len() == 1 {
                render_with_context(ctx, &filtered, 40)
            } else if filtered.len() == 2 || filtered.len() == 3 {
                render_with_context(ctx, &filtered, 12)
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
            if truncated && !broad {
                output.push_str("[kết quả đã cắt]\n");
            }
            ToolOutcome::ok(cap_grep_output(output))
        })
    }
}

/// Tìm kiếm quá rộng sụp xuống số đếm theo tệp thay vì hàng trăm preview.
fn render_broad_counts(matches: &[windagent_workspace::GrepMatch], truncated: bool) -> String {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for item in matches {
        *counts.entry(item.path.as_str()).or_default() += 1;
    }
    let total = matches.len();
    let files = counts.len();
    let mut output = if truncated {
        format!("{total} matches (first {total} returned) in {files} file(s):\n")
    } else {
        format!("{total} matches in {files} file(s):\n")
    };
    for (path, count) in counts {
        output.push_str(&format!("{path}: {count}\n"));
    }
    output.push_str("[quá nhiều kết quả: thu hẹp bằng path/glob hoặc pattern cụ thể hơn]\n");
    output
}

/// Trần kết quả grep đã dựng hình ở 12 KiB, kèm chú thích khi bị cắt.
fn cap_grep_output(text: String) -> String {
    if text.len() <= GREP_RENDER_MAX_BYTES {
        return text;
    }
    let note = "\n[kết quả đã cắt]\n";
    let (head, _) = truncate_bytes(&text, GREP_RENDER_MAX_BYTES - note.len());
    format!("{head}{note}")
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
    // Người gọi tường minh giữ trần 10 dòng; tự động ở trên truyền 12/40.
    let context_lines = context_lines.min(40);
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
                output.push_str(&format!("{marker} {number}: {}\n", clip_line(text)));
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_api::Tool;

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

    #[test]
    fn clip_line_marks_long_lines() {
        let long = "x".repeat(3_000);
        let clipped = clip_line(&long);
        assert!(clipped.chars().count() < 2_100, "{}", clipped.len());
        assert!(clipped.contains("3000 ký tự, đã cắt]"), "{clipped}");
        assert_eq!(clip_line("ngắn"), "ngắn");
    }

    #[test]
    fn rust_visibility_scopes_are_modifiers() {
        for (line, name) in [
            ("pub(crate) fn a() {", "a"),
            ("    pub(super) async fn b(", "b"),
            ("pub(in crate::x) const fn c() {}", "c"),
            ("pub(crate) struct D {", "D"),
            ("pub(crate) const E: u8 = 1;", "E"),
        ] {
            assert_eq!(declaration_name("src/a.rs", line).as_deref(), Some(name));
        }
        // A tuple field is no declaration.
        assert_eq!(declaration_name("src/a.rs", "pub (u8, u8),"), None);
        let text = "pub(super) async fn commit(\n    a: u8,\n) {\n    write(a);\n}\n";
        let block = render_block("src/a.rs", text, 4).expect("block");
        assert!(block.contains("[block lines 1-5 of 5]"), "{block}");
    }

    #[test]
    fn declarations_skip_body_calls() {
        let text = "pub fn alpha() {\n    beta();\n}\nfn beta() {}\nstruct S;\n";
        let found = declarations("src/a.rs", text);
        let names: Vec<Option<String>> = found.iter().map(|decl| decl.name.clone()).collect();
        assert_eq!(
            names,
            vec![
                Some("alpha".to_string()),
                Some("beta".to_string()),
                Some("S".to_string())
            ]
        );
        assert_eq!(found[0].line, 1);
        assert_eq!(found[2].line, 5);
    }

    #[test]
    fn enclosing_block_uses_python_indentation() {
        let text = "def outer():\n    x = 1\n    return x\n\ndef other():\n    pass\n";
        let rendered = render_block("a.py", text, 3).expect("block");
        assert!(
            rendered.starts_with("[block lines 1-3 of 6]\n"),
            "{rendered}"
        );
        assert!(rendered.contains("return x"), "{rendered}");
        assert!(!rendered.contains("pass"), "{rendered}");
    }
}
