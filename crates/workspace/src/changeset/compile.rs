//! Compiles create/update/delete/rename requests into a [`ChangeSet`].
//!
//! Edits are applied to the decoded, LF-normalised text and then re-encoded
//! with the original encoding, BOM and EOL style. With mixed line endings,
//! lines that did not change keep their original terminator and new lines use
//! the dominant style. Legacy and binary files are refused with
//! `invalid_params`.
//!
//! # `apply_patch` format
//!
//! The Codex patch envelope is supported:
//!
//! ```text
//! *** Begin Patch
//! *** Add File: notes.txt
//! +first line
//! *** Update File: src/lib.rs
//! @@ fn main
//!  unchanged context
//! -old line
//! +new line
//! *** Move to: src/main.rs
//! *** Delete File: obsolete.txt
//! *** End Patch
//! ```
//!
//! `Update File` may carry several `@@` hunks. A blank line inside a hunk is
//! an empty context line. `*** Add File` and `*** Delete File` take no body and
//! no hunks respectively; `*** Move to` renames after applying the hunks.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use similar::{DiffOp, TextDiff};
use windagent_types::{SessionId, ToolCallId, TurnId};
use windagent_workspace_api::{ChangeSource, VersionToken};

use crate::changeset::{ChangeSet, ChangeSetHunk, ChangeSetMeta, ChangeSetOp, OpKind, hunk_id};
use crate::error::WorkspaceError;
use crate::paths::{self, PathWorkspace, path_string, validate_relative};
use crate::read::{Document, read_file_with_version};
use crate::util::sha256_hex;

/// One edit applied to an existing file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Replace the whole file content (line endings are normalised).
    Text(String),
    /// Apply a Codex-style `*** Begin Patch` envelope.
    ApplyPatch(String),
    /// Replace an exact string; without `replace_all` it must occur once.
    StrReplace {
        old: String,
        new: String,
        replace_all: bool,
    },
}

/// Builds a ChangeSet from file operations.
pub struct ChangeSetDraft {
    workspace: Arc<dyn PathWorkspace>,
    meta: ChangeSetMeta,
    ops: Vec<ChangeSetOp>,
}

impl std::fmt::Debug for ChangeSetDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChangeSetDraft")
            .field("meta", &self.meta)
            .field("ops", &self.ops)
            .finish()
    }
}

impl ChangeSetDraft {
    pub fn new<W>(workspace: Arc<W>) -> Self
    where
        W: PathWorkspace + 'static,
    {
        let workspace: Arc<dyn PathWorkspace> = workspace;
        Self {
            workspace,
            meta: ChangeSetMeta::default(),
            ops: Vec::new(),
        }
    }

    #[must_use]
    pub fn meta(mut self, meta: ChangeSetMeta) -> Self {
        self.meta = meta;
        self
    }

    #[must_use]
    pub fn source(mut self, source: ChangeSource) -> Self {
        self.meta.source = source;
        self
    }

    #[must_use]
    pub fn session(mut self, session_id: Option<SessionId>) -> Self {
        self.meta.session_id = session_id;
        self
    }

    #[must_use]
    pub fn turn(mut self, turn_id: Option<TurnId>) -> Self {
        self.meta.turn_id = turn_id;
        self
    }

    #[must_use]
    pub fn tool_call(mut self, tool_call_id: Option<ToolCallId>) -> Self {
        self.meta.tool_call_id = tool_call_id;
        self
    }

    /// Adds a `create` op. The file must not exist.
    pub fn create(self, path: &str, text: impl Into<String>) -> Result<Self, WorkspaceError> {
        self.create_bytes(path, text.into().into_bytes())
    }

    /// Adds a `create` op with raw bytes. Content that is not UTF-8 text gets
    /// no hunks and is reported as binary.
    pub fn create_bytes(mut self, path: &str, bytes: Vec<u8>) -> Result<Self, WorkspaceError> {
        let resolved = self.resolve(path)?;
        if resolved.absolute.exists() {
            return Err(WorkspaceError::InvalidParams(format!(
                "create target already exists: {path}"
            )));
        }
        paths::validate_parent_chain(self.workspace.root(), &resolved.absolute)?;
        let hunks = match utf8_text(&bytes) {
            Some(text) => diff_hunks(&resolved.display, "", &normalize_lf(text)),
            None => Vec::new(),
        };
        let post_hash = sha256_hex(&bytes);
        self.ops.push(ChangeSetOp {
            kind: OpKind::Create,
            path: resolved.relative,
            to: None,
            base: None,
            new_bytes: Some(bytes),
            pre_hash: None,
            post_hash: Some(post_hash),
            added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
            removed: 0,
            hunks,
        });
        Ok(self)
    }

