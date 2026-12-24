//! Model-facing LSP tools and the WorkspaceEdit policy boundary (DES-G5-208).
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use futures_util::future::BoxFuture;
use lsp_types::{
    Diagnostic, DocumentChangeOperation, DocumentChanges, OneOf, Position, TextEdit, WorkspaceEdit,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_code_api::LspLanguage;
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;
use windagent_workspace::changeset::{ChangeSetDraft, ChangeSetMeta, Edit};
use windagent_workspace::paths::{ResolvedPath, path_string};
use windagent_workspace::read::{self, ReadResult, TextRead};

use super::edit_tools::commit_edit;
use crate::lsp::{LspRequest, file_uri, language_id, uri_path};
use crate::tool_api::ApproveOutcome;
use crate::tool_api::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    params_schema,
};

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ReadAction {
    Definition,
    References,
    Hover,
    Symbols,
    Implementation,
    Diagnostics,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadParams {
    action: ReadAction,
    /// Workspace file. For workspace symbols, optionally selects its language.
    path: Option<String>,
    /// One-based line.
    line: Option<u32>,
    /// One-based UTF-16 character.
    character: Option<u32>,
    /// Search workspace symbols by name.
    query: Option<String>,
}

pub(crate) struct Lsp;

impl Tool for Lsp {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: OnceLock<ToolManifest> = OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "lsp".into(),
            description: "Query language servers for definition, references, hover, symbols, implementation or diagnostics. Position arguments are one-based UTF-16. For symbols, give a path for document symbols or a query for workspace symbols.".into(),
            parameters: params_schema::<ReadParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ReadParams = parse(args.clone())?;
        params
            .path
            .iter()
            .map(|path| file_action(&ctx.workspace, path, FileActionKind::Read))
            .collect()
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let result = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return ToolOutcome::cancelled(),
                result = query(ctx, args) => result,
            };
            match result {
                // DES-G5-208: workspace code data, not wrapped in <untrusted>.
                Ok(text) => ToolOutcome::ok(text),
                Err(error) => ToolOutcome::error(error),
            }
        })
    }
}

async fn query(ctx: &ToolContext, args: Value) -> Result<String, String> {
    let p: ReadParams = parse(args)?;
    let service = ctx
        .session
        .lsp_service()
        .ok_or("LSP is unavailable on this host")?;
    let document = match p.path {
        Some(path) => Some(resolve(ctx, &path)?),
        None => None,
    };
    if matches!(p.action, ReadAction::Symbols) && (p.query.is_some() || document.is_none()) {
        let languages = if let Some(path) = &document {
            vec![
                language_id(&path.absolute)
                    .ok_or("Unsupported LSP language")?
                    .0,
            ]
        } else {
            workspace_languages(ctx.workspace.root())
        };
        let document = document
            .map(|path| {
                let file = read_document(ctx, &path)?;
                Ok::<_, String>((path.absolute, file.text))
            })
            .transpose()?;
        let mut rows = Vec::new();
        let mut failures = Vec::new();
        for language in languages {
            let request = LspRequest {
                language,
                document: document.clone(),
                method: "workspace/symbol",
                params: json!({"query": p.query.as_deref().unwrap_or_default()}),
            };
            match service.request(&ctx.workspace, request).await {
                Ok(result) => collect_rows(&result, None, &mut rows, 100),
                Err(error) => failures.push(error),
            }
        }
        return if rows.is_empty() && !failures.is_empty() {
            Err(failures.join("\n"))
        } else {
            rows.extend(failures);
            Ok(render_rows(rows))
        };
    }
    let path = document.ok_or("path is required for this LSP action")?;
    let (language, _) = language_id(&path.absolute).ok_or("Unsupported LSP language")?;
    let file = read_document(ctx, &path)?;
    if matches!(p.action, ReadAction::Diagnostics) {
        let diagnostics = service
            .diagnostics(&ctx.workspace, &path.absolute, file.text)
            .await?;
        return Ok(render_rows(
            diagnostics
                .iter()
                .take(100)
                .map(|d| diagnostic_line(&path.display, d))
                .collect(),
        ));
    }
    let uri = file_uri(&path.absolute)?;
    let mut params = json!({"textDocument": {"uri": uri}});
    let method = match p.action {
        ReadAction::Definition => "textDocument/definition",
        ReadAction::References => {
            params["context"] = json!({"includeDeclaration": true});
            "textDocument/references"
        }
        ReadAction::Hover => "textDocument/hover",
        ReadAction::Symbols => "textDocument/documentSymbol",
        ReadAction::Implementation => "textDocument/implementation",
        ReadAction::Diagnostics => unreachable!(),
    };
    if !matches!(p.action, ReadAction::Symbols) {
        let position = position(p.line, p.character)?;
        position_offset(&file.text, position)?;
        params["position"] = json!(position);
    }
    let response = service
        .request(
            &ctx.workspace,
            LspRequest {
                language,
                document: Some((path.absolute, file.text)),
                method,
                params,
            },
        )
        .await?;
    if matches!(p.action, ReadAction::Hover) {
        return Ok(trim(&hover_text(&response["contents"]), 4096));
    }
    let mut rows = Vec::new();
    collect_rows(&response, Some(&path.display), &mut rows, 100);
    Ok(render_rows(rows))
}

