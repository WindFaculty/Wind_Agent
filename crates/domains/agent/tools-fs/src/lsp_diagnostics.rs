//! Diff diagnostics around committed edit tool ChangeSets (DES-G5-209).
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use lsp_types::{Diagnostic, DiagnosticSeverity};
use windagent_code_api::LspLanguage;
use windagent_disk::path_string;
use windagent_policy_api::Decision;
use windagent_workspace_api::ReadResult;
use windagent_workspace_api::ResolvedPath;
use windagent_workspace_api::Workspace;
use windagent_workspace_api::{ChangeSet, OpKind};

use windagent_agent_api::lsp::{LspService, language_id};
use windagent_agent_api::tool::{FileActionKind, ToolContext, file_action};

pub(super) struct Pending {
    service: Arc<dyn LspService>,
    files: Vec<File>,
    attach: bool,
}

struct File {
    path: ResolvedPath,
    language: LspLanguage,
    existed: bool,
    removed: bool,
    before: Option<Vec<Diagnostic>>,
}

pub(super) async fn prepare(ctx: &ToolContext, change: &ChangeSet) -> Option<Pending> {
    let service = ctx.session.lsp_service()?;
    let attach = service.attach_diagnostics();
    let rules = ctx.session.rules().ok()?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for op in &change.ops {
        if op.kind == OpKind::Update && op.to.is_none() && op.pre_hash == op.post_hash {
            continue;
        }
        let removed = op.kind == OpKind::Delete || op.to.is_some();
        let targets = std::iter::once((&op.path, op.kind != OpKind::Create, removed))
            .chain(op.to.iter().map(|path| (path, false, false)));
        for (path, existed, removed) in targets {
            let Some((language, _)) = language_id(path) else {
                continue;
            };
            let display = path_string(path);
            if !seen.insert(display.to_lowercase())
                || !file_action(&*ctx.workspace, &display, FileActionKind::Read).is_ok_and(
                    |action| {
                        matches!(
                            ctx.session.policy().evaluate(&action, &rules),
                            Decision::Allow
                        )
                    },
                )
            {
                continue;
            }
            if let Ok(path) = ctx.workspace.resolve(&display, None)
                && !path.secret
            {
                files.push(File {
                    path,
                    language,
                    existed,
                    removed,
                    before: None,
                });
            }
        }
    }
    let before = join_all(
        files
            .iter_mut()
            .filter(|file| attach && !file.removed)
            .map(|file| {
                let service = &service;
                async move {
                    file.before = if file.existed {
                        diagnostics(ctx, service.as_ref(), file).await
                    } else {
                        Some(Vec::new())
                    };
                }
            }),
    );
    tokio::select! {
        () = ctx.cancel.cancelled() => return None,
        _ = before => {}
    }
    Some(Pending {
        service,
        files,
        attach,
    })
}

/// New LSP errors the proposed (not yet committed) ChangeSet would introduce,
/// computed by querying the service with each op's `new_bytes` text against
/// the before-image captured by [`prepare`]. Empty when no LSP is attached,
/// diagnostics are not attached, or a file has no proposed text (delete /
/// pure rename destination).
pub(super) async fn check_proposed(
    ctx: &ToolContext,
    pending: &Pending,
    change: &ChangeSet,
) -> Vec<String> {
    if !pending.attach {
        return Vec::new();
    }
    let service = &pending.service;
    let results = join_all(pending.files.iter().filter(|file| !file.removed).map(
        |file| async move {
            let Some(before) = &file.before else {
                return Vec::new();
            };
            let Some(text) = proposed_text(change, &file.path.display) else {
                return Vec::new();
            };
            match diagnostics_for_text(ctx, service.as_ref(), file, text).await {
                Some(after) => new_errors(&file.path.display, before, after),
                None => Vec::new(),
            }
        },
    ));
    tokio::select! {
        () = ctx.cancel.cancelled() => Vec::new(),
        results = results => results.into_iter().flatten().collect(),
    }
}