    /// Adds an `update` op; `base` is the version from the agent's last read.
    pub fn update(
        mut self,
        path: &str,
        base: &VersionToken,
        edit: Edit,
    ) -> Result<Self, WorkspaceError> {
        let resolved = self.resolve(path)?;
        let (bytes, version) = read_file_with_version(&resolved.absolute)?;
        check_base(&resolved.relative, base, &version)?;
        let document = Document::load(&resolved.absolute, &bytes)?;
        let old_lf = document.lf_text();
        let (new_lf, move_to) = match edit {
            Edit::Text(text) => (normalize_lf(&text), None),
            Edit::ApplyPatch(patch) => {
                let sections = parse_patch(&patch)?;
                match sections.as_slice() {
                    [
                        PatchSection::Update {
                            path: patch_path,
                            move_to,
                            hunks,
                        },
                    ] => {
                        if !same_relative(&resolved.relative, patch_path) {
                            return Err(WorkspaceError::InvalidPatch(format!(
                                "patch updates {patch_path} but the op is for {}",
                                resolved.display
                            )));
                        }
                        (apply_hunks(&old_lf, hunks)?, move_to.clone())
                    }
                    _ => {
                        return Err(WorkspaceError::InvalidParams(
                            "an update op accepts exactly one *** Update File section".to_string(),
                        ));
                    }
                }
            }
            Edit::StrReplace {
                old,
                new,
                replace_all,
            } => (str_replace(&old_lf, &old, &new, replace_all)?, None),
        };
        let new_bytes = document.encode_edited(&old_lf, &new_lf)?;
        let hunks = diff_hunks(&resolved.display, &old_lf, &new_lf);
        let mut op = ChangeSetOp {
            kind: OpKind::Update,
            path: resolved.relative,
            to: None,
            base: Some(base.clone()),
            pre_hash: Some(sha256_hex(&bytes)),
            post_hash: Some(sha256_hex(&new_bytes)),
            added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
            removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
            hunks,
            new_bytes: Some(new_bytes),
        };
        if let Some(move_to) = move_to {
            let target = self.resolve(&move_to)?;
            if target.absolute.exists() {
                return Err(WorkspaceError::InvalidParams(format!(
                    "move destination already exists: {move_to}"
                )));
            }
            paths::validate_parent_chain(self.workspace.root(), &target.absolute)?;
            op.to = Some(target.relative);
            op.kind = OpKind::Update;
        }
        self.ops.push(op);
        Ok(self)
    }

    /// Adds an `update` op that replaces the whole file with `bytes`. Text
    /// over text behaves like [`Edit::Text`] (the encoding and line endings of
    /// the target are kept); anything else is written byte for byte, without
    /// hunks.
    pub fn replace(
        mut self,
        path: &str,
        base: &VersionToken,
        bytes: Vec<u8>,
    ) -> Result<Self, WorkspaceError> {
        let resolved = self.resolve(path)?;
        let (old_bytes, version) = read_file_with_version(&resolved.absolute)?;
        check_base(&resolved.relative, base, &version)?;
        if let Some(text) = utf8_text(&bytes)
            && Document::load(&resolved.absolute, &old_bytes).is_ok()
        {
            return self.update(path, base, Edit::Text(text.to_string()));
        }
        self.ops.push(ChangeSetOp {
            kind: OpKind::Update,
            path: resolved.relative,
            to: None,
            base: Some(base.clone()),
            pre_hash: Some(sha256_hex(&old_bytes)),
            post_hash: Some(sha256_hex(&bytes)),
            new_bytes: Some(bytes),
            added: 0,
            removed: 0,
            hunks: Vec::new(),
        });
        Ok(self)
    }