pub(super) fn workspace_languages(root: &Path) -> Vec<LspLanguage> {
    // Prefer project markers, with a bounded list of recognized languages for
    // unmarked workspaces. A path always lets the caller select explicitly.
    let mut languages = Vec::new();
    for (language, markers) in [
        (
            LspLanguage::Typescript,
            &["tsconfig.json", "jsconfig.json", "package.json"][..],
        ),
        (
            LspLanguage::Python,
            &["pyproject.toml", "pyrightconfig.json", "requirements.txt"][..],
        ),
        (LspLanguage::Rust, &["Cargo.toml"][..]),
    ] {
        if markers.iter().any(|name| root.join(name).is_file()) {
            languages.push(language);
        }
    }
    if languages.is_empty() {
        languages.extend([
            LspLanguage::Typescript,
            LspLanguage::Python,
            LspLanguage::Rust,
        ]);
    }
    languages
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenameParams {
    path: String,
    line: u32,
    character: u32,
    new_name: String,
}

pub(crate) struct Rename;

impl Tool for Rename {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: OnceLock<ToolManifest> = OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "lsp_rename".into(),
            description: "Rename the symbol at a workspace file position across its references using the language server. Line and UTF-16 character are one-based.".into(),
            parameters: params_schema::<RenameParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let p: RenameParams = parse(args.clone())?;
        Ok(vec![file_action(
            &ctx.workspace,
            &p.path,
            FileActionKind::Write,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            match rename(ctx, args).await {
                Ok(text) => ToolOutcome::ok(text),
                Err(_) if ctx.cancel.is_cancelled() => ToolOutcome::cancelled(),
                Err(error) => ToolOutcome::error(error),
            }
        })
    }
}

async fn rename(ctx: &ToolContext, args: Value) -> Result<String, String> {
    let p: RenameParams = parse(args.clone())?;
    if p.new_name.trim().is_empty() {
        return Err("new_name must not be empty".into());
    }
    let anchor = resolve(ctx, &p.path)?;
    let (language, _) = language_id(&anchor.absolute).ok_or("Unsupported LSP language")?;
    let file = read_document(ctx, &anchor)?;
    let position = position(Some(p.line), Some(p.character))?;
    position_offset(&file.text, position)?;
    let service = ctx
        .session
        .lsp_service()
        .ok_or("LSP is unavailable on this host")?;
    let started = SystemTime::now();
    let result = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err("Rename cancelled".into()),
        result = service.request(&ctx.workspace, LspRequest {
            language,
            document: Some((anchor.absolute.clone(), file.text)),
            method: "textDocument/rename",
            params: json!({
                "textDocument": {"uri": file_uri(&anchor.absolute)?},
                "position": position,
                "newName": p.new_name,
            }),
        }) => result?,
    };
    if result.is_null() {
        return Err("The language server returned no rename edits".into());
    }
    let changes: WorkspaceEdit = parse(result)?;
    let mut targets = BTreeMap::new();
    for (uri, edits) in workspace_edits(changes)? {
        let path = uri_path(uri.as_str())?;
        let path = path.to_str().ok_or("Invalid rename target path")?;
        let resolved = resolve(ctx, path).map_err(|e| format!("Rename refused for {path}: {e}"))?;
        let key = path_string(&resolved.relative).to_lowercase();
        if targets.insert(key, (resolved, edits)).is_some() {
            return Err(format!("Duplicate rename target: {path}"));
        }
    }
    if targets.is_empty() {
        return Ok("The language server returned no rename edits".into());
    }
    // Authorize the complete set before reading or staging any target.
    for (path, _) in targets.values() {
        let action = file_action(&ctx.workspace, &path.display, FileActionKind::Write)?;
        match ctx
            .session
            .approve_action(
                "lsp_rename",
                &json!({"request": args, "target": path.display}),
                &ctx.tool_call_id,
                &ctx.turn_id,
                &action,
                &ctx.cancel,
            )
            .await
            .map_err(|error| error.to_string())?
        {
            ApproveOutcome::Allow => {}
            ApproveOutcome::Deny(reason) => {
                return Err(format!("Rename refused for {}: {reason}", path.display));
            }
            ApproveOutcome::Cancelled => return Err("Rename cancelled".into()),
        }
    }
    let mut draft = ChangeSetDraft::new(Arc::clone(&ctx.workspace)).meta(ChangeSetMeta {
        source: ctx
            .session
            .change_source()
            .unwrap_or(windagent_workspace_api::ChangeSource::Agent),
        session_id: Some(ctx.session.id().clone()),
        turn_id: Some(ctx.turn_id.clone()),
        tool_call_id: Some(ctx.tool_call_id.clone()),
    });
    let mut failures = Vec::new();
    for (path, edits) in targets.values() {
        match verify_rename_target(ctx, path, &anchor, &file.version, started)
            .and_then(|target| Ok((apply_edits(&target.text, edits)?, target.version)))
        {
            Ok((text, version)) => {
                draft = draft
                    .update(&path.display, &version, Edit::Text(text))
                    .map_err(|error| format!("Rename refused for {}: {error}", path.display))?;
            }
            Err(error) => failures.push(format!("{}: {error}", path.display)),
        }
    }
    if !failures.is_empty() {
        return Err(format!("Rename refused:\n{}", failures.join("\n")));
    }
    let changeset = draft.build().map_err(|error| error.to_string())?;
    let paths: Vec<_> = targets
        .into_values()
        .map(|(path, _)| path.display)
        .collect();
    let mut text = format!(
        "Renamed symbol in {} file(s):\n{}",
        paths.len(),
        paths.join("\n")
    );
    commit_edit(ctx, changeset, &paths, &mut text)
        .await
        .map_err(|error| error.to_string())?;
    Ok(text)
}

