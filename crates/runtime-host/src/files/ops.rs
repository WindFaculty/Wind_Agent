//! File operations shared by protocol v3 handlers and API v4.

use std::sync::Arc;

use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{ChangeSetId, ErrorCode, SafeU64, TurnId, VersionToken, WorkspaceId};
use windagent_workspace::{
    Eol, GrepOptions, GrepResult, ReadResult, TextEncoding, TreeEntry, list_tree, paths::resolve,
    read_text_range,
};

use crate::sessions::{Sessions, commit_user_changeset};

/// Result of reading a file.
pub(crate) struct ReadFile {
    pub content: String,
    pub version: VersionToken,
    /// `None` for a binary file.
    pub encoding: Option<TextEncoding>,
    pub eol: Eol,
    pub bom: bool,
    pub total_lines: SafeU64,
    pub truncated: bool,
}

/// One page of `fs/tree`.
pub(crate) struct TreePage {
    pub entries: Vec<TreeEntry>,
    pub next_cursor: Option<String>,
}

pub(crate) async fn tree_entries(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    path: &str,
    depth: u32,
) -> Result<Vec<TreeEntry>, ErrorCode> {
    let actor = state.ensure_workspace(workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let resolved = resolve(&workspace, &path, None).map_err(|error| error.error_code())?;
        list_tree(&workspace, &resolved, depth, true).map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
}

pub(crate) async fn tree(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    path: &str,
    depth: u32,
    cursor: Option<&str>,
) -> Result<TreePage, ErrorCode> {
    let entries = tree_entries(state, workspace_id, path, depth).await?;
    let offset: usize = cursor.and_then(|cursor| cursor.parse().ok()).unwrap_or(0);
    let page_len = 2000usize;
    let mut page = Vec::new();
    let mut next_cursor = None;
    for (index, entry) in entries.iter().enumerate().skip(offset) {
        if page.len() >= page_len {
            next_cursor = Some(index.to_string());
            break;
        }
        page.push(entry.clone());
    }
    Ok(TreePage {
        entries: page,
        next_cursor,
    })
}

pub(crate) async fn read(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    path: &str,
    start_line: Option<u64>,
    max_lines: u64,
) -> Result<ReadFile, ErrorCode> {
    let actor = state.ensure_workspace(workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let path = path.to_owned();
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
        read_text_range(&workspace, &resolved, start_line, Some(max_lines))
            .map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    Ok(match result {
        ReadResult::Text(text) => ReadFile {
            content: text.text,
            version: text.version,
            encoding: Some(text.encoding),
            eol: text.eol,
            bom: text.bom,
            total_lines: SafeU64::saturating(text.total_lines),
            truncated: text.truncated,
        },
        ReadResult::Binary(binary) => ReadFile {
            content: String::new(),
            version: binary.version,
            encoding: None,
            eol: Eol::Lf,
            bom: false,
            total_lines: SafeU64::new(0),
            truncated: false,
        },
    })
}

pub(crate) async fn write(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    path: &str,
    base_version: &VersionToken,
    content: &str,
) -> Result<ChangeSetId, ErrorCode> {
    let actor = state.ensure_workspace(workspace_id).await?;
    let lock = actor.busy_turn();
    if let Some(turn_id) = lock.or_else(|| actor.workspace.lock_state().by_turn_id) {
        return Err(ErrorCode::WorkspaceBusy { turn_id });
    }
    if actor.workspace.lock_state().locked {
        return Err(ErrorCode::WorkspaceBusy {
            turn_id: TurnId::from("workspace"),
        });
    }
    commit_user_changeset(&actor.workspace, path, base_version, content).await
}

pub(crate) async fn search(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    query: &str,
    regex: bool,
    glob: Option<String>,
    case_insensitive: bool,
    max_results: u64,
) -> Result<GrepResult, ErrorCode> {
    let actor = state.ensure_workspace(workspace_id).await?;
    let workspace = Arc::clone(&actor.workspace);
    let pattern = if regex {
        query.to_owned()
    } else {
        escape_regex(query)
    };
    let max_results = max_results.clamp(1, 5000) as usize;
    tokio::task::spawn_blocking(move || {
        windagent_workspace::grep(
            &workspace,
            &GrepOptions {
                pattern: &pattern,
                glob: glob.as_deref(),
                case_insensitive,
                max_results,
                include_secret: false,
                path_prefix: None,
            },
        )
        .map_err(|error| error.error_code())
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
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