    /// Adds a `delete` op.
    pub fn delete(mut self, path: &str, base: &VersionToken) -> Result<Self, WorkspaceError> {
        let resolved = self.resolve(path)?;
        let (bytes, version) = read_file_with_version(&resolved.absolute)?;
        check_base(&resolved.relative, base, &version)?;
        // Deletion does not need a text decode; binary files can be deleted.
        let hunks = match Document::load(&resolved.absolute, &bytes) {
            Ok(document) => diff_hunks(&resolved.display, &document.lf_text(), ""),
            Err(_) => Vec::new(),
        };
        self.ops.push(ChangeSetOp {
            kind: OpKind::Delete,
            path: resolved.relative,
            to: None,
            base: Some(base.clone()),
            new_bytes: None,
            pre_hash: Some(sha256_hex(&bytes)),
            post_hash: None,
            added: 0,
            removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
            hunks,
        });
        Ok(self)
    }

    /// Adds a `rename` op.
    pub fn rename(
        mut self,
        from: &str,
        to: &str,
        base: &VersionToken,
    ) -> Result<Self, WorkspaceError> {
        let source = self.resolve(from)?;
        let (bytes, version) = read_file_with_version(&source.absolute)?;
        check_base(&source.relative, base, &version)?;
        let target = self.resolve(to)?;
        if target.absolute.exists() {
            return Err(WorkspaceError::InvalidParams(format!(
                "rename destination already exists: {to}"
            )));
        }
        paths::validate_parent_chain(self.workspace.root(), &target.absolute)?;
        let hash = sha256_hex(&bytes);
        self.ops.push(ChangeSetOp {
            kind: OpKind::Rename,
            path: source.relative,
            to: Some(target.relative),
            base: Some(base.clone()),
            new_bytes: None,
            pre_hash: Some(hash.clone()),
            post_hash: Some(hash),
            added: 0,
            removed: 0,
            hunks: Vec::new(),
        });
        Ok(self)
    }

    /// Parses a full Codex patch envelope and appends one op per section.
    ///
    /// Update/delete/move preconditions use the version read during compile, so
    /// compile and commit form one atomic read-modify-write for the caller.
    pub fn apply_patch(self, patch: &str) -> Result<Self, WorkspaceError> {
        self.apply_patch_inner(patch, None)
    }

    /// Like [`Self::apply_patch`], but files present in `known` must still have
    /// the version the caller read. A file that changed since that read is
    /// reported as a [`WorkspaceError::Conflict`] instead of relying on hunk
    /// context alone. Files never read by the caller keep the Codex
    /// context-match semantics.
    pub fn apply_patch_checked(
        self,
        patch: &str,
        known: &HashMap<String, VersionToken>,
    ) -> Result<Self, WorkspaceError> {
        self.apply_patch_inner(patch, Some(known))
    }

    fn apply_patch_inner(
        mut self,
        patch: &str,
        known: Option<&HashMap<String, VersionToken>>,
    ) -> Result<Self, WorkspaceError> {
        let sections = parse_patch(patch)?;
        if sections.is_empty() {
            return Err(WorkspaceError::InvalidPatch(
                "patch contains no file operations".to_string(),
            ));
        }
        for section in sections {
            self = match section {
                PatchSection::Add { path, lines } => {
                    let mut text = String::new();
                    for line in lines {
                        text.push_str(&line);
                        text.push('\n');
                    }
                    self.create(&path, text)?
                }
                PatchSection::Delete { path } => {
                    let resolved = self.resolve(&path)?;
                    let (_bytes, version) = read_file_with_version(&resolved.absolute)?;
                    check_known(known, &path, &resolved.relative, &version)?;
                    self.delete(&path, &version)?
                }
                PatchSection::Update {
                    path,
                    move_to,
                    hunks,
                } => {
                    let resolved = self.resolve(&path)?;
                    let (bytes, version) = read_file_with_version(&resolved.absolute)?;
                    check_known(known, &path, &resolved.relative, &version)?;
                    let document = Document::load(&resolved.absolute, &bytes)?;
                    let old_lf = document.lf_text();
                    let new_lf = apply_hunks(&old_lf, &hunks)?;
                    let new_bytes = document.encode_edited(&old_lf, &new_lf)?;
                    let hunks = diff_hunks(&resolved.display, &old_lf, &new_lf);
                    let mut op = ChangeSetOp {
                        kind: OpKind::Update,
                        path: resolved.relative,
                        to: None,
                        base: Some(version),
                        pre_hash: Some(sha256_hex(&bytes)),
                        post_hash: Some(sha256_hex(&new_bytes)),
                        added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
                        removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
                        hunks,
                        new_bytes: Some(new_bytes),
                    };
                    if let Some(move_to) = move_to {
                        let target = self.resolve(&move_to)?;
                        if target.absolute.exists() {
                            return Err(WorkspaceError::InvalidParams(format!(
                                "move destination already exists: {move_to}"
                            )));
                        }
                        paths::validate_parent_chain(self.workspace.root(), &target.absolute)?;
                        op.to = Some(target.relative);
                    }
                    self.ops.push(op);
                    self
                }
            };
        }
        Ok(self)
    }

