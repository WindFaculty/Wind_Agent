//! `file.*`: the workspace tree, text files, search and HTML preview.

use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};

use windagent_agent::wire::WireCode as _;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::file::{
    FileEncoding, FileFind, FileFindItem, FileFindParams, FileFindResult, FileKind, FileList,
    FileListEntry, FileListParams, FileListResult, FilePreviewOpen, FilePreviewOpenParams,
    FilePreviewOpenResult, FileRead, FileReadParams, FileReadResult, FileSearch, FileSearchMatch,
    FileSearchParams, FileSearchResult, FileWrite, FileWriteParams, FileWriteResult, LineEnding,
};
use windagent_api_v4::ns::workspace::WorkspaceTopic;
use windagent_api_v4::value::{Cursor, SafeU64};
use windagent_preview::{Preview, PreviewError, PreviewOptions, PreviewSource};
use windagent_protocol::v3::{self, TreeEntryKind};
use windagent_rpc::Router;
use windagent_workspace::{GrepOptions, PathError, ResolvedPath, Workspace, paths::path_string};

use super::{Bridge, Result, convert, error};
use crate::rpc::handlers::{files::escape_regex, require_workspace};
use crate::state::HostState;

/// Largest file the preview server reads, or opens.
const MAX_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;

/// Most matches one search returns.
const MAX_SEARCH_RESULTS: usize = 5000;

/// A page of a tree is walked again for the next one, so pages are larger here
/// than in other lists.
const DEFAULT_LIST_PAGE: usize = 500;
const MAX_LIST_PAGE: usize = 2000;

/// The preview server of a host; it starts with the first preview.
#[derive(Default)]
pub struct Previews(Mutex<Option<Preview>>);

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<FileList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router.handle::<FileRead, _, _>(|bridge, params| async move { read(&bridge, params).await });
    router.handle::<FileWrite, _, _>(|bridge, params| async move { write(&bridge, params).await });
    router
        .handle::<FileSearch, _, _>(|bridge, params| async move { search(&bridge, params).await });
    router.handle::<FileFind, _, _>(|bridge, params| async move { find(&bridge, params).await });
    router.handle::<FilePreviewOpen, _, _>(|bridge, params| async move {
        preview_open(&bridge, params).await
    });
}

async fn list(bridge: &Bridge, params: FileListParams) -> Result<FileListResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.as_str());
    let actor = require_workspace(&bridge.state, &workspace_id)
        .await
        .map_err(error::from_code)?;
    let watermark = bridge
        .hub
        .watermark::<WorkspaceTopic>(Some(params.workspace_id.as_str()));
    // The page starts after the last path of the previous one, so new entries
    // before it do not shift a page that is already read.
    let after = match params.cursor.as_ref() {
        Some(cursor) if cursor.as_str().is_empty() => {
            return Err(crate::v4::session::bad_cursor());
        }
        Some(cursor) => Some(cursor.as_str().to_owned()),
        None => None,
    };
    let workspace = Arc::clone(&actor.workspace);
    let path = params.path.clone();
    let depth = params.depth.min(3);
    let entries = tokio::task::spawn_blocking(move || {
        let resolved = windagent_workspace::resolve(&workspace, &path, None)
            .map_err(|error| error.error_code())?;
        windagent_workspace::list_tree(&workspace, &resolved, depth, true)
            .map_err(|error| error.error_code())
    })
    .await
    .map_err(error::internal)?
    .map_err(error::from_code)?;
    let limit = params
        .limit
        .map_or(DEFAULT_LIST_PAGE, |limit| limit as usize)
        .clamp(1, MAX_LIST_PAGE);
    let mut items = Vec::new();
    let mut next_cursor = None;
    for entry in entries {
        if after
            .as_ref()
            .is_some_and(|after| entry.path.as_str() <= after.as_str())
        {
            continue;
        }
        if items.len() == limit {
            next_cursor = items
                .last()
                .map(|last: &FileListEntry| Cursor::from(last.path.clone()));
            break;
        }
        items.push(FileListEntry {
            path: entry.path,
            kind: match entry.kind {
                TreeEntryKind::File => FileKind::File,
                TreeEntryKind::Directory => FileKind::Directory,
            },
            is_secret: entry.secret,
            is_ignored: entry.ignored,
        });
    }
    Ok(FileListResult {
        items,
        next_cursor,
        watermark,
    })
}

