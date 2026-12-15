//! Bản đồ kho mã xếp hạng theo chữ ký (M4 P1.3, A1 §3.6).
//!
//! Deterministic ranked signature map built from the workspace tree alone:
//! identifiers from the query (task text) score each file
//! (`8 × path matches + 3 × distinct signature matches + min(content
//! matches, 20) + depth prior`), ties break by path, and the rendered map
//! fits a token budget — a ranked prefix with full signature blocks, then
//! path-only lines, then a footer naming how many files were omitted.
//! Secret and ignored files never appear (`walk_files` with
//! `include_secret = false`). Extraction is heuristic per extension (no
//! tree-sitter): multi-line signatures are joined to their terminator and
//! clipped to 120 chars; unsupported or binary files degrade to
//! path + line count. No timestamps or absolute paths enter the output.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use crate::error::WorkspaceError;
use crate::paths::path_string;
use crate::registry::Workspace;
use crate::search::walk_files;

/// Header of every rendered map (A1 §3.6, exact).
pub const REPO_MAP_HEADER: &str = "\
## Repository map (ranked for this task; signatures only)

This is an index, not source: bodies are omitted. Read the exact range with
read_file before editing. `[R]` read this session, `[E]` edited, `*` matches a
task identifier. If a file you need is absent, it was ranked out or ignored:
call repo_map with a query or path instead of shell find.
";

/// Per-file signature cap.
const MAX_SIGNATURES_PER_FILE: usize = 40;
/// Signature clip length in chars (A1 §3.6).
const SIGNATURE_MAX_CHARS: usize = 120;
/// Content scanned for identifier occurrences.
const CONTENT_SCAN_BYTES: usize = 256 * 1024;
/// Files larger than this degrade to path + line count (streamed count).
const MAX_EXTRACT_BYTES: u64 = 2 * 1024 * 1024;
/// Identifier cap from a long task text; the first ones win.
const MAX_IDENTIFIERS: usize = 256;

/// Tuỳ chọn dựng bản đồ (M4 P1.3).
#[derive(Debug, Clone)]
pub struct RepoMapOptions<'a> {
    /// Task text whose identifiers rank the files.
    pub query: &'a str,
    /// Token budget for the rendered map (estimate: `ceil(bytes / 3.5)`).
    pub budget_tokens: u64,
    /// Workspace-relative path prefix (file or directory, `/` separators);
    /// `None` (or `""`/`"."`) maps the whole workspace.
    pub path_prefix: Option<&'a str>,
    /// Display paths already read this session (`[R]` marker).
    pub already_read: &'a [String],
    /// Display paths edited this session (`[E]` marker).
    pub edited: &'a [String],
}

/// Kết quả dựng bản đồ: văn bản sẵn sàng nhúng prompt/tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoMap {
    pub text: String,
    /// Files present in the map (full signature block or path-only line).
    pub shown_files: usize,
    /// Files ranked out by the budget.
    pub omitted_files: usize,
    /// Files considered (after the path prefix filter).
    pub total_files: usize,
    /// Estimated tokens of [`Self::text`] (`ceil(bytes / 3.5)`).
    pub estimated_tokens: u64,
}

/// `ceil(bytes / 3.5)`, khớp ước lượng token của agent (`context::estimate_tokens`).
#[must_use]
pub fn estimate_tokens(bytes: u64) -> u64 {
    bytes.saturating_mul(2).saturating_add(6) / 7
}

fn comma(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

const STOP_WORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "this",
    "that",
    "from",
    "when",
    "then",
    "than",
    "should",
    "must",
    "will",
    "would",
    "have",
    "has",
    "had",
    "are",
    "was",
    "were",
    "been",
    "not",
    "but",
    "all",
    "any",
    "can",
    "could",
    "you",
    "your",
    "our",
    "its",
    "it",
    "is",
    "of",
    "to",
    "in",
    "on",
    "at",
    "by",
    "a",
    "an",
    "as",
    "or",
    "be",
    "do",
    "does",
    "did",
    "get",
    "set",
    "use",
    "used",
    "using",
    "make",
    "makes",
    "file",
    "files",
    "code",
    "test",
    "tests",
    "implement",
    "implementation",
    "fix",
    "add",
    "adds",
    "change",
    "changes",
    "via",
    "per",
    "into",
    "over",
    "under",
    "new",
    "ensure",
    "keep",
    "way",
    "ways",
    "also",
    "only",
    "each",
    "other",
    "before",
    "after",
    "while",
    "within",
];