    /// Finishes the draft.
    pub fn build(self) -> Result<ChangeSet, WorkspaceError> {
        if self.ops.is_empty() {
            return Err(WorkspaceError::InvalidParams(
                "ChangeSet has no ops".to_string(),
            ));
        }
        Ok(ChangeSet::new(
            self.workspace.id().clone(),
            self.meta,
            self.ops,
        ))
    }

    fn resolve(&self, path: &str) -> Result<crate::paths::ResolvedPath, WorkspaceError> {
        let resolved = paths::resolve(self.workspace.as_ref(), path, None)?;
        validate_relative(&resolved.relative)?;
        Ok(resolved)
    }
}

fn check_base(
    path: &Path,
    expected: &VersionToken,
    actual: &VersionToken,
) -> Result<(), WorkspaceError> {
    if expected.sha256.eq_ignore_ascii_case(&actual.sha256) {
        Ok(())
    } else {
        Err(WorkspaceError::Conflict {
            path: path.to_path_buf(),
            expected: expected.clone(),
            actual: actual.clone(),
        })
    }
}

/// Rejects a patch target that changed since the caller's last read.
fn check_known(
    known: Option<&HashMap<String, VersionToken>>,
    patch_path: &str,
    relative: &Path,
    actual: &VersionToken,
) -> Result<(), WorkspaceError> {
    let Some(known) = known else {
        return Ok(());
    };
    let normalized = normalize_key(patch_path);
    let Some(expected) = known
        .iter()
        .find(|(candidate, _)| normalize_key(candidate) == normalized)
        .map(|(_, version)| version)
    else {
        return Ok(());
    };
    if expected.sha256.eq_ignore_ascii_case(&actual.sha256) {
        Ok(())
    } else {
        Err(WorkspaceError::Conflict {
            path: relative.to_path_buf(),
            expected: expected.clone(),
            actual: actual.clone(),
        })
    }
}

fn normalize_key(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .to_lowercase()
}

fn same_relative(expected: &Path, patch_path: &str) -> bool {
    let normalized = patch_path.replace('\\', "/");
    let expected = path_string(expected);
    expected.eq_ignore_ascii_case(&normalized)
        || expected
            .trim_start_matches("./")
            .eq_ignore_ascii_case(normalized.trim_start_matches("./"))
}

/// `bytes` as text when it is UTF-8 without NUL bytes.
fn utf8_text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

