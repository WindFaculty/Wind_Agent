//! `fs/*` handlers (API-G3-003).

use std::sync::Arc;

use serde_json::Value;
use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{
    ErrorCode, FS_READ, FS_SEARCH, FS_TREE, FS_WRITE, FsReadParams, FsReadResult, FsSearchMatch,
    FsSearchParams, FsSearchResult, FsTreeEntry, FsTreeParams, FsTreeResult, FsWriteParams,
    FsWriteResult, TreeEntryKind, TurnId,
};
use windagent_workspace::{
    Eol, GrepOptions, ReadResult, TextEncoding, list_tree, paths::resolve, read_text_range,
};

use super::{HandlerResult, HostContext, parse, require_workspace, safe, to_value};
use crate::{rpc::Router, sessions::commit_user_changeset};

pub(crate) fn register(router: &mut Router) {
    router.register(FS_TREE, "fs", |ctx, params| Box::pin(tree(ctx, params)));
    router.register(FS_READ, "fs", |ctx, params| Box::pin(read(ctx, params)));
    router.register(FS_WRITE, "fs", |ctx, params| Box::pin(write(ctx, params)));
    router.register(FS_SEARCH, "fs", |ctx, params| Box::pin(search(ctx, params)));
}

async fn tree(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsTreeParams = parse(params)?;
    let state = ctx.state();
    let actor = require_workspace(state, &params.workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let depth = params.depth.get().min(3) as u32;
    let offset: usize = params
        .cursor
        .as_deref()
        .and_then(|cursor| cursor.parse().ok())
        .unwrap_or(0);
    let path = params.path.clone();
    let entries = tokio::task::spawn_blocking(move || {
        let resolved = resolve(&workspace, &path, None).map_err(|error| error.error_code())?;
        list_tree(&workspace, &resolved, depth, true).map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    let page_len = 2000usize;
    let mut page = Vec::new();
    let mut next_cursor = None;
    for (index, entry) in entries.iter().enumerate().skip(offset) {
        if page.len() >= page_len {
            next_cursor = Some(index.to_string());
            break;
        }
        page.push(FsTreeEntry {
            path: entry.path.clone(),
            kind: entry.kind,
            is_secret: entry.secret,
            is_ignored: entry.ignored,
        });
    }
    // `TreeEntryKind` is Copy but future-proof the mapping.
    let page: Vec<FsTreeEntry> = page
        .into_iter()
        .map(|entry| FsTreeEntry {
            kind: match entry.kind {
                TreeEntryKind::File => TreeEntryKind::File,
                TreeEntryKind::Directory => TreeEntryKind::Directory,
            },
            ..entry
        })
        .collect();
    to_value(FsTreeResult {
        entries: page,
        next_cursor,
    })
}

async fn read(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsReadParams = parse(params)?;
    let state = ctx.state();
    let actor = require_workspace(state, &params.workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let max_lines = params.max_lines.map(|value| value.get()).unwrap_or(2000);
    let path = params.path.clone();
    let start = params.start_line.map(|value| value.get());
    let result = tokio::task::spawn_blocking(move || {
        let resolved = resolve(&workspace, &path, None).map_err(|error| error.error_code())?;
        let absolute = resolved.absolute.to_string_lossy();
        if resolved.secret
            || windagent_policy::is_protected_path(
                absolute.as_ref(),
                &workspace.profile().root().to_string_lossy(),
                &workspace.display_root().to_string_lossy(),
            )
        {
            return Err(ErrorCode::PolicyDenied);
        }
        read_text_range(&workspace, &resolved, start, Some(max_lines))
            .map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    match result {
        ReadResult::Text(text) => to_value(FsReadResult {
            content: text.text,
            version: text.version,
            encoding: encoding_name(text.encoding).to_string(),
            eol: eol_name(text.eol).to_string(),
            bom: text.bom,
            total_lines: safe(text.total_lines),
            truncated: text.truncated,
        }),
        ReadResult::Binary(binary) => to_value(FsReadResult {
            content: String::new(),
            version: binary.version,
            encoding: "binary".to_string(),
            eol: "lf".to_string(),
            bom: false,
            total_lines: safe(0),
            truncated: false,
        }),
    }
}

async fn write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsWriteParams = parse(params)?;
    let state = ctx.state();
    let actor = require_workspace(state, &params.workspace_id).await?;
    let lock = actor.busy_turn();
    if let Some(turn_id) = lock.or_else(|| actor.workspace.lock_state().by_turn_id) {
        return Err(ErrorCode::WorkspaceBusy { turn_id });
    }
    if actor.workspace.lock_state().locked {
        return Err(ErrorCode::WorkspaceBusy {
            turn_id: TurnId::from("workspace"),
        });
    }
    let changeset_id = commit_user_changeset(
        &actor.workspace,
        &params.path,
        &params.base_version,
        &params.content,
    )
    .await?;
    to_value(FsWriteResult { changeset_id })
}

async fn search(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsSearchParams = parse(params)?;
    let state = ctx.state();
    let actor = require_workspace(state, &params.workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let pattern = if params.regex.unwrap_or(false) {
        params.query.clone()
    } else {
        escape_regex(&params.query)
    };
    let glob = params.glob.clone();
    let max_results = params.max_results.get().clamp(1, 5000) as usize;
    let result = tokio::task::spawn_blocking(move || {
        windagent_workspace::grep(
            &workspace,
            &GrepOptions {
                pattern: &pattern,
                glob: glob.as_deref(),
                case_insensitive: false,
                max_results,
                include_secret: false,
                path_prefix: None,
            },
        )
        .map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    to_value(FsSearchResult {
        matches: result
            .matches
            .into_iter()
            .map(|hit| FsSearchMatch {
                path: hit.path,
                line: safe(hit.line),
                preview: hit.preview,
            })
            .collect(),
        truncated: result.truncated,
    })
}

fn encoding_name(encoding: TextEncoding) -> &'static str {
    match encoding {
        TextEncoding::Utf8 => "utf-8",
        TextEncoding::Utf8Bom => "utf-8-bom",
        TextEncoding::Utf16Le => "utf-16le",
        TextEncoding::Utf16Be => "utf-16be",
        TextEncoding::Legacy => "windows-1252",
    }
}

fn eol_name(eol: Eol) -> &'static str {
    match eol {
        Eol::Lf => "lf",
        Eol::Crlf => "crlf",
        Eol::Mixed => "mixed",
    }
}

/// Escapes a literal query so `fs/search` with `regex:false` is literal.
pub(crate) fn escape_regex(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(
            character,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}
