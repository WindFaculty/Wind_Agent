//! Workspace file tree, reading, writing, search and HTML preview.

use windagent_api_macros::dto;

use crate::value::{
    ChangeId, Cursor, FileVersion, LineRange, SafeU64, Watermark, WorkspaceId,
};

crate::methods! {
    group B;
    /// Lists a folder of the workspace, up to three levels deep.
    query "file.list" FileList(FileListParams) -> FileListResult, v3 ["fs/tree"];
    /// Reads lines of a text file.
    query "file.read" FileRead(FileReadParams) -> FileReadResult, v3 ["fs/read"];
    /// Writes a text file; fails with `conflict` when `expected_version` is stale, `workspace_busy` while a turn holds the lock.
    command "file.write" FileWrite(FileWriteParams) -> FileWriteResult, v3 ["fs/write"];
    /// Searches the workspace for text, line by line.
    query "file.search" FileSearch(FileSearchParams) -> FileSearchResult, v3 ["fs/search"];
    /// Finds files by name or path, matches in the file name first; leaves out files that are hidden or ignored by `.gitignore`.
    query "file.find" FileFind(FileFindParams) -> FileFindResult, v3 [];
    /// Opens a read-only loopback address that serves an HTML file with its CSS and images for an iframe.
    command "file.preview.open" FilePreviewOpen(FilePreviewOpenParams) -> FilePreviewOpenResult, v3 [];
}

#[dto]
pub enum FileKind {
    File,
    Directory,
}

#[dto]
pub struct FileListEntry {
    /// Path relative to the workspace root.
    pub path: String,
    pub kind: FileKind,
    /// `true` when the file may hold a secret; its content is not read.
    pub is_secret: bool,
    /// `true` when hidden or matched by `.gitignore`; still listed, shown dimmed.
    pub is_ignored: bool,
}

#[dto]
pub struct FileListParams {
    pub workspace_id: WorkspaceId,
    /// Folder relative to the workspace root; the root when empty.
    pub path: String,
    /// Levels to list below `path`, capped at 3.
    pub depth: u32,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct FileListResult {
    pub items: Vec<FileListEntry>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `workspace:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub enum FileEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
    /// Not a text file; `content` is empty.
    Binary,
}

#[dto]
pub enum LineEnding {
    Lf,
    Crlf,
    Mixed,
}

#[dto]
pub struct FileReadParams {
    pub workspace_id: WorkspaceId,
    pub path: String,
    /// Lines to read, 1-based with both ends included; the first 2000 lines when omitted.
    pub range: Option<LineRange>,
}

#[dto]
pub struct FileReadResult {
    pub content: String,
    /// Version to pass as `expected_version` when saving.
    pub version: FileVersion,
    pub encoding: FileEncoding,
    pub eol: LineEnding,
    pub has_bom: bool,
    /// Lines in the whole file, not only the returned part.
    pub total_lines: SafeU64,
    /// `true` when the file has lines outside `content`.
    pub truncated: bool,
    /// Position in topic `workspace:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct FileWriteParams {
    pub workspace_id: WorkspaceId,
    pub path: String,
    /// Version the edit is based on; the save fails with `conflict` when the file changed since.
    pub expected_version: FileVersion,
    pub content: String,
}

#[dto]
pub struct FileWriteResult {
    /// Change set recorded for the write.
    pub change_id: ChangeId,
    /// Version of the file after the write.
    pub version: FileVersion,
}

#[dto]
pub struct FileSearchParams {
    pub workspace_id: WorkspaceId,
    pub query: String,
    /// Treat `query` as a regular expression; literal text when omitted or `false`.
    pub regex: Option<bool>,
    /// Match the letter case when `true`; case-insensitive when omitted or `false`.
    pub case_sensitive: Option<bool>,
    /// Glob over workspace paths, such as `src/**/*.rs`.
    pub glob: Option<String>,
    /// Most matches to return, 1 to 5000.
    pub max_results: u32,
}

#[dto]
pub struct FileSearchMatch {
    pub path: String,
    /// 1-based line of the match.
    pub line: SafeU64,
    pub preview: String,
}

#[dto]
pub struct FileSearchResult {
    pub items: Vec<FileSearchMatch>,
    /// `true` when the workspace has more matches than returned.
    pub truncated: bool,
}

#[dto]
pub struct FileFindParams {
    pub workspace_id: WorkspaceId,
    /// Part of a path or file name, ignoring case; a match in the file name ranks first.
    pub query: String,
    /// Most files to return; 50 when omitted, at most 200.
    pub limit: Option<u32>,
}

#[dto]
pub struct FileFindItem {
    /// Path relative to the workspace root.
    pub path: String,
}

#[dto]
pub struct FileFindResult {
    pub items: Vec<FileFindItem>,
}

#[dto]
pub struct FilePreviewOpenParams {
    pub workspace_id: WorkspaceId,
    pub path: String,
}

#[dto]
pub struct FilePreviewOpenResult {
    /// Loopback address for the iframe; it stops working after `expires_ms`.
    pub url: String,
    /// Epoch milliseconds when the address stops working.
    pub expires_ms: SafeU64,
}