/// Converts CRLF and lone CR to LF.
pub(crate) fn normalize_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn str_replace(
    text: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<String, WorkspaceError> {
    let old = normalize_lf(old);
    let new = normalize_lf(new);
    if old.is_empty() {
        return Err(WorkspaceError::InvalidParams(
            "str_replace old text is empty".to_string(),
        ));
    }
    if replace_all {
        return Ok(text.replace(&old, &new));
    }
    let occurrences = occurrence_lines(text, &old);
    match occurrences.len() {
        0 => {
            let lines: Vec<&str> = text.lines().collect();
            let pattern: Vec<&str> = old.lines().collect();
            let message = match closest_match(&lines, &pattern) {
                Some(start) => {
                    let hint = whitespace_hint(&lines, &pattern, start);
                    format!(
                        "str_replace old text not found.\nClosest matching lines (starting at line {}):\n{}\n{hint} Copy the exact text above into old_string; do not re-send the same call.",
                        start + 1,
                        render_numbered_lines(&lines, start, pattern.len().min(12))
                    )
                }
                None => {
                    "str_replace old text not found. No close match in the file; read_file the file first and copy the exact text (check whitespace and line endings).".to_string()
                }
            };
            Err(WorkspaceError::InvalidParams(message))
        }
        1 => Ok(text.replacen(&old, &new, 1)),
        count => {
            let shown: Vec<String> = occurrences.iter().take(20).map(usize::to_string).collect();
            let extra = if count > shown.len() {
                format!(" ({} more)", count - shown.len())
            } else {
                String::new()
            };
            Err(WorkspaceError::InvalidParams(format!(
                "str_replace old text occurs {count} times at lines {}{extra}. Add surrounding context or pass replace_all: true.",
                shown.join(", ")
            )))
        }
    }
}

/// 1-based line numbers where `old` starts in LF-normalised `text`
/// (non-overlapping matches, same boundaries as [`str::str::matches`]).
fn occurrence_lines(text: &str, old: &str) -> Vec<usize> {
    text.match_indices(old)
        .map(|(start, _)| text[..start].bytes().filter(|byte| *byte == b'\n').count() + 1)
        .collect()
}

fn normalize_ws(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Best window start for `pattern` in `lines`: most lines equal after
/// whitespace normalisation, falling back to the line sharing the most
/// tokens with the pattern's first line. `None` when nothing is close.
fn closest_match(lines: &[&str], pattern: &[&str]) -> Option<usize> {
    if lines.is_empty() || pattern.is_empty() {
        return None;
    }
    let normalized_lines: Vec<String> = lines.iter().map(|line| normalize_ws(line)).collect();
    let normalized_pattern: Vec<String> = pattern.iter().map(|p| normalize_ws(p)).collect();
    let mut best: Option<(usize, usize)> = None;
    for start in 0..lines.len() {
        let score = normalized_pattern
            .iter()
            .enumerate()
            .filter(|(offset, expected)| normalized_lines.get(start + offset) == Some(*expected))
            .count();
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, start));
        }
    }
    if let Some((score, start)) = best
        && score > 0
    {
        return Some(start);
    }
    // No whitespace-insensitive line match: fall back to token overlap with
    // the pattern's first line, which is usually the anchor the model meant.
    let first_tokens: std::collections::HashSet<&str> = normalized_pattern[0].split(' ').collect();
    let mut best_overlap: Option<(usize, usize)> = None;
    for (index, line) in normalized_lines.iter().enumerate() {
        let overlap = line
            .split(' ')
            .filter(|token| !token.is_empty() && first_tokens.contains(token))
            .count();
        if best_overlap.is_none_or(|(best, _)| overlap > best) {
            best_overlap = Some((overlap, index));
        }
    }
    match best_overlap {
        Some((overlap, start)) if overlap > 0 => Some(start),
        _ => None,
    }
}

/// One-line hint when every compared line matches after trimming only.
fn whitespace_hint(lines: &[&str], pattern: &[&str], start: usize) -> String {
    let mut differs = false;
    let mut leading_ok = true;
    let mut trimmed_ok = true;
    for (offset, expected) in pattern.iter().enumerate() {
        let Some(actual) = lines.get(start + offset) else {
            break;
        };
        if actual != expected {
            differs = true;
        }
        if actual.trim_start() != expected.trim_start() {
            leading_ok = false;
        }
        if actual.trim() != expected.trim() {
            trimmed_ok = false;
        }
    }
    if differs && leading_ok {
        "The text differs only in leading whitespace.".to_string()
    } else if differs && trimmed_ok {
        "The text differs only in whitespace.".to_string()
    } else {
        "The closest lines are shown above; use them as old_string.".to_string()
    }
}

