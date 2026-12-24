//! `search_symbol`: tìm mọi nơi khai báo (và, khi có LSP, mọi nơi tham chiếu)
//! của một tên trong một lần gọi, thay vì phải đoán pattern grep.

use std::collections::{BTreeMap, HashSet};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;
use windagent_workspace_api::ResolvedPath;
use windagent_workspace_api::{GrepMatch, GrepOptions, truncate_preview};

use crate::lsp::{collect_rows, read_document, resolve as lsp_resolve, workspace_languages};
use windagent_agent_api::lsp::{LspRequest, file_uri, language_id};
use windagent_agent_api::tool::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    params_schema, truncate_bytes,
};
use windagent_tools_fs::file_tools::declaration_name;

const SEARCH_SYMBOL_MAX_RESULTS: u64 = 200;
const SEARCH_SYMBOL_OUTPUT_MAX_BYTES: usize = 8 * 1024;
const SEARCH_SYMBOL_GROUP_ROWS: usize = 3;
const SEARCH_SYMBOL_LSP_ANCHORS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchSymbolKind {
    Definition,
    References,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchSymbolParams {
    /// Symbol name to find (function, method, class, type, macro, exported constant).
    pub name: String,
    /// `definition` (default) or `references`.
    #[serde(default)]
    pub kind: Option<SearchSymbolKind>,
    /// Optional workspace path (file or directory) narrowing the search; with
    /// `line`/`character` it anchors an LSP references request.
    #[serde(default)]
    pub path: Option<String>,
    /// 1-based line of the symbol, for LSP references.
    #[serde(default)]
    pub line: Option<u64>,
    /// 1-based UTF-16 character of the symbol, for LSP references.
    #[serde(default)]
    pub character: Option<u64>,
    /// Maximum results (<= 200).
    #[serde(default)]
    pub max_results: Option<u64>,
}

pub struct SearchSymbol;

impl Tool for SearchSymbol {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "search_symbol".to_string(),
            description: "Find definitions or references of a named symbol. Use this first when you know a name (function, method, class, type, macro, exported constant): it returns every definition site - including sibling constructors, overloads and overrides - in one call, which a single grep pattern usually misses. `kind: \"definition\"` (default) lists declarations; `kind: \"references\"` lists uses. References use the language server when one is attached; otherwise pass `path` + `line` of the definition, or the tool falls back to word-boundary occurrences labelled def/use. Each row starts `path:line`, grouped by file and collapsed to a per-file count after 3 rows. Read the exact range with `read_file` before editing.".to_string(),
            parameters: params_schema::<SearchSymbolParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: SearchSymbolParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let path = params
            .path
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| ".".to_string());
        Ok(vec![file_action(
            &*ctx.workspace,
            &path,
            FileActionKind::Read,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: SearchSymbolParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let name = params.name.trim().to_string();
            if name.is_empty() {
                return ToolOutcome::error(
                    "search_symbol requires a non-empty name; pass the exact symbol name to find",
                );
            }
            let limit = params
                .max_results
                .unwrap_or(100)
                .clamp(1, SEARCH_SYMBOL_MAX_RESULTS) as usize;
            let prefix = match params.path.as_deref() {
                Some(path) if !path.trim().is_empty() && path.trim() != "." => {
                    match ctx.resolve(path) {
                        Ok(resolved) => Some(resolved.display),
                        Err(error) => return ToolOutcome::error(error.to_string()),
                    }
                }
                _ => None,
            };
            match params.kind.unwrap_or(SearchSymbolKind::Definition) {
                SearchSymbolKind::Definition => {
                    definition_outcome(ctx, &name, prefix.as_deref(), limit)
                }
                SearchSymbolKind::References => {
                    references_outcome(ctx, &params, &name, prefix.as_deref(), limit).await
                }
            }
        })
    }
}

