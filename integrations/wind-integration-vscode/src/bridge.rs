//! VS Code bridge port and buffer vocabulary (AC08).
//!
//! The bridge exposes a minimal command allowlist and a workspace-scoped view
//! of open documents. Every mutation carries the buffer revision it was planned
//! against: if the user edited the file in the meantime the bridge returns
//! [`VscodeError::BufferConflict`] and never overwrites the dirty buffer.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The extension commands the agent may call. Anything else is rejected before
/// it reaches the editor.
pub const EXTENSION_COMMANDS: &[&str] = &[
    "open_file",
    "reveal_range",
    "select_text",
    "apply_edits",
    "save_document",
    "run_terminal_command",
    "get_diagnostics",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    pub fn new(start: Position, end: Position) -> Self {
        Self { start, end }
    }
}

/// One incremental edit: replace `range` with `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub range: Range,
    pub new_text: String,
}

/// The buffer revision an edit was planned against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentVersion {
    pub document_version: u64,
    pub content_hash: String,
}

impl DocumentVersion {
    pub fn new(document_version: u64, content_hash: impl Into<String>) -> Self {
        Self {
            document_version,
            content_hash: content_hash.into(),
        }
    }
}

/// The observable state of one open document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BufferState {
    pub path: String,
    pub document_version: u64,
    pub content_hash: String,
    /// `true` when the editor buffer differs from the file on disk.
    pub dirty: bool,
    pub language_id: String,
}

impl BufferState {
    pub fn version(&self) -> DocumentVersion {
        DocumentVersion::new(self.document_version, self.content_hash.clone())
    }
}

/// The user changed the buffer after the agent observed it. The agent must not
/// write over it: revalidate/merge or ask for attention (AC08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error(
    "buffer conflict for {path}: expected v{expected_version}/{expected_hash}, \
     found v{found_version}/{found_hash} (dirty={dirty})"
)]
pub struct BufferConflict {
    pub path: String,
    pub expected_version: u64,
    pub expected_hash: String,
    pub found_version: u64,
    pub found_hash: String,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VscodeError {
    #[error("not attached to a VS Code workspace")]
    NotAttached,
    #[error("document {0:?} is not open")]
    DocumentNotFound(String),
    #[error("extension command {0:?} is not in the allowlist")]
    CommandNotAllowed(String),
    #[error("path {0:?} is outside the workspace scope")]
    OutsideWorkspace(String),
    #[error(transparent)]
    BufferConflict(#[from] BufferConflict),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub range: Range,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalResult {
    pub command: String,
    pub exit_code: i32,
    pub stdout: String,
}

/// The terminal commands the agent may run. Matching is on the whole command
/// or an allowed prefix followed by whitespace, so `cargo test; rm -rf /` is
/// not admitted by a `cargo test` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandAllowlist {
    commands: BTreeSet<String>,
}

impl CommandAllowlist {
    pub fn new(commands: &[&str]) -> Self {
        Self {
            commands: commands.iter().map(|entry| entry.to_string()).collect(),
        }
    }

    /// The v1 read/test-oriented terminal allowlist.
    pub fn vscode_default() -> Self {
        Self::new(&[
            "cargo build",
            "cargo check",
            "cargo test",
            "cargo fmt",
            "cargo clippy",
            "git status",
            "git diff",
            "python -m pytest",
        ])
    }

    pub fn allows(&self, command: &str) -> bool {
        let command = command.trim();
        self.commands.iter().any(|allowed| {
            command == allowed
                || command
                    .strip_prefix(allowed.as_str())
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        })
    }

    pub fn require(&self, command: &str) -> Result<(), VscodeError> {
        if self.allows(command) {
            Ok(())
        } else {
            Err(VscodeError::CommandNotAllowed(command.to_string()))
        }
    }
}

/// The mechanics a VS Code adapter needs. Implementations talk to the editor
/// extension; the fixture keeps the contract testable offline.
pub trait VscodeBridge {
    fn workspace_root(&self) -> &str;

    fn open_file(&mut self, path: &str) -> Result<BufferState, VscodeError>;
    fn reveal_range(&mut self, path: &str, range: Range) -> Result<BufferState, VscodeError>;
    fn select_text(&mut self, path: &str, range: Range) -> Result<BufferState, VscodeError>;

    /// Apply incremental edits only if `expected` still matches the buffer.
    fn apply_edits(
        &mut self,
        path: &str,
        edits: &[Edit],
        expected: &DocumentVersion,
    ) -> Result<BufferState, VscodeError>;

    /// Save the buffer only if `expected` still matches; never clobber a dirty
    /// buffer the user changed.
    fn save_document(
        &mut self,
        path: &str,
        expected: &DocumentVersion,
    ) -> Result<BufferState, VscodeError>;

    fn run_terminal_command(&mut self, command: &str) -> Result<TerminalResult, VscodeError>;
    fn get_diagnostics(&mut self, path: &str) -> Result<Vec<Diagnostic>, VscodeError>;
    fn buffer_state(&self, path: &str) -> Option<BufferState>;
}