fn proposed_text(change: &ChangeSet, display: &str) -> Option<String> {
    let op = change.ops.iter().find(|op| {
        op.to
            .as_deref()
            .is_some_and(|to| path_string(to) == display)
            || path_string(&op.path) == display
    })?;
    let bytes = op.new_bytes.as_ref()?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

pub(super) async fn after_commit(
    ctx: &ToolContext,
    pending: Option<Pending>,
    proposed: Option<Vec<String>>,
) -> Vec<String> {
    let Some(Pending {
        service,
        files,
        attach,
    }) = pending
    else {
        return proposed.unwrap_or_default();
    };
    let proposed_known = proposed.is_some();
    let results = join_all(files.iter().map(|file| {
        let service = &service;
        async move {
            if file.removed {
                let _ = tokio::time::timeout(
                    budget(file.language),
                    service.close_document(&*ctx.workspace, &file.path.absolute),
                )
                .await;
                return Vec::new();
            }
            if !attach {
                let _ = tokio::time::timeout(budget(file.language), async {
                    if let Some(text) = source(ctx, file).await {
                        service
                            .sync_existing(&*ctx.workspace, &file.path.absolute, text)
                            .await;
                    }
                })
                .await;
                return Vec::new();
            }
            if proposed_known {
                // Diagnostics already ran on the proposed text (identical to
                // the committed text); do not query the server twice.
                return Vec::new();
            }
            let after = diagnostics(ctx, service.as_ref(), file).await;
            match (&file.before, after) {
                (Some(before), Some(after)) => new_errors(&file.path.display, before, after),
                _ => Vec::new(),
            }
        }
    }));
    let collected: Vec<String> = tokio::select! {
        () = ctx.cancel.cancelled() => Vec::new(),
        results = results => results.into_iter().flatten().collect(),
    };
    proposed.unwrap_or(collected)
}

fn budget(language: LspLanguage) -> Duration {
    // DES-G5-209: 2 s for TypeScript/Python, 8 s for Rust.
    match language {
        LspLanguage::Rust => Duration::from_secs(8),
        _ => Duration::from_secs(2),
    }
}

async fn diagnostics(
    ctx: &ToolContext,
    service: &dyn LspService,
    file: &File,
) -> Option<Vec<Diagnostic>> {
    let text = source(ctx, file).await?;
    diagnostics_for_text(ctx, service, file, text).await
}

async fn diagnostics_for_text(
    ctx: &ToolContext,
    service: &dyn LspService,
    file: &File,
    text: String,
) -> Option<Vec<Diagnostic>> {
    tokio::time::timeout(budget(file.language), async {
        service
            .diagnostics(&*ctx.workspace, &file.path.absolute, text)
            .await
            .ok()
    })
    .await
    .ok()
    .flatten()
}

async fn source(ctx: &ToolContext, file: &File) -> Option<String> {
    let workspace = Arc::clone(&ctx.workspace);
    let display = file.path.display.clone();
    tokio::task::spawn_blocking(move || read_source(&*workspace, &display))
        .await
        .ok()?
}

fn read_source(workspace: &dyn Workspace, display: &str) -> Option<String> {
    let path = workspace.resolve(display, None).ok()?;
    if path.secret || std::fs::metadata(&path.absolute).ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    match workspace.read_text(&path).ok()? {
        ReadResult::Text(file) => Some(file.text),
        ReadResult::Binary(_) => None,
    }
}

fn new_errors(path: &str, before: &[Diagnostic], after: Vec<Diagnostic>) -> Vec<String> {
    // Preserve multiplicity without treating an unchanged error on a shifted
    // line as new.
    let key = |d: &Diagnostic| (d.source.clone(), d.code.clone(), d.message.clone());
    let mut existing = HashMap::new();
    for d in before
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
    {
        *existing.entry(key(d)).or_insert(0usize) += 1;
    }
    after
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .filter(|d| {
            if let Some(count) = existing.get_mut(&key(d))
                && *count > 0
            {
                *count -= 1;
                return false;
            }
            true
        })
        .take(3)
        .map(|d| diagnostic_line(path, d))
        .collect()
}

pub fn diagnostic_line(path: &str, diagnostic: &Diagnostic) -> String {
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

/// `text` cut to at most `bytes` bytes, ending in "..." when cut.
pub fn trim(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.into();
    }
    let end = text.floor_char_boundary(bytes.saturating_sub(3));
    format!("{}...", &text[..end])
}