/// Tách một identifier thành các mảnh con theo `_` và biên camelCase.
fn split_identifier(chunk: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for piece in chunk.split('_') {
        if piece.is_empty() {
            continue;
        }
        let chars: Vec<char> = piece.chars().collect();
        let mut start = 0usize;
        for index in 1..chars.len() {
            let prev = chars[index - 1];
            let curr = chars[index];
            let next = chars.get(index + 1).copied();
            let boundary = (prev.is_lowercase() || prev.is_ascii_digit()) && curr.is_uppercase()
                || prev.is_uppercase()
                    && curr.is_uppercase()
                    && next.is_some_and(|c| c.is_lowercase());
            if boundary {
                parts.push(
                    chars[start..index]
                        .iter()
                        .collect::<String>()
                        .to_lowercase(),
                );
                start = index;
            }
        }
        parts.push(chars[start..].iter().collect::<String>().to_lowercase());
    }
    parts
}

/// Identifiers của query: từ nguyên vẹn (lowercase) cộng các mảnh con,
/// độ dài ≥ 3, trừ stop list, theo thứ tự xuất hiện, tối đa
/// [`MAX_IDENTIFIERS`].
fn identifiers(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |word: String, out: &mut Vec<String>| {
        if word.chars().count() < 3 || STOP_WORDS.contains(&word.as_str()) {
            return;
        }
        if seen.insert(word.clone()) && out.len() < MAX_IDENTIFIERS {
            out.push(word);
        }
    };
    for chunk in query.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if chunk.is_empty() {
            continue;
        }
        push(chunk.to_lowercase(), &mut out);
        for part in split_identifier(chunk) {
            push(part, &mut out);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Signature {
    line: u64,
    text: String,
}

#[derive(Debug)]
struct RankedFile {
    path: String,
    score: i64,
    full_block: String,
    path_line: String,
}

fn clip_signature(text: &str) -> String {
    if text.chars().count() <= SIGNATURE_MAX_CHARS {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(SIGNATURE_MAX_CHARS - 1).collect();
    clipped.push('…');
    clipped
}

/// Đếm dòng trên một tệp không đọc trọn vào bộ nhớ (tệp quá lớn để trích chữ ký).
fn count_lines_streaming(path: &Path) -> u64 {
    let Ok(mut file) = fs::File::open(path) else {
        return 0;
    };
    let mut newlines = 0u64;
    let mut total = 0u64;
    let mut last = 0u8;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let chunk = &buffer[..read];
                newlines += chunk.iter().filter(|byte| **byte == b'\n').count() as u64;
                total += read as u64;
                last = *chunk.last().unwrap_or(&0);
            }
        }
    }
    newlines + u64::from(total > 0 && last != b'\n')
}

fn line_count(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.bytes().filter(|byte| *byte == b'\n').count() as u64;
    newlines + u64::from(!text.ends_with('\n'))
}