fn definition_outcome(
    ctx: &ToolContext,
    name: &str,
    prefix: Option<&str>,
    limit: usize,
) -> ToolOutcome {
    let occurrences = match grep_occurrences(ctx, name, prefix, limit * 5) {
        Ok(occurrences) => occurrences,
        Err(error) => return ToolOutcome::error(error),
    };
    let mut rows = Vec::new();
    for item in &occurrences {
        if !is_definition(item, name) {
            continue;
        }
        rows.push(SymbolRow {
            path: item.path.clone(),
            line: item.line,
            rendered: format!(
                "{}:{} {} ({})",
                item.path,
                item.line,
                name,
                clip_signature(&item.preview)
            ),
        });
        if rows.len() >= limit {
            break;
        }
    }
    if rows.is_empty() {
        return ToolOutcome::ok(format!(
            "(no definition found for {name}; try grep with a broader pattern)"
        ));
    }
    ToolOutcome::ok(render_symbol_rows(rows, None))
}

async fn references_outcome(
    ctx: &ToolContext,
    params: &SearchSymbolParams,
    name: &str,
    prefix: Option<&str>,
    limit: usize,
) -> ToolOutcome {
    if let Some(rows) = lsp_reference_rows(ctx, name, limit, params, prefix).await
        && !rows.is_empty()
    {
        return ToolOutcome::ok(render_symbol_rows(rows, None));
    }
    let occurrences = match grep_occurrences(ctx, name, prefix, limit * 5) {
        Ok(occurrences) => occurrences,
        Err(error) => return ToolOutcome::error(error),
    };
    let mut rows = Vec::new();
    for item in occurrences.iter().take(limit) {
        let label = if is_definition(item, name) {
            "def"
        } else {
            "use"
        };
        rows.push(SymbolRow {
            path: item.path.clone(),
            line: item.line,
            rendered: format!(
                "{}:{} {} {} ({})",
                item.path,
                item.line,
                label,
                name,
                clip_signature(&item.preview)
            ),
        });
    }
    if rows.is_empty() {
        return ToolOutcome::ok(format!(
            "[fallback: no LSP]\n(no occurrences found for {name}; try grep with a broader pattern)"
        ));
    }
    ToolOutcome::ok(render_symbol_rows(rows, Some("[fallback: no LSP]")))
}

#[derive(Debug, Clone)]
struct SymbolRow {
    path: String,
    line: u64,
    rendered: String,
}

/// Gom theo tệp, hiện tối đa 3 dòng/tệp rồi sụp phần còn lại thành một dòng
/// đếm; toàn bộ đầu ra không vượt 8 KiB.
fn render_symbol_rows(rows: Vec<SymbolRow>, header: Option<&str>) -> String {
    let mut groups: BTreeMap<String, Vec<SymbolRow>> = BTreeMap::new();
    for row in rows {
        groups.entry(row.path.clone()).or_default().push(row);
    }
    let mut output = String::new();
    if let Some(header) = header {
        output.push_str(header);
        output.push('\n');
    }
    for (path, mut group) in groups {
        group.sort_by_key(|row| row.line);
        let shown = group.len().min(SEARCH_SYMBOL_GROUP_ROWS);
        for row in group.iter().take(shown) {
            output.push_str(&row.rendered);
            output.push('\n');
        }
        if group.len() > shown {
            output.push_str(&format!("... ({} more in {path})\n", group.len() - shown));
        }
    }
    cap_symbol_output(output)
}

fn cap_symbol_output(text: String) -> String {
    if text.len() <= SEARCH_SYMBOL_OUTPUT_MAX_BYTES {
        return text;
    }
    let note = "... (output capped at 8 KiB; narrow with path or max_results)\n";
    let (head, _) = truncate_bytes(&text, SEARCH_SYMBOL_OUTPUT_MAX_BYTES - note.len());
    let head = match head.rfind('\n') {
        Some(index) if index + 1 < head.len() => &head[..index + 1],
        _ => &head,
    };
    format!("{head}{note}")
}

fn is_definition(item: &GrepMatch, name: &str) -> bool {
    declaration_name(&item.path, &item.preview).as_deref() == Some(name)
}

fn clip_signature(preview: &str) -> String {
    let trimmed = truncate_preview(preview.trim());
    if trimmed.chars().count() <= 160 {
        return trimmed;
    }
    let mut clipped: String = trimmed.chars().take(160).collect();
    clipped.push('…');
    clipped
}