async fn read(bridge: &Bridge, params: FileReadParams) -> Result<FileReadResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.as_str());
    let (start_line, max_lines) = match params.range {
        Some(range) => {
            if range.start_line.get() < 1 || range.end_line.get() < range.start_line.get() {
                return Err(error::invalid("range", "Khoảng dòng không hợp lệ."));
            }
            (
                Some(range.start_line.get()),
                range.end_line.get() - range.start_line.get() + 1,
            )
        }
        None => (None, 2000),
    };
    reject_secret(
        bridge,
        &workspace_id,
        &params.path,
        "Tệp có thể chứa bí mật nên không đọc được.",
    )
    .await?;
    // Taken before the file, so a later change is never missed.
    let watermark = bridge
        .hub
        .watermark::<WorkspaceTopic>(Some(params.workspace_id.as_str()));
    let result: v3::FsReadResult = bridge
        .v3(
            "fs/read",
            &v3::FsReadParams {
                workspace_id,
                path: params.path,
                start_line: start_line.map(v3::SafeU64::saturating),
                max_lines: Some(v3::SafeU64::saturating(max_lines)),
            },
        )
        .await?;
    let encoding = match result.encoding.as_str() {
        "utf-8" => FileEncoding::Utf8,
        "utf-8-bom" => FileEncoding::Utf8Bom,
        "utf-16le" => FileEncoding::Utf16Le,
        "utf-16be" => FileEncoding::Utf16Be,
        "windows-1252" => FileEncoding::Windows1252,
        "binary" => FileEncoding::Binary,
        other => return Err(error::internal(format!("unknown encoding {other}"))),
    };
    let eol = match result.eol.as_str() {
        "lf" => LineEnding::Lf,
        "crlf" => LineEnding::Crlf,
        "mixed" => LineEnding::Mixed,
        other => return Err(error::internal(format!("unknown line ending {other}"))),
    };
    let truncated = result.truncated || start_line.is_some_and(|start| start > 1);
    Ok(FileReadResult {
        content: result.content,
        version: convert::file_version(result.version),
        encoding,
        eol,
        has_bom: result.bom,
        total_lines: convert::num(result.total_lines),
        truncated,
        watermark,
    })
}

async fn write(bridge: &Bridge, params: FileWriteParams) -> Result<FileWriteResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.as_str());
    reject_secret(
        bridge,
        &workspace_id,
        &params.path,
        "Tệp có thể chứa bí mật nên không ghi được.",
    )
    .await?;
    let written: v3::FsWriteResult = bridge
        .v3(
            "fs/write",
            &v3::FsWriteParams {
                workspace_id: workspace_id.clone(),
                path: params.path.clone(),
                base_version: convert::v3_file_version(params.expected_version),
                content: params.content,
            },
        )
        .await?;
    bridge.settled().await;
    let after: v3::FsReadResult = bridge
        .v3(
            "fs/read",
            &v3::FsReadParams {
                workspace_id,
                path: params.path,
                start_line: None,
                max_lines: Some(v3::SafeU64::saturating(0)),
            },
        )
        .await?;
    Ok(FileWriteResult {
        change_id: written.changeset_id.as_str().into(),
        version: convert::file_version(after.version),
    })
}

async fn search(bridge: &Bridge, params: FileSearchParams) -> Result<FileSearchResult> {
    if params.query.is_empty() {
        return Err(error::invalid(
            "query",
            "Chuỗi tìm kiếm không được để trống.",
        ));
    }
    if params.max_results < 1 {
        return Err(error::invalid("max_results", "max_results phải lớn hơn 0."));
    }
    let workspace = workspace(bridge, params.workspace_id.as_str()).await?;
    let result = tokio::task::spawn_blocking(move || {
        let pattern = if params.regex == Some(true) {
            params.query
        } else {
            escape_regex(&params.query)
        };
        windagent_workspace::grep(
            &workspace,
            &GrepOptions {
                pattern: &pattern,
                glob: params.glob.as_deref(),
                case_insensitive: params.case_sensitive != Some(true),
                max_results: (params.max_results as usize).min(MAX_SEARCH_RESULTS),
                include_secret: false,
                path_prefix: None,
            },
        )
        .map_err(|error| error.error_code())
    })
    .await
    .map_err(error::internal)?
    .map_err(|code| match code {
        v3::ErrorCode::InvalidParams => {
            error::invalid("query", "Mẫu tìm kiếm hoặc bộ lọc tệp không hợp lệ.")
        }
        code => error::from_code(code),
    })?;
    Ok(FileSearchResult {
        items: result
            .matches
            .into_iter()
            .map(|hit| FileSearchMatch {
                path: hit.path,
                line: SafeU64::new(hit.line),
                preview: hit.preview,
            })
            .collect(),
        truncated: result.truncated,
    })
}