fn render_numbered_lines(lines: &[&str], start: usize, count: usize) -> String {
    lines
        .iter()
        .skip(start)
        .take(count)
        .enumerate()
        .map(|(offset, line)| format!("{:>4}: {}", start + offset + 1, line.trim_end_matches('\r')))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Computes line-based Myers hunks between two LF-normalised texts.
pub(crate) fn diff_hunks(display_path: &str, old_lf: &str, new_lf: &str) -> Vec<ChangeSetHunk> {
    let old_lines: Vec<&str> = old_lf.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new_lf.split_inclusive('\n').collect();
    let diff = TextDiff::from_slices(&old_lines, &new_lines);
    let mut hunks = Vec::new();
    for op in diff.ops() {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let old_range = op.old_range();
        let new_range = op.new_range();
        let old_text: String = old_lines[old_range.clone()].concat();
        let new_text: String = new_lines[new_range.clone()].concat();
        let before_start = new_range.start.saturating_sub(2);
        let match_before: String = new_lines[before_start..new_range.start].concat();
        let after_end = (new_range.end + 2).min(new_lines.len());
        let match_after: String = new_lines[new_range.end..after_end].concat();
        let old_start = old_range.start as u64 + 1;
        let new_start = new_range.start as u64 + 1;
        let old_lines_count = old_range.end.saturating_sub(old_range.start) as u64;
        let new_lines_count = new_range.end.saturating_sub(new_range.start) as u64;
        let preview = preview(&old_text, &new_text);
        hunks.push(ChangeSetHunk {
            hunk_id: hunk_id(
                display_path,
                old_start,
                old_lines_count,
                new_start,
                new_lines_count,
                &old_text,
                &new_text,
            ),
            old_start,
            old_lines: old_lines_count,
            new_start,
            new_lines: new_lines_count,
            old_text,
            new_text,
            match_before,
            match_after,
            preview,
        });
    }
    hunks
}

fn preview(old_text: &str, new_text: &str) -> String {
    let mut out = String::new();
    for (prefix, text) in [('-', old_text), ('+', new_text)] {
        for line in text.lines().take(3) {
            out.push(prefix);
            out.push_str(line);
            out.push('\n');
        }
    }
    if out.chars().count() > 400 {
        let mut truncated: String = out.chars().take(400).collect();
        truncated.push('…');
        return truncated;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatchLine {
    Context(String),
    Add(String),
    Remove(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PatchHunk {
    marker: Option<String>,
    lines: Vec<PatchLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatchSection {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<PatchHunk>,
    },
    Delete {
        path: String,
    },
}

enum Builder {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<PatchHunk>,
        current: Option<PatchHunk>,
    },
    Delete {
        path: String,
    },
}

fn finish(
    builder: Option<Builder>,
    sections: &mut Vec<PatchSection>,
) -> Result<(), WorkspaceError> {
    let Some(builder) = builder else {
        return Ok(());
    };
    match builder {
        Builder::Add { path, lines } => sections.push(PatchSection::Add { path, lines }),
        Builder::Delete { path } => sections.push(PatchSection::Delete { path }),
        Builder::Update {
            path,
            move_to,
            mut hunks,
            current,
        } => {
            if let Some(hunk) = current
                && !hunk.lines.is_empty()
            {
                hunks.push(hunk);
            }
            if hunks.is_empty() && move_to.is_none() {
                return Err(WorkspaceError::InvalidPatch(format!(
                    "update for {path} has no hunks"
                )));
            }
            sections.push(PatchSection::Update {
                path,
                move_to,
                hunks,
            });
        }
    }
    Ok(())
}

fn parse_patch(patch: &str) -> Result<Vec<PatchSection>, WorkspaceError> {
    let text = normalize_lf(patch);
    let mut sections = Vec::new();
    let mut builder: Option<Builder> = None;
    let mut begun = false;
    for (index, line) in text.split('\n').enumerate() {
        let number = index + 1;
        if !begun {
            if line.trim().is_empty() {
                continue;
            }
            if line == "*** Begin Patch" {
                begun = true;
                continue;
            }
            return Err(WorkspaceError::InvalidPatch(format!(
                "line {number}: expected *** Begin Patch"
            )));
        }
        if line == "*** End Patch" {
            finish(builder.take(), &mut sections)?;
            return Ok(sections);
        }
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            finish(builder.take(), &mut sections)?;
            builder = Some(Builder::Add {
                path: rest.trim().to_string(),
                lines: Vec::new(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            finish(builder.take(), &mut sections)?;
            builder = Some(Builder::Delete {
                path: rest.trim().to_string(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Update File: ") {
            finish(builder.take(), &mut sections)?;
            builder = Some(Builder::Update {
                path: rest.trim().to_string(),
                move_to: None,
                hunks: Vec::new(),
                current: None,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Move to: ") {
            match builder.as_mut() {
                Some(Builder::Update { move_to, .. }) => {
                    *move_to = Some(rest.trim().to_string());
                    continue;
                }
                _ => {
                    return Err(WorkspaceError::InvalidPatch(format!(
                        "line {number}: *** Move to outside an update"
                    )));
                }
            }
        }
        if line == "*** End of File" {
            continue;
        }
        if line.starts_with("*** ") {
            return Err(WorkspaceError::InvalidPatch(format!(
                "line {number}: unknown directive {line:?}"
            )));
        }
        match builder.as_mut() {
            Some(Builder::Add { lines, .. }) => match line.strip_prefix('+') {
                Some(rest) => lines.push(rest.to_string()),
                None => {
                    return Err(WorkspaceError::InvalidPatch(format!(
                        "line {number}: added lines must start with '+'"
                    )));
                }
            },
            Some(Builder::Update { hunks, current, .. }) => {
                if line.starts_with("@@") {
                    if let Some(hunk) = current.take()
                        && !hunk.lines.is_empty()
                    {
                        hunks.push(hunk);
                    }
                    let marker = line.trim_start_matches('@').trim();
                    *current = Some(PatchHunk {
                        marker: (!marker.is_empty()).then(|| marker.to_string()),
                        lines: Vec::new(),
                    });
                    continue;
                }
                let hunk = current.get_or_insert_with(|| PatchHunk {
                    marker: None,
                    lines: Vec::new(),
                });
                if let Some(rest) = line.strip_prefix('+') {
                    hunk.lines.push(PatchLine::Add(rest.to_string()));
                } else if let Some(rest) = line.strip_prefix('-') {
                    hunk.lines.push(PatchLine::Remove(rest.to_string()));
                } else if let Some(rest) = line.strip_prefix(' ') {
                    hunk.lines.push(PatchLine::Context(rest.to_string()));
                } else if line.is_empty() {
                    hunk.lines.push(PatchLine::Context(String::new()));
                } else {
                    return Err(WorkspaceError::InvalidPatch(format!(
                        "line {number}: hunk lines must start with ' ', '+' or '-'"
                    )));
                }
            }
            Some(Builder::Delete { .. }) => {
                return Err(WorkspaceError::InvalidPatch(format!(
                    "line {number}: delete sections have no body"
                )));
            }
            None => {
                return Err(WorkspaceError::InvalidPatch(format!(
                    "line {number}: content outside a file section"
                )));
            }
        }
    }
    Err(WorkspaceError::InvalidPatch(
        "missing *** End Patch".to_string(),
    ))
}

fn apply_hunks(text: &str, hunks: &[PatchHunk]) -> Result<String, WorkspaceError> {
    let (lines, trailing) = split_lf(text);
    let mut output: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    for (index, hunk) in hunks.iter().enumerate() {
        let pattern: Vec<&str> = hunk
            .lines
            .iter()
            .filter_map(|line| match line {
                PatchLine::Context(value) | PatchLine::Remove(value) => Some(value.as_str()),
                PatchLine::Add(_) => None,
            })
            .collect();
        let replacement: Vec<String> = hunk
            .lines
            .iter()
            .filter_map(|line| match line {
                PatchLine::Context(value) | PatchLine::Add(value) => Some(value.clone()),
                PatchLine::Remove(_) => None,
            })
            .collect();
        let found = if pattern.is_empty() {
            cursor
        } else {
            match find_subsequence(&lines, &pattern, cursor) {
                Some(found) => found,
                None => {
                    let hint = hunk.marker.as_deref().unwrap_or("");
                    let lines_ref: Vec<&str> = lines.iter().map(String::as_str).collect();
                    let message = match closest_match(&lines_ref, &pattern) {
                        Some(start) => {
                            let ws_hint = whitespace_hint(&lines_ref, &pattern, start);
                            format!(
                                "hunk {} (after {hint:?}) does not match the file.\nClosest matching lines (starting at line {}):\n{}\n{ws_hint} Copy the exact lines above into the hunk as context.",
                                index + 1,
                                start + 1,
                                render_numbered_lines(&lines_ref, start, pattern.len().min(12))
                            )
                        }
                        None => format!(
                            "hunk {} (after {hint:?}) does not match the file. No close match in the file; read_file the file first and copy the exact lines (check whitespace and line endings).",
                            index + 1
                        ),
                    };
                    return Err(WorkspaceError::InvalidPatch(message));
                }
            }
        };
        output.extend_from_slice(&lines[cursor..found]);
        output.extend(replacement);
        cursor = found + pattern.len();
    }
    output.extend_from_slice(&lines[cursor..]);
    Ok(join_lf(&output, trailing))
}

fn find_subsequence(lines: &[String], pattern: &[&str], from: usize) -> Option<usize> {
    if pattern.is_empty() {
        return (from <= lines.len()).then_some(from);
    }
    if from >= lines.len() || pattern.len() > lines.len() - from {
        return None;
    }
    (from..=lines.len() - pattern.len()).find(|&start| {
        pattern
            .iter()
            .enumerate()
            .all(|(offset, expected)| lines[start + offset] == *expected)
    })
}

/// Splits LF text into lines and whether it ended with a newline.
pub(crate) fn split_lf(text: &str) -> (Vec<String>, bool) {
    if text.is_empty() {
        return (Vec::new(), false);
    }
    match text.strip_suffix('\n') {
        Some(body) => (body.split('\n').map(str::to_string).collect(), true),
        None => (text.split('\n').map(str::to_string).collect(), false),
    }
}

pub(crate) fn join_lf(lines: &[String], trailing: bool) -> String {
    let mut out = lines.join("\n");
    if trailing {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_parser_handles_all_directives() {
        let patch = "\
*** Begin Patch
*** Add File: new.txt
+hello
*** Update File: src/lib.rs
@@ fn main
 unchanged
-old
+new
*** Move to: src/main.rs
*** Delete File: gone.txt
*** End Patch
";
        let sections = parse_patch(patch).unwrap();
        assert_eq!(sections.len(), 3);
        match &sections[0] {
            PatchSection::Add { path, lines } => {
                assert_eq!(path, "new.txt");
                assert_eq!(lines, &vec!["hello".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &sections[1] {
            PatchSection::Update {
                path,
                move_to,
                hunks,
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(move_to.as_deref(), Some("src/main.rs"));
                assert_eq!(hunks.len(), 1);
                assert_eq!(hunks[0].lines.len(), 3);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(&sections[2], PatchSection::Delete { path } if path == "gone.txt"));
    }

    #[test]
    fn hunks_apply_to_the_current_text() {
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
 alpha
-beta
+BETA
 gamma
*** End Patch
";
        let sections = parse_patch(patch).unwrap();
        let PatchSection::Update { hunks, .. } = &sections[0] else {
            panic!("expected update");
        };
        let result = apply_hunks("alpha\nbeta\ngamma\n", hunks).unwrap();
        assert_eq!(result, "alpha\nBETA\ngamma\n");
    }

    #[test]
    fn hunks_keep_the_trailing_newline_state() {
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
 a
-b
+B
*** End Patch
";
        let sections = parse_patch(patch).unwrap();
        let PatchSection::Update { hunks, .. } = &sections[0] else {
            panic!("expected update");
        };
        assert_eq!(apply_hunks("a\nb", hunks).unwrap(), "a\nB");
    }

    #[test]
    fn str_replace_requires_a_single_match_unless_replace_all() {
        assert_eq!(str_replace("a b a", "a", "x", true).unwrap(), "x b x");
        assert!(str_replace("a b a", "a", "x", false).is_err());
        assert!(str_replace("a b", "c", "x", false).is_err());
        assert_eq!(str_replace("a b", "a", "x", false).unwrap(), "x b");
    }

    #[test]
    fn str_replace_reports_occurrence_lines() {
        let text = "one\nrepeat\nthree\nrepeat\nfive\n";
        let error = str_replace(text, "repeat", "x", false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("occurs 2 times at lines 2, 4"), "{error}");
        assert!(error.contains("pass replace_all: true"), "{error}");
        assert!(error.contains("surrounding context"), "{error}");
    }

    #[test]
    fn str_replace_not_found_shows_closest_lines_with_whitespace_hint() {
        let text = "fn a() {\n    let x = 1;\n    check(x);\n}\n";
        let error = str_replace(text, "  let x = 1;\n  check(x);", "y", false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not found"), "{error}");
        assert!(error.contains("let x = 1;"), "{error}");
        assert!(error.contains("check(x);"), "{error}");
        assert!(
            error.contains("differs only in leading whitespace"),
            "{error}"
        );
        // The excerpt is numbered with the actual (1-based) file lines.
        assert!(error.contains("2:"), "{error}");
        assert!(error.contains("3:"), "{error}");
    }

    #[test]
    fn str_replace_not_found_without_close_match_says_so() {
        let error = str_replace("alpha\nbeta\n", "zzz qqq", "y", false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("No close match"), "{error}");
        assert!(error.contains("read_file"), "{error}");
    }

    #[test]
    fn diff_hunks_cover_insertions_replacements_and_deletions() {
        let hunks = diff_hunks(
            "a.txt",
            "one\ntwo\nthree\nfour\nfive\n",
            "zero\none\ntwo\nTHREE\nfour\nfive\nsix\n",
        );
        assert_eq!(hunks.len(), 3);
        assert_eq!(hunks[0].new_text, "zero\n");
        assert_eq!(hunks[1].old_text, "three\n");
        assert_eq!(hunks[1].new_text, "THREE\n");
        assert_eq!(hunks[2].new_text, "six\n");
    }
}