fn verify_rename_target(
    ctx: &ToolContext,
    path: &ResolvedPath,
    anchor: &ResolvedPath,
    anchor_version: &windagent_types::VersionToken,
    started: SystemTime,
) -> Result<TextRead, String> {
    let target = read_document(ctx, path)?;
    let modified = std::fs::metadata(&path.absolute)
        .and_then(|metadata| metadata.modified())
        .map_err(|error| error.to_string())?;
    if modified > started || (path.absolute == anchor.absolute && &target.version != anchor_version)
    {
        return Err("File changed during the language server request; retry the rename".into());
    }
    Ok(target)
}

fn workspace_edits(edit: WorkspaceEdit) -> Result<Vec<(lsp_types::Uri, Vec<TextEdit>)>, String> {
    if let Some(changes) = edit.document_changes {
        if edit.changes.is_some() {
            return Err("Ambiguous WorkspaceEdit contains both edit representations".into());
        }
        let documents = match changes {
            DocumentChanges::Edits(edits) => edits,
            DocumentChanges::Operations(ops) => ops
                .into_iter()
                .map(|op| match op {
                    DocumentChangeOperation::Edit(edit) => Ok(edit),
                    DocumentChangeOperation::Op(_) => {
                        Err("Rename does not support resource operations")
                    }
                })
                .collect::<Result<_, _>>()?,
        };
        return Ok(documents
            .into_iter()
            .map(|doc| {
                let edits = doc
                    .edits
                    .into_iter()
                    .map(|edit| match edit {
                        OneOf::Left(edit) => edit,
                        OneOf::Right(edit) => edit.text_edit,
                    })
                    .collect();
                (doc.text_document.uri, edits)
            })
            .collect());
    }
    Ok(edit.changes.unwrap_or_default().into_iter().collect())
}

