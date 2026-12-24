//! What a search takes and returns.

use crate::TreeEntryKind;

/// Largest file scanned by a content search.
pub const GREP_FILE_LIMIT: u64 = 2 * 1024 * 1024;
/// Largest tree depth the engine accepts, per API-G3-003.
pub const MAX_TREE_DEPTH: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: String,
    pub kind: TreeEntryKind,
    pub ignored: bool,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepMatch {
    pub path: String,
    pub line: u64,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrepResult {
    pub matches: Vec<GrepMatch>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct GrepOptions<'a> {
    pub pattern: &'a str,
    pub glob: Option<&'a str>,
    pub case_insensitive: bool,
    pub max_results: usize,
    /// Only pass `true` after the user approved reading secret files.
    pub include_secret: bool,
    /// Workspace-relative path prefix (a directory or a file, `/` separators);
    /// only matches at or below it count toward `max_results`. `None` (or
    /// `""`/`"."`) searches the whole workspace.
    pub path_prefix: Option<&'a str>,
}

impl Default for GrepOptions<'_> {
    fn default() -> Self {
        Self {
            pattern: "",
            glob: None,
            case_insensitive: false,
            max_results: 100,
            include_secret: false,
            path_prefix: None,
        }
    }
}

/// Cuts a matching line to what a result shows.
#[must_use]
pub fn truncate_preview(line: &str) -> String {
    const MAX: usize = 300;
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let mut preview: String = line.chars().take(MAX).collect();
    preview.push('…');
    preview
}