async fn find(bridge: &Bridge, params: FileFindParams) -> Result<FileFindResult> {
    if params.query.is_empty() {
        return Err(error::invalid(
            "query",
            "Chuỗi tìm kiếm không được để trống.",
        ));
    }
    let workspace = workspace(bridge, params.workspace_id.as_str()).await?;
    let files = tokio::task::spawn_blocking(move || {
        windagent_workspace::search::walk_files(&workspace, true)
            .map_err(|error| error.error_code())
    })
    .await
    .map_err(error::internal)?
    .map_err(error::from_code)?;
    let paths = files.iter().map(|path| path_string(path)).collect();
    let limit = crate::v4::session::page_size(params.limit);
    Ok(FileFindResult {
        items: best_paths(paths, &params.query, limit)
            .into_iter()
            .map(|path| FileFindItem { path })
            .collect(),
    })
}

/// Paths that contain `query`, ignoring case; a match in the file name first.
fn best_paths(paths: Vec<String>, query: &str, limit: usize) -> Vec<String> {
    let needle = query.replace('\\', "/").to_lowercase();
    let mut found: Vec<(bool, String)> = paths
        .into_iter()
        .filter_map(|path| {
            let lower = path.to_lowercase();
            let name = lower.rsplit('/').next().unwrap_or_default();
            lower
                .contains(&needle)
                .then(|| (!name.contains(&needle), path))
        })
        .collect();
    found.sort();
    found.truncate(limit);
    found.into_iter().map(|(_, path)| path).collect()
}

async fn workspace(bridge: &Bridge, id: &str) -> Result<Arc<Workspace>> {
    let actor = require_workspace(&bridge.state, &v3::WorkspaceId::from(id))
        .await
        .map_err(error::from_code)?;
    Ok(Arc::clone(&actor.workspace))
}

pub(super) async fn reject_secret(
    bridge: &Bridge,
    workspace_id: &v3::WorkspaceId,
    path: &str,
    message: &'static str,
) -> Result<()> {
    let actor = require_workspace(&bridge.state, workspace_id)
        .await
        .map_err(error::from_code)?;
    let workspace = Arc::clone(&actor.workspace);
    let path = path.to_owned();
    let secret = tokio::task::spawn_blocking(move || {
        windagent_workspace::resolve(&workspace, &path, None).is_ok_and(|resolved| resolved.secret)
    })
    .await
    .map_err(error::internal)?;
    if secret {
        return Err(ApiError::new(ErrorCode::SecretFile, message));
    }
    Ok(())
}

async fn preview_open(
    bridge: &Bridge,
    params: FilePreviewOpenParams,
) -> Result<FilePreviewOpenResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.as_str());
    let actor = require_workspace(&bridge.state, &workspace_id)
        .await
        .map_err(error::from_code)?;
    let workspace = Arc::clone(&actor.workspace);
    let path = params.path.clone();
    let checked = tokio::task::spawn_blocking(move || resolve_preview(&workspace, &path))
        .await
        .map_err(error::internal)?;
    if let Err(deny) = checked {
        return Err(deny.api_error());
    }
    open_preview(bridge, params.workspace_id.as_str(), &params.path)
}

#[derive(Clone, Copy, Debug)]
enum PreviewDeny {
    NotFound,
    Forbidden,
    Secret,
    Protected,
    TooLarge,
}

impl PreviewDeny {
    fn api_error(self) -> ApiError {
        match self {
            Self::NotFound => error::from_code(v3::ErrorCode::NotFound),
            Self::Forbidden => error::from_code(v3::ErrorCode::PathOutOfScope),
            Self::Secret => ApiError::new(
                ErrorCode::SecretFile,
                "Tệp có thể chứa bí mật nên không mở xem trước được.",
            ),
            Self::Protected => {
                ApiError::new(ErrorCode::PolicyDenied, "Không mở xem trước được tệp này.")
            }
            Self::TooLarge => error::invalid("path", "Tệp quá lớn để xem trước."),
        }
    }

    fn preview_error(self) -> PreviewError {
        match self {
            Self::NotFound => PreviewError::NotFound,
            Self::TooLarge => PreviewError::TooLarge,
            Self::Forbidden | Self::Secret | Self::Protected => PreviewError::Forbidden,
        }
    }
}

struct WorkspacePreview {
    state: Arc<HostState>,
}