fn has_word_boundary(text: &str, keyword: &str) -> bool {
    let Some(rest) = text.strip_prefix(keyword) else {
        return false;
    };
    rest.is_empty()
        || !rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn strip_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    if rest.is_empty() || rest.starts_with([' ', '\t', '(']) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn is_rust_decl(trimmed: &str) -> bool {
    let mut rest = trimmed;
    loop {
        let mut stripped = false;
        if let Some(after_pub) = strip_word(rest, "pub") {
            rest = after_pub;
            if let Some(close) = rest.strip_prefix('(').and_then(|inner| inner.find(')')) {
                rest = rest[close + 2..].trim_start();
            }
            stripped = true;
        }
        for modifier in ["async", "unsafe", "default", "extern"] {
            if let Some(after) = strip_word(rest, modifier) {
                rest = after;
                stripped = true;
            }
        }
        if !stripped {
            break;
        }
    }
    [
        "fn", "struct", "enum", "trait", "impl", "type", "mod", "const", "static", "union",
    ]
    .iter()
    .any(|keyword| has_word_boundary(rest, keyword))
}

fn is_python_decl(trimmed: &str) -> bool {
    trimmed.starts_with("async def ")
        || has_word_boundary(trimmed, "def")
        || has_word_boundary(trimmed, "class")
}

fn is_go_decl(trimmed: &str) -> bool {
    has_word_boundary(trimmed, "func") || has_word_boundary(trimmed, "type")
}

fn is_ts_decl(trimmed: &str) -> bool {
    let mut rest = trimmed;
    if let Some(after) = strip_word(rest, "export") {
        rest = after;
        if let Some(after_default) = strip_word(rest, "default") {
            rest = after_default;
        }
        if let Some(after_async) = strip_word(rest, "async") {
            rest = after_async;
        }
    } else if let Some(after_async) = strip_word(rest, "async") {
        rest = after_async;
    }
    [
        "function",
        "class",
        "interface",
        "type",
        "const",
        "enum",
        "abstract",
        "let",
        "var",
    ]
    .iter()
    .any(|keyword| has_word_boundary(rest, keyword))
}

fn is_java_decl(trimmed: &str) -> bool {
    let mut rest = trimmed;
    loop {
        let mut stripped = false;
        for modifier in [
            "public",
            "private",
            "protected",
            "static",
            "final",
            "abstract",
            "open",
            "suspend",
            "sealed",
        ] {
            if let Some(after) = strip_word(rest, modifier) {
                rest = after;
                stripped = true;
            }
        }
        if !stripped {
            break;
        }
    }
    [
        "class",
        "interface",
        "enum",
        "record",
        "fun",
        "void",
        "object",
    ]
    .iter()
    .any(|keyword| has_word_boundary(rest, keyword))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Python,
    Go,
    Ts,
    Java,
}

fn lang_of(path: &Path) -> Option<Lang> {
    match path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("rs") => Some(Lang::Rust),
        Some("py" | "pyi") => Some(Lang::Python),
        Some("go") => Some(Lang::Go),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts") => Some(Lang::Ts),
        Some("java" | "kt" | "kts" | "scala") => Some(Lang::Java),
        _ => None,
    }
}

fn is_decl(trimmed: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => is_rust_decl(trimmed),
        Lang::Python => is_python_decl(trimmed),
        Lang::Go => is_go_decl(trimmed),
        Lang::Ts => is_ts_decl(trimmed),
        Lang::Java => is_java_decl(trimmed),
    }
}

fn signature_terminated(joined: &str, lang: Lang) -> bool {
    let trimmed = joined.trim_end();
    match lang {
        Lang::Python => trimmed.ends_with(':'),
        _ => trimmed.contains('{') || trimmed.ends_with(';'),
    }
}

/// Trích chữ ký top-level bằng heuristic theo dòng: khớp khai báo, nối các
/// dòng tiếp theo tới dấu kết thúc (`{`/`;`, Python là `:`), tối đa 40/tệp.
fn extract_signatures(lines: &[&str], lang: Lang) -> Vec<Signature> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < lines.len() && out.len() < MAX_SIGNATURES_PER_FILE {
        let trimmed = lines[index].trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('#') && lang == Lang::Python {
            index += 1;
            continue;
        }
        if trimmed.starts_with("/*") || trimmed.starts_with('*') {
            index += 1;
            continue;
        }
        if !is_decl(trimmed, lang) {
            index += 1;
            continue;
        }
        let start_line = (index + 1) as u64;
        let mut joined = trimmed.trim_end().to_string();
        let mut end = index;
        while !signature_terminated(&joined, lang) && end + 1 < lines.len() && end - index < 8 {
            end += 1;
            joined.push(' ');
            joined.push_str(lines[end].trim());
        }
        out.push(Signature {
            line: start_line,
            text: clip_signature(joined.trim()),
        });
        index = end + 1;
    }
    out
}

fn normalized_prefix(prefix: Option<&str>) -> Option<String> {
    let prefix = prefix?.trim().replace('\\', "/");
    let prefix = prefix.trim_start_matches("./").trim_end_matches('/');
    if prefix.is_empty() || prefix == "." {
        None
    } else {
        Some(prefix.to_lowercase())
    }
}

fn in_scope(display: &str, prefix: Option<&str>) -> bool {
    let Some(prefix) = normalized_prefix(prefix) else {
        return true;
    };
    let display = display.replace('\\', "/").to_lowercase();
    display == prefix || display.starts_with(&format!("{prefix}/"))
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    haystack.matches(needle).count()
}

