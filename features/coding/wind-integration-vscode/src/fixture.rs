//! Deterministic VS Code fixture: an in-memory editor with a workspace scope,
//! a dirty buffer and a command allowlist.
//!
//! `simulate_user_edit` models the user typing outside the agent: the buffer
//! version and hash change while the agent still holds the old revision, so the
//! next `apply_edits`/`save_document` is refused with a `BufferConflict`.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::bridge::{
    BufferConflict, BufferState, CommandAllowlist, Diagnostic, DiagnosticSeverity, DocumentVersion,
    Edit, Position, Range, TerminalResult, VscodeBridge, VscodeError,
};

fn content_hash(content: &str) -> String {
    Sha256::digest(content.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

fn offset_of(content: &str, position: Position) -> usize {
    let mut offset = 0usize;
    // `enumerate` replaces the hand-rolled line counter: the iterator index is
    // the line number. `position.line` widens to `usize`, so the comparison is
    // the same test the `u32` counter performed.
    for (line, text) in content.split_inclusive('\n').enumerate() {
        if line == position.line as usize {
            return offset
                + text
                    .char_indices()
                    .nth(position.character as usize)
                    .map(|(index, _)| index)
                    .unwrap_or(text.len());
        }
        offset += text.len();
    }
    content.len()
}

fn apply_edit(content: &str, edit: &Edit) -> String {
    let start = offset_of(content, edit.range.start).min(content.len());
    let end = offset_of(content, edit.range.end).clamp(start, content.len());
    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..start]);
    out.push_str(&edit.new_text);
    out.push_str(&content[end..]);
    out
}

#[derive(Debug, Clone)]
struct Document {
    disk: String,
    buffer: String,
    document_version: u64,
    language_id: String,
}

impl Document {
    fn new(disk: &str, language_id: &str) -> Self {
        Self {
            disk: disk.to_string(),
            buffer: disk.to_string(),
            document_version: 1,
            language_id: language_id.to_string(),
        }
    }

    fn hash(&self) -> String {
        content_hash(&self.buffer)
    }

    fn dirty(&self) -> bool {
        self.buffer != self.disk
    }

    fn state(&self, path: &str) -> BufferState {
        BufferState {
            path: path.to_string(),
            document_version: self.document_version,
            content_hash: self.hash(),
            dirty: self.dirty(),
            language_id: self.language_id.clone(),
        }
    }
}

/// In-memory VS Code editor used by the WP05 tests.
#[derive(Debug)]
pub struct FixtureVscodeBridge {
    root: PathBuf,
    documents: BTreeMap<String, Document>,
    allowlist: CommandAllowlist,
    terminal_runs: Vec<String>,
    applied_edits: usize,
}

impl FixtureVscodeBridge {
    /// Seed a workspace at `root` with two open documents.
    pub fn seed(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let mut documents = BTreeMap::new();
        let mut bridge = Self {
            root,
            documents: BTreeMap::new(),
            allowlist: CommandAllowlist::vscode_default(),
            terminal_runs: Vec::new(),
            applied_edits: 0,
        };
        for (path, content, language) in [
            (
                "src/main.rs",
                "fn main() {\n    println!(\"wind\");\n}\n",
                "rust",
            ),
            ("README.md", "# WindAgent\n\nTODO: write docs\n", "markdown"),
        ] {
            let key = bridge
                .resolve(path)
                .expect("seeded path is inside the workspace");
            documents.insert(key, Document::new(content, language));
        }
        bridge.documents = documents;
        bridge
    }

    pub fn terminal_runs(&self) -> &[String] {
        &self.terminal_runs
    }

    pub fn applied_edits(&self) -> usize {
        self.applied_edits
    }

    /// Model the user editing the buffer outside the agent (AC08).
    pub fn simulate_user_edit(
        &mut self,
        path: &str,
        content: &str,
    ) -> Result<BufferState, VscodeError> {
        let key = self.resolve(path)?;
        let document = self
            .documents
            .get_mut(&key)
            .ok_or_else(|| VscodeError::DocumentNotFound(path.to_string()))?;
        document.buffer = content.to_string();
        document.document_version += 1;
        Ok(document.state(&key))
    }

    fn resolve(&self, path: &str) -> Result<String, VscodeError> {
        let candidate = Path::new(path);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.root.join(candidate)
        };
        let normalized =
            normalize(&joined).ok_or_else(|| VscodeError::OutsideWorkspace(path.to_string()))?;
        let root = normalize(&self.root).unwrap_or_else(|| self.root.clone());
        if !normalized.starts_with(&root) {
            return Err(VscodeError::OutsideWorkspace(path.to_string()));
        }
        Ok(normalized.to_string_lossy().to_string())
    }

    fn document_mut(&mut self, path: &str) -> Result<(String, &mut Document), VscodeError> {
        let key = self.resolve(path)?;
        let document = self
            .documents
            .get_mut(&key)
            .ok_or_else(|| VscodeError::DocumentNotFound(path.to_string()))?;
        Ok((key, document))
    }

    fn guard_version(
        key: &str,
        document: &Document,
        expected: &DocumentVersion,
    ) -> Result<(), VscodeError> {
        let found_hash = document.hash();
        if expected.document_version != document.document_version
            || expected.content_hash != found_hash
        {
            return Err(BufferConflict {
                path: key.to_string(),
                expected_version: expected.document_version,
                expected_hash: expected.content_hash.clone(),
                found_version: document.document_version,
                found_hash,
                dirty: document.dirty(),
            }
            .into());
        }
        Ok(())
    }
}

