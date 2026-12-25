//! `fs/*` handlers (API-G3-003).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    FS_READ, FS_SEARCH, FS_TREE, FS_WRITE, FsReadParams, FsReadResult, FsSearchMatch,
    FsSearchParams, FsSearchResult, FsTreeEntry, FsTreeParams, FsTreeResult, FsWriteParams,
    FsWriteResult, TreeEntryKind,
};
use windagent_workspace::{Eol, TextEncoding};

use super::{HandlerResult, HostContext, parse, safe, to_value};
use crate::files::ops;
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(FS_TREE, "fs", |ctx, params| Box::pin(tree(ctx, params)));
    router.register(FS_READ, "fs", |ctx, params| Box::pin(read(ctx, params)));
    router.register(FS_WRITE, "fs", |ctx, params| Box::pin(write(ctx, params)));
    router.register(FS_SEARCH, "fs", |ctx, params| Box::pin(search(ctx, params)));
}

async fn tree(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsTreeParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let depth = params.depth.get().min(3) as u32;
    let page = ops::tree(
        state,
        &params.workspace_id,
        &params.path,
        depth,
        params.cursor.as_deref(),
    )
    .await?;
    let entries: Vec<FsTreeEntry> = page
        .entries
        .into_iter()
        .map(|entry| FsTreeEntry {
            path: entry.path,
            kind: match entry.kind {
                TreeEntryKind::File => TreeEntryKind::File,
                TreeEntryKind::Directory => TreeEntryKind::Directory,
            },
            is_secret: entry.secret,
            is_ignored: entry.ignored,
        })
        .collect();
    to_value(FsTreeResult {
        entries,
        next_cursor: page.next_cursor,
    })
}

async fn read(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsReadParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let max_lines = params.max_lines.map(|value| value.get()).unwrap_or(2000);
    let result = ops::read(
        state,
        &params.workspace_id,
        &params.path,
        params.start_line.map(|value| value.get()),
        max_lines,
    )
    .await?;
    to_value(FsReadResult {
        content: result.content,
        version: result.version,
        encoding: encoding_name(result.encoding).to_string(),
        eol: eol_name(result.eol).to_string(),
        bom: result.bom,
        total_lines: result.total_lines,
        truncated: result.truncated,
    })
}

async fn write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: FsWriteParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let changeset_id = ops::write(
        state,
        &params.workspace_id,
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
    state.wait_journals().await;
    let result = ops::search(
        state,
        &params.workspace_id,
        &params.query,
        params.regex.unwrap_or(false),
        params.glob,
        false,
        params.max_results.get(),
    )
    .await?;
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

fn encoding_name(encoding: Option<TextEncoding>) -> &'static str {
    match encoding {
        None => "binary",
        Some(TextEncoding::Utf8) => "utf-8",
        Some(TextEncoding::Utf8Bom) => "utf-8-bom",
        Some(TextEncoding::Utf16Le) => "utf-16le",
        Some(TextEncoding::Utf16Be) => "utf-16be",
        Some(TextEncoding::Legacy) => "windows-1252",
    }
}

fn eol_name(eol: Eol) -> &'static str {
    match eol {
        Eol::Lf => "lf",
        Eol::Crlf => "crlf",
        Eol::Mixed => "mixed",
    }
}