/// Marker chuẩn hoá để so với đường dẫn hiển thị: bỏ `./`, `/`, lowercase.
fn marker_set(paths: &[String]) -> HashSet<String> {
    paths
        .iter()
        .map(|path| {
            path.trim()
                .replace('\\', "/")
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_lowercase()
        })
        .filter(|path| !path.is_empty() && path != ".")
        .collect()
}

fn render_map(
    ranked: &[RankedFile],
    full_count: usize,
    pathonly_count: usize,
    budget_tokens: u64,
) -> (String, u64) {
    let mut body = String::from(REPO_MAP_HEADER);
    let shown = full_count + pathonly_count;
    if shown > 0 {
        body.push('\n');
        for file in &ranked[..full_count] {
            body.push_str(&file.full_block);
        }
        for file in &ranked[full_count..shown] {
            body.push_str(&file.path_line);
        }
    }
    let omitted = ranked.len() - shown;
    // Footer chứa chính số token ước lượng của nó; lặp tới khi ổn định.
    let mut guess = estimate_tokens(body.len() as u64);
    let mut text = String::new();
    for _ in 0..5 {
        text = format!(
            "{body}\n[repo map: {} files shown, {} omitted; {} / {} est. tokens]\n",
            comma(shown as u64),
            comma(omitted as u64),
            comma(guess),
            comma(budget_tokens)
        );
        let actual = estimate_tokens(text.len() as u64);
        if actual == guess {
            break;
        }
        guess = actual;
    }
    let estimated = estimate_tokens(text.len() as u64);
    (text, estimated)
}