impl VscodeBridge for FixtureVscodeBridge {
    fn workspace_root(&self) -> &str {
        self.root.to_str().unwrap_or_default()
    }

    fn open_file(&mut self, path: &str) -> Result<BufferState, VscodeError> {
        let key = self.resolve(path)?;
        self.documents
            .get(&key)
            .map(|document| document.state(&key))
            .ok_or_else(|| VscodeError::DocumentNotFound(path.to_string()))
    }

    fn reveal_range(&mut self, path: &str, _range: Range) -> Result<BufferState, VscodeError> {
        self.open_file(path)
    }

    fn select_text(&mut self, path: &str, _range: Range) -> Result<BufferState, VscodeError> {
        self.open_file(path)
    }

    fn apply_edits(
        &mut self,
        path: &str,
        edits: &[Edit],
        expected: &DocumentVersion,
    ) -> Result<BufferState, VscodeError> {
        let key = self.resolve(path)?;
        let document = self
            .documents
            .get_mut(&key)
            .ok_or_else(|| VscodeError::DocumentNotFound(path.to_string()))?;
        Self::guard_version(&key, document, expected)?;
        let mut content = document.buffer.clone();
        for edit in edits {
            content = apply_edit(&content, edit);
        }
        document.buffer = content;
        document.document_version += 1;
        let state = document.state(&key);
        self.applied_edits += 1;
        Ok(state)
    }

    fn save_document(
        &mut self,
        path: &str,
        expected: &DocumentVersion,
    ) -> Result<BufferState, VscodeError> {
        let (key, document) = self.document_mut(path)?;
        Self::guard_version(&key, document, expected)?;
        document.disk = document.buffer.clone();
        Ok(document.state(&key))
    }

    fn run_terminal_command(&mut self, command: &str) -> Result<TerminalResult, VscodeError> {
        self.allowlist.require(command)?;
        let command = command.trim().to_string();
        self.terminal_runs.push(command.clone());
        Ok(TerminalResult {
            command: command.clone(),
            exit_code: 0,
            stdout: format!("ran: {command}"),
        })
    }

    fn get_diagnostics(&mut self, path: &str) -> Result<Vec<Diagnostic>, VscodeError> {
        let key = self.resolve(path)?;
        let document = self
            .documents
            .get(&key)
            .ok_or_else(|| VscodeError::DocumentNotFound(path.to_string()))?;
        let mut diagnostics = Vec::new();
        for (line, text) in document.buffer.lines().enumerate() {
            let line = line as u32;
            if text.contains("TODO") {
                diagnostics.push(Diagnostic {
                    range: Range::new(
                        Position::new(line, 0),
                        Position::new(line, text.len() as u32),
                    ),
                    severity: DiagnosticSeverity::Warning,
                    message: "unresolved TODO".to_string(),
                });
            }
        }
        Ok(diagnostics)
    }

    fn buffer_state(&self, path: &str) -> Option<BufferState> {
        let key = self.resolve(path).ok()?;
        self.documents
            .get(&key)
            .map(|document| document.state(&key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded() -> FixtureVscodeBridge {
        FixtureVscodeBridge::seed("D:/ws")
    }

    #[test]
    fn a_user_edit_invalidates_the_observed_revision() {
        let mut bridge = seeded();
        let before = bridge.open_file("src/main.rs").unwrap();
        bridge
            .simulate_user_edit("src/main.rs", "fn main() {}\n")
            .unwrap();
        let edits = [Edit {
            range: Range::new(Position::new(0, 0), Position::new(0, 0)),
            new_text: "// header\n".to_string(),
        }];
        let conflict = bridge
            .apply_edits("src/main.rs", &edits, &before.version())
            .unwrap_err();
        assert!(matches!(conflict, VscodeError::BufferConflict(_)));
    }

    #[test]
    fn matching_revision_applies_and_saves() {
        let mut bridge = seeded();
        let before = bridge.open_file("src/main.rs").unwrap();
        let edits = [Edit {
            range: Range::new(Position::new(0, 0), Position::new(0, 0)),
            new_text: "// header\n".to_string(),
        }];
        let after = bridge
            .apply_edits("src/main.rs", &edits, &before.version())
            .unwrap();
        assert!(after.dirty);
        let saved = bridge
            .save_document("src/main.rs", &after.version())
            .unwrap();
        assert!(!saved.dirty);
    }

    #[test]
    fn paths_outside_the_workspace_are_refused() {
        let mut bridge = seeded();
        assert!(matches!(
            bridge.open_file("../secret.txt"),
            Err(VscodeError::OutsideWorkspace(_))
        ));
    }

    #[test]
    fn only_allowlisted_commands_run() {
        let mut bridge = seeded();
        assert!(bridge.run_terminal_command("cargo test").is_ok());
        assert!(matches!(
            bridge.run_terminal_command("rm -rf /"),
            Err(VscodeError::CommandNotAllowed(_))
        ));
        assert!(matches!(
            bridge.run_terminal_command("cargo test; rm -rf /"),
            Err(VscodeError::CommandNotAllowed(_))
        ));
    }
}
