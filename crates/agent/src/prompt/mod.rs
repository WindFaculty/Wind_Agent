//! System prompt and workspace instructions (DES-G3-030 step 4).

use std::fs;

use windagent_workspace::registry::Workspace;

/// Vietnamese system prompt, loaded at compile time.
pub const SYSTEM_PROMPT: &str = include_str!("system_vi.md");

/// Workspace instructions larger than this are truncated (DES-G3-030).
pub const MAX_INSTRUCTIONS_BYTES: usize = 32 * 1024;

const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Reads the first existing instruction file at the workspace root.
///
/// `AGENTS.md` wins over `CLAUDE.md`; the file is truncated on a UTF-8 boundary
/// at [`MAX_INSTRUCTIONS_BYTES`].
#[must_use]
pub fn workspace_instructions(workspace: &Workspace) -> Option<String> {
    for name in INSTRUCTION_FILES {
        let path = workspace.root().join(name);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let mut end = bytes.len().min(MAX_INSTRUCTIONS_BYTES);
        while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
            end -= 1;
        }
        return Some(String::from_utf8_lossy(&bytes[..end]).into_owned());
    }
    None
}

/// Composes the model system prompt: base rules plus workspace instructions.
#[must_use]
pub fn compose_system(workspace: &Workspace) -> String {
    let mut system = String::with_capacity(SYSTEM_PROMPT.len() + 1024);
    system.push_str(SYSTEM_PROMPT);
    if let Some(instructions) = workspace_instructions(workspace) {
        system.push_str("\n\n## Hướng dẫn riêng của workspace\n\n");
        system.push_str(&instructions);
    }
    system
}
