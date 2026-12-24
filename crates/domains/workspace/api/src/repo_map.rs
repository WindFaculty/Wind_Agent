//! The ranked map of a project.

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