fn in_scope(path: &str, prefix: &str) -> bool {
    let path = path.replace('\\', "/").to_lowercase();
    let prefix = prefix.replace('\\', "/").trim_matches('/').to_lowercase();
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn escape_regex(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for character in name.chars() {
        if matches!(
            character,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '#'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Mọi lần xuất hiện dạng ranh giới từ của tên; lọc `path` lại trong tool (theo
/// thiết kế) dù `path_prefix` cũng đã áp trước khi đếm trong workspace grep.
fn grep_occurrences(
    ctx: &ToolContext,
    name: &str,
    prefix: Option<&str>,
    internal_limit: usize,
) -> Result<Vec<GrepMatch>, String> {
    let pattern = format!(r"\b{}\b", escape_regex(name));
    let options = GrepOptions {
        pattern: &pattern,
        glob: None,
        case_insensitive: false,
        max_results: internal_limit.max(1),
        include_secret: false,
        path_prefix: prefix,
    };
    let result = ctx
        .workspace
        .as_ref()
        .grep(&options)
        .map_err(|e| e.to_string())?;
    Ok(result
        .matches
        .into_iter()
        .filter(|item| prefix.is_none_or(|prefix| in_scope(&item.path, prefix)))
        .collect())
}

#[derive(Debug, Clone)]
struct Anchor {
    resolved: ResolvedPath,
    line: u64,
    character: u64,
}

#[derive(Debug, Clone)]
struct LspRowRef {
    path: String,
    line: u64,
    character: u64,
    name: String,
    rendered: String,
}

fn parse_lsp_row(row: &str) -> Option<LspRowRef> {
    let (location, name) = match row.split_once(' ') {
        Some((location, name)) => (location, name.trim().to_string()),
        None => (row, String::new()),
    };
    let last_colon = location.rfind(':')?;
    let character: u64 = location[last_colon + 1..].parse().ok()?;
    let before = &location[..last_colon];
    let line_colon = before.rfind(':')?;
    let line: u64 = before[line_colon + 1..].parse().ok()?;
    let path = &before[..line_colon];
    if path.is_empty() {
        return None;
    }
    Some(LspRowRef {
        path: path.to_string(),
        line,
        character,
        name,
        rendered: row.trim_end().to_string(),
    })
}

/// Vị trí 1-based (UTF-16) đầu tiên của tên dạng ranh giới từ trong dòng.
fn symbol_character_in_line(line: &str, name: &str) -> u64 {
    let is_word =
        |character: char| character.is_alphanumeric() || character == '_' || character == '$';
    for (index, _) in line.match_indices(name) {
        let before = line[..index].chars().last();
        let after = line[index + name.len()..].chars().next();
        if before.is_none_or(|c| !is_word(c)) && after.is_none_or(|c| !is_word(c)) {
            return line[..index]
                .chars()
                .map(|c| c.len_utf16() as u64)
                .sum::<u64>()
                + 1;
        }
    }
    1
}

async fn lsp_reference_rows(
    ctx: &ToolContext,
    name: &str,
    limit: usize,
    params: &SearchSymbolParams,
    prefix: Option<&str>,
) -> Option<Vec<SymbolRow>> {
    let service = ctx.session.lsp_service()?;
    let anchors = reference_anchors(ctx, name, limit, params, prefix).await?;
    if anchors.is_empty() {
        return None;
    }
    let mut rows: Vec<String> = Vec::new();
    for anchor in anchors.iter().take(SEARCH_SYMBOL_LSP_ANCHORS) {
        let (language, _) = language_id(&anchor.resolved.absolute)?;
        let file = read_document(ctx, &anchor.resolved).ok()?;
        let response = service
            .request(
                &*ctx.workspace,
                LspRequest {
                    language,
                    document: Some((anchor.resolved.absolute.clone(), file.text)),
                    method: "textDocument/references",
                    params: json!({
                        "textDocument": {"uri": file_uri(&anchor.resolved.absolute).ok()?},
                        "position": {
                            "line": anchor.line.saturating_sub(1),
                            "character": anchor.character.saturating_sub(1),
                        },
                        "context": {"includeDeclaration": true},
                    }),
                },
            )
            .await
            .ok()?;
        collect_rows(&response, Some(&anchor.resolved.display), &mut rows, limit);
        if rows.len() >= limit {
            break;
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut parsed = Vec::new();
    for row in rows {
        if !seen.insert(row.clone()) {
            continue;
        }
        if let Some(parsed_row) = parse_lsp_row(&row) {
            parsed.push(SymbolRow {
                path: parsed_row.path,
                line: parsed_row.line,
                rendered: parsed_row.rendered,
            });
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

async fn reference_anchors(
    ctx: &ToolContext,
    name: &str,
    limit: usize,
    params: &SearchSymbolParams,
    prefix: Option<&str>,
) -> Option<Vec<Anchor>> {
    let service = ctx.session.lsp_service()?;
    let path = params
        .path
        .as_deref()
        .filter(|path| !path.trim().is_empty());
    let line = params.line.filter(|line| *line >= 1);
    if let (Some(path), Some(line)) = (path, line) {
        let resolved = lsp_resolve(ctx, path).ok()?;
        language_id(&resolved.absolute)?;
        let character = match params.character.filter(|value| *value >= 1) {
            Some(character) => character,
            None => read_document(ctx, &resolved).map_or(1, |file| {
                let text_line = file.text.lines().nth((line - 1) as usize).unwrap_or("");
                symbol_character_in_line(text_line, name)
            }),
        };
        return Some(vec![Anchor {
            resolved,
            line,
            character,
        }]);
    }

    // Không có vị trí: hỏi workspace/symbol rồi lấy tham chiếu cho tối đa 3
    // định nghĩa; không phân giải được thì neo vào định nghĩa tìm bằng grep.
    let (languages, document) = match path {
        Some(path) => {
            let resolved = lsp_resolve(ctx, path).ok()?;
            let (language, _) = language_id(&resolved.absolute)?;
            let text = read_document(ctx, &resolved).ok()?.text;
            (vec![language], Some((resolved.absolute, text)))
        }
        None => (workspace_languages(ctx.workspace.root()), None),
    };
    let mut symbol_rows: Vec<String> = Vec::new();
    for language in languages {
        let response = service
            .request(
                &*ctx.workspace,
                LspRequest {
                    language,
                    document: document.clone(),
                    method: "workspace/symbol",
                    params: json!({"query": name}),
                },
            )
            .await;
        if let Ok(response) = response {
            collect_rows(&response, None, &mut symbol_rows, limit);
        }
    }
    let mut anchors: Vec<Anchor> = Vec::new();
    let mut seen: HashSet<(String, u64, u64)> = HashSet::new();
    for row in &symbol_rows {
        let Some(parsed) = parse_lsp_row(row) else {
            continue;
        };
        if !parsed.name.is_empty() && parsed.name != name {
            continue;
        }
        let Ok(resolved) = ctx.resolve(&parsed.path) else {
            continue;
        };
        if seen.insert((resolved.display.clone(), parsed.line, parsed.character)) {
            anchors.push(Anchor {
                resolved,
                line: parsed.line,
                character: parsed.character,
            });
        }
        if anchors.len() >= SEARCH_SYMBOL_LSP_ANCHORS {
            break;
        }
    }
    if !anchors.is_empty() {
        return Some(anchors);
    }

    let occurrences = grep_occurrences(ctx, name, prefix, limit * 5).ok()?;
    for item in occurrences.iter().filter(|item| is_definition(item, name)) {
        let Ok(resolved) = ctx.resolve(&item.path) else {
            continue;
        };
        if language_id(&resolved.absolute).is_none() {
            continue;
        }
        if seen.insert((
            resolved.display.clone(),
            item.line,
            symbol_character_in_line(&item.preview, name),
        )) {
            anchors.push(Anchor {
                resolved,
                line: item.line,
                character: symbol_character_in_line(&item.preview, name),
            });
        }
        if anchors.len() >= SEARCH_SYMBOL_LSP_ANCHORS {
            break;
        }
    }
    Some(anchors)
}