impl PreviewSource for WorkspacePreview {
    fn read(
        &self,
        root_key: &str,
        relative_path: &str,
    ) -> std::result::Result<Vec<u8>, PreviewError> {
        let workspace_id = v3::WorkspaceId::from(root_key);
        let actor = self
            .state
            .workspace(&workspace_id)
            .ok_or(PreviewError::NotFound)?;
        let resolved =
            resolve_preview(&actor.workspace, relative_path).map_err(PreviewDeny::preview_error)?;
        let file = std::fs::File::open(&resolved.absolute).map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => PreviewError::Forbidden,
            _ => PreviewError::NotFound,
        })?;
        let mut bytes = Vec::new();
        file.take(MAX_PREVIEW_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::PermissionDenied => PreviewError::Forbidden,
                _ => PreviewError::NotFound,
            })?;
        if bytes.len() as u64 > MAX_PREVIEW_BYTES {
            return Err(PreviewError::TooLarge);
        }
        Ok(bytes)
    }
}

fn open_preview(bridge: &Bridge, workspace_id: &str, path: &str) -> Result<FilePreviewOpenResult> {
    let mut running = bridge
        .previews
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let preview = match running.take() {
        Some(preview) => preview,
        None => {
            let source = Arc::new(WorkspacePreview {
                state: Arc::clone(&bridge.state),
            });
            Preview::start(source, PreviewOptions::default()).map_err(error::internal)?
        }
    };
    let preview = running.insert(preview);
    let opened = preview
        .open(workspace_id, path)
        .map_err(|deny| match deny {
            PreviewError::NotFound => error::from_code(v3::ErrorCode::NotFound),
            PreviewError::Forbidden => error::from_code(v3::ErrorCode::PathOutOfScope),
            PreviewError::TooLarge => error::invalid("path", "Tệp quá lớn để xem trước."),
        })?;
    Ok(FilePreviewOpenResult {
        url: opened.url,
        expires_ms: SafeU64::new(opened.expires_ms),
    })
}

/// Checks a path the preview server is about to read. The server only refuses
/// paths that are unsafe as text, so everything that depends on the file
/// system is refused here, on every read.
fn resolve_preview(
    workspace: &Workspace,
    path: &str,
) -> std::result::Result<ResolvedPath, PreviewDeny> {
    if !safe_preview_path(path) {
        return Err(PreviewDeny::Forbidden);
    }
    let resolved =
        windagent_workspace::resolve(workspace, path, None).map_err(|error| match error {
            PathError::NotFound { .. } => PreviewDeny::NotFound,
            PathError::OutsideWorkspace { .. }
            | PathError::Invalid { .. }
            | PathError::Io { .. } => PreviewDeny::Forbidden,
        })?;
    if resolved.outside {
        return Err(PreviewDeny::Forbidden);
    }
    // A short 8.3 name, a link to another path or another spelling of the
    // directory gives a canonical path that differs from what was asked for.
    if windagent_workspace::paths::path_string(&resolved.relative) != path {
        return Err(PreviewDeny::Forbidden);
    }
    let mut current = workspace.display_root().to_path_buf();
    for segment in path.split('/') {
        current.push(segment);
        if windagent_platform::fs::is_reparse_point(&current) {
            return Err(PreviewDeny::Forbidden);
        }
    }
    if resolved.secret {
        return Err(PreviewDeny::Secret);
    }
    let absolute = resolved.absolute.to_string_lossy();
    let profile_root = workspace.profile().root().to_string_lossy();
    let display_root = workspace.display_root().to_string_lossy();
    if windagent_policy::is_protected_path(
        absolute.as_ref(),
        profile_root.as_ref(),
        display_root.as_ref(),
    ) {
        return Err(PreviewDeny::Protected);
    }
    let metadata = std::fs::metadata(&resolved.absolute).map_err(|_| PreviewDeny::NotFound)?;
    if !metadata.is_file() {
        return Err(PreviewDeny::NotFound);
    }
    if metadata.len() > MAX_PREVIEW_BYTES {
        return Err(PreviewDeny::TooLarge);
    }
    Ok(resolved)
}

fn safe_preview_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.ends_with(['.', ' '])
                && !windagent_platform::fs::is_device_name(segment)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_in_the_file_name_comes_before_one_in_a_folder() {
        let paths = ["parser/a.rs", "src/Parser.rs", "src/lib.rs", "b/parser.ts"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(
            best_paths(paths.clone(), "parser", 10),
            ["b/parser.ts", "src/Parser.rs", "parser/a.rs"]
        );
        assert_eq!(best_paths(paths.clone(), "SRC\\L", 10), ["src/lib.rs"]);
        assert_eq!(best_paths(paths, "parser", 1), ["b/parser.ts"]);
    }
}