fn apply_edits(text: &str, edits: &[TextEdit]) -> Result<String, String> {
    let mut ranges = edits
        .iter()
        .map(|edit| {
            let start = position_offset(text, edit.range.start)?;
            let end = position_offset(text, edit.range.end)?;
            if start > end {
                return Err("Reversed LSP edit range".into());
            }
            Ok((start, end, &edit.new_text))
        })
        .collect::<Result<Vec<_>, String>>()?;
    ranges.sort_by_key(|(start, end, _)| (*start, *end));
    let mut output = text.to_string();
    let mut next = text.len();
    for (start, end, replacement) in ranges.into_iter().rev() {
        if end > next {
            return Err("Overlapping LSP edits".into());
        }
        output.replace_range(start..end, replacement);
        next = start;
    }
    Ok(output)
}

fn position(line: Option<u32>, character: Option<u32>) -> Result<Position, String> {
    let line = line
        .and_then(|value| value.checked_sub(1))
        .ok_or("line must be one-based")?;
    let character = character
        .and_then(|value| value.checked_sub(1))
        .ok_or("character must be one-based")?;
    Ok(Position::new(line, character))
}

fn position_offset(text: &str, position: Position) -> Result<usize, String> {
    let line = if position.line == 0 {
        0
    } else {
        text.match_indices('\n')
            .nth(position.line as usize - 1)
            .map(|(offset, _)| offset + 1)
            .ok_or("LSP line is outside the document")?
    };
    let tail = &text[line..];
    let content = tail.split_once('\n').map_or(tail, |(content, _)| content);
    let content = content.strip_suffix('\r').unwrap_or(content);
    let mut units = 0;
    for (offset, c) in content.char_indices() {
        if units == position.character as usize {
            return Ok(line + offset);
        }
        units += c.len_utf16();
    }
    if units == position.character as usize {
        return Ok(line + content.len());
    }
    Err("LSP character is outside the line or splits a UTF-16 surrogate pair".into())
}

pub(super) fn resolve(ctx: &ToolContext, path: &str) -> Result<ResolvedPath, String> {
    windagent_workspace::paths::resolve(&ctx.workspace, path, None)
        .map_err(|error| error.to_string())
}

pub(super) fn read_document(ctx: &ToolContext, path: &ResolvedPath) -> Result<TextRead, String> {
    match read::read_text(&ctx.workspace, path).map_err(|error| error.to_string())? {
        ReadResult::Text(file) => Ok(file),
        ReadResult::Binary(_) => Err(format!("{} is a binary file", path.display)),
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|error| error.to_string())
}

fn hover_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(values) => values.iter().map(hover_text).collect::<Vec<_>>().join("\n"),
        _ => value["value"].as_str().unwrap_or_default().to_owned(),
    }
}

pub(super) fn collect_rows(
    value: &Value,
    default_path: Option<&str>,
    rows: &mut Vec<String>,
    limit: usize,
) {
    if rows.len() >= limit {
        return;
    }
    if let Some(values) = value.as_array() {
        for value in values {
            if rows.len() >= limit {
                break;
            }
            collect_rows(value, default_path, rows, limit);
        }
        return;
    }
    let location = value.get("location").unwrap_or(value);
    let uri = location
        .get("uri")
        .or_else(|| location.get("targetUri"))
        .and_then(Value::as_str);
    let path = uri
        .and_then(|uri| uri_path(uri).ok())
        .map(|path| path_string(&path));
    let range = location
        .get("selectionRange")
        .or_else(|| location.get("targetSelectionRange"))
        .or_else(|| location.get("range"));
    if let (Some(path), Some(range)) = (path.as_deref().or(default_path), range) {
        let start = &range["start"];
        let line = start["line"].as_u64().unwrap_or(0).saturating_add(1);
        let character = start["character"].as_u64().unwrap_or(0).saturating_add(1);
        let name = value["name"].as_str().unwrap_or_default();
        rows.push(trim(&format!("{path}:{line}:{character} {name}"), 1024));
    }
    if let Some(children) = value.get("children") {
        collect_rows(children, default_path, rows, limit);
    }
}

pub(super) fn diagnostic_line(path: &str, diagnostic: &Diagnostic) -> String {
    let position = diagnostic.range.start;
    trim(
        &format!(
            "{path}:{}:{}: {}",
            u64::from(position.line) + 1,
            u64::from(position.character) + 1,
            diagnostic.message,
        ),
        1024,
    )
}

pub(super) fn render_rows(rows: Vec<String>) -> String {
    if rows.is_empty() {
        "No results".into()
    } else {
        trim(&rows.join("\n"), 16 * 1024)
    }
}

fn trim(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.into();
    }
    let end = text.floor_char_boundary(bytes.saturating_sub(3));
    format!("{}...", &text[..end])
}