/// Dựng bản đồ kho mã xếp hạng theo `options.query` trong ngân sách token.
///
/// Deterministic: đi cây theo [`walk_files`] (bỏ file bí mật/ignored), chấm
/// điểm từng tệp, sắp xếp điểm giảm dần rồi đường dẫn tăng dần. Ngân sách:
/// tiền tố xếp hạng dài nhất vừa ngân sách được hiện đầy đủ chữ ký; phần còn
/// lại hiện đường dẫn + số dòng nếu còn vừa; footer nêu số tệp bị lược.
/// Trích chữ ký lỗi (đọc không được, nhị phân, ngôn ngữ chưa hỗ trợ, tệp quá
/// lớn) thì hiện đường dẫn + số dòng, không bao giờ im lặng bỏ tệp.
pub fn build_repo_map(
    workspace: &Workspace,
    options: &RepoMapOptions<'_>,
) -> Result<RepoMap, WorkspaceError> {
    let query_ids = identifiers(options.query);
    let read_set = marker_set(options.already_read);
    let edited_set = marker_set(options.edited);
    let prefix = options.path_prefix;

    let mut ranked: Vec<RankedFile> = Vec::new();
    for relative in walk_files(workspace, false)? {
        let display = path_string(&relative);
        if !in_scope(&display, prefix) {
            continue;
        }
        let absolute = workspace.root().join(&relative);
        let depth = display.split('/').count() as i64;
        let depth_prior = if depth <= 1 {
            2
        } else if depth == 2 {
            1
        } else {
            0
        };
        let lower_path = display.to_lowercase();
        let path_matches = query_ids
            .iter()
            .filter(|id| lower_path.contains(id.as_str()))
            .count() as i64;

        let (lines, signatures, scan_text) = match fs::metadata(&absolute) {
            Ok(metadata) if metadata.len() > MAX_EXTRACT_BYTES => {
                (count_lines_streaming(&absolute), Vec::new(), String::new())
            }
            Ok(_) => match fs::read(&absolute) {
                Ok(bytes) => {
                    let is_binary = bytes[..bytes.len().min(8192)].contains(&0);
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let scan_len = text.len().min(CONTENT_SCAN_BYTES);
                    let mut scan_end = scan_len;
                    while scan_end > 0 && !text.is_char_boundary(scan_end) {
                        scan_end -= 1;
                    }
                    let signatures = if is_binary {
                        Vec::new()
                    } else {
                        lang_of(&absolute).map_or_else(Vec::new, |lang| {
                            extract_signatures(&text.lines().collect::<Vec<_>>(), lang)
                        })
                    };
                    (
                        line_count(&text),
                        signatures,
                        text[..scan_end].to_lowercase(),
                    )
                }
                Err(_) => (0, Vec::new(), String::new()),
            },
            Err(_) => (0, Vec::new(), String::new()),
        };

        let signature_lowers: Vec<String> = signatures
            .iter()
            .map(|sig| sig.text.to_lowercase())
            .collect();
        let signature_matches = query_ids
            .iter()
            .filter(|id| signature_lowers.iter().any(|sig| sig.contains(id.as_str())))
            .count() as i64;
        let content_matches: i64 = query_ids
            .iter()
            .map(|id| occurrences(&scan_text, id) as i64)
            .sum::<i64>()
            .min(20);

        let score = 8 * path_matches + 3 * signature_matches + content_matches + depth_prior;
        let matched = path_matches > 0 || signature_matches > 0 || content_matches > 0;

        let mut markers = String::new();
        if read_set.contains(&lower_path) {
            markers.push_str(" [R]");
        }
        if edited_set.contains(&lower_path) {
            markers.push_str(" [E]");
        }
        if matched {
            markers.push('*');
        }
        let path_line = format!("{} ({} lines){markers}\n", display, comma(lines));
        let mut full_block = path_line.clone();
        for sig in &signatures {
            full_block.push_str(&format!("  {}  {}\n", sig.line, sig.text));
        }

        ranked.push(RankedFile {
            path: display,
            score,
            full_block,
            path_line,
        });
    }

    ranked.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
    });
    let fits = |full_count: usize, pathonly_count: usize| -> bool {
        let (text, estimated) =
            render_map(&ranked, full_count, pathonly_count, options.budget_tokens);
        let _ = text;
        estimated <= options.budget_tokens
    };

    // Số tệp hiện đầy đủ tối đa vừa ngân sách (tìm kiếm nhị phân trên tiền tố).
    let mut lo = 0usize;
    let mut hi = ranked.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(mid, 0) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let full_count = lo;
    // Phần còn lại: đường dẫn thuần nếu còn vừa ngân sách.
    let mut pathonly_count = 0usize;
    while full_count + pathonly_count < ranked.len() && fits(full_count, pathonly_count + 1) {
        pathonly_count += 1;
    }

    let (text, estimated_tokens) =
        render_map(&ranked, full_count, pathonly_count, options.budget_tokens);
    let shown_files = full_count + pathonly_count;
    Ok(RepoMap {
        text,
        shown_files,
        omitted_files: ranked.len() - shown_files,
        total_files: ranked.len(),
        estimated_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::WorkspaceRegistry;
    use windagent_store::ProfileRoot;

    fn workspace_with(files: &[(&str, &str)]) -> (tempfile::TempDir, std::sync::Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("repo root");
        for (path, content) in files {
            let target = root.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).expect("parent dir");
            }
            std::fs::write(&target, content).expect("write fixture");
        }
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&root).expect("open workspace");
        (dir, workspace)
    }

    fn map(workspace: &Workspace, query: &str, budget: u64) -> RepoMap {
        build_repo_map(
            workspace,
            &RepoMapOptions {
                query,
                budget_tokens: budget,
                path_prefix: None,
                already_read: &[],
                edited: &[],
            },
        )
        .expect("build repo map")
    }

    fn first_file_line(text: &str) -> &str {
        text.lines()
            .find(|line| line.contains(" lines)"))
            .expect("a file line")
    }

    #[test]
    fn ranks_task_identifiers_first() {
        let (_dir, workspace) = workspace_with(&[
            (
                "src/unrelated.rs",
                "pub fn unrelated_thing() {}\n// filler words about nothing in particular\n",
            ),
            ("src/zephyrquark.rs", "pub fn other_handler() {}\n"),
            ("src/other.rs", "pub fn zephyrquark_handler() {}\n"),
        ]);
        let map = map(&workspace, "fix the zephyrquark handler regression", 2_000);
        assert!(
            first_file_line(&map.text).starts_with("src/zephyrquark.rs"),
            "file named by the query must rank first:\n{}",
            map.text
        );
        assert!(
            map.text.contains('*'),
            "matched files carry the `*` marker:\n{}",
            map.text
        );
    }

    #[test]
    fn excludes_secret_and_ignored_files() {
        let (_dir, workspace) = workspace_with(&[
            ("src/main.rs", "pub fn main_entry() {}\n"),
            (".env", "ZEPPELIN_SECRET_TOKEN=do-not-leak\n"),
            ("certs/server.pem", "-----BEGIN PRIVATE KEY-----\n"),
            ("ignored.rs", "pub fn ignored_symbol() {}\n"),
            ("ignored_dir/deep.rs", "pub fn deep_ignored_symbol() {}\n"),
            (".gitignore", "ignored.rs\nignored_dir/\n"),
        ]);
        let map = map(&workspace, "main_entry zephyrquark", 2_000);
        for leaked in [
            ".env",
            "server.pem",
            "ignored.rs",
            "deep.rs",
            "ZEPPELIN_SECRET_TOKEN",
        ] {
            assert!(
                !map.text.contains(leaked),
                "{leaked} must never appear in the repo map:\n{}",
                map.text
            );
        }
        assert!(map.text.contains("src/main.rs"), "{}", map.text);
    }

    #[test]
    fn output_is_deterministic_and_budgeted() {
        let mut files: Vec<(String, String)> = Vec::new();
        for index in 0..30 {
            files.push((
                format!("src/module_{index:02}.rs"),
                format!(
                    "pub fn module_{index:02}_alpha_function(argument_one: i32) -> i32 {{ argument_one }}\npub struct Module{index:02}Config {{ pub enabled: bool }}\npub fn module_{index:02}_beta_function() {{}}\n"
                ),
            ));
        }
        let borrowed: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        let (_dir, workspace) = workspace_with(&borrowed);

        let first = map(&workspace, "module alpha config", 120);
        let second = map(&workspace, "module alpha config", 120);
        assert_eq!(first.text, second.text, "two runs must be byte-identical");
        assert!(
            estimate_tokens(first.text.len() as u64) <= 120,
            "map must fit the 120-token budget:\n{}",
            first.text
        );
        assert!(
            first.omitted_files > 0,
            "over-budget files must be counted as omitted:\n{}",
            first.text
        );
        assert!(
            first.text.contains(" omitted;"),
            "footer must name the omitted count:\n{}",
            first.text
        );
        assert!(
            first.shown_files < first.total_files,
            "shown {} of total {}",
            first.shown_files,
            first.total_files
        );
    }

    #[test]
    fn extracts_signatures_for_rust_python_ts_go() {
        let (_dir, workspace) = workspace_with(&[
            (
                "src/widget.rs",
                "pub fn alpha_main(value: i32) -> i32 {\n    value\n}\npub struct AlphaConfig {\n    pub enabled: bool,\n}\nfn beta_helper(\n    input: i32,\n) -> i32 {\n    input\n}\n",
            ),
            (
                "src/widget.py",
                "class WidgetHandler:\n    def render_widget(self, name):\n        return name\n\nasync def fetch_widget(url):\n    return url\n",
            ),
            (
                "src/widget.ts",
                "export function trackValue(target: object, path: string): unknown {\n  return target;\n}\nexport interface TrackOptions {\n  enabled: boolean;\n}\nexport const trackSignal = (path: string) => path;\n",
            ),
            (
                "src/widget.go",
                "package widget\n\nfunc ProcessGo(input string) error {\n\treturn nil\n}\n\ntype GoConfig struct {\n\tEnabled bool\n}\n",
            ),
            ("notes.txt", "first line\nsecond line\nthird line\n"),
        ]);
        let map = map(&workspace, "widget track alpha process render", 2_000);
        for needle in [
            "pub fn alpha_main",
            "pub struct AlphaConfig",
            "fn beta_helper(",
            "class WidgetHandler:",
            "def render_widget",
            "async def fetch_widget",
            "export function trackValue",
            "export interface TrackOptions",
            "export const trackSignal",
            "func ProcessGo",
            "type GoConfig struct",
        ] {
            assert!(
                map.text.contains(needle),
                "missing signature {needle}:\n{}",
                map.text
            );
        }
        // Ngôn ngữ chưa hỗ trợ degrade thành đường dẫn + số dòng.
        assert!(
            map.text.contains("notes.txt (3 lines)"),
            "unsupported file must degrade to path + line count:\n{}",
            map.text
        );
    }
}
