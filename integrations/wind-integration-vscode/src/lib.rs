//! `wind-integration-vscode` — WP05 VS Code bridge.
//!
//! A minimal extension-command allowlist, workspace-scoped buffer edits, and a
//! dirty-buffer conflict guard so the agent never overwrites what the user
//! changed (AC08).

pub mod adapter;
pub mod bridge;
pub mod fixture;
pub mod presentation;

pub use adapter::VscodeAdapter;
pub use bridge::{
    BufferConflict, BufferState, CommandAllowlist, Diagnostic, DiagnosticSeverity, DocumentVersion,
    Edit, Position, Range, TerminalResult, VscodeBridge, VscodeError, EXTENSION_COMMANDS,
};
pub use fixture::FixtureVscodeBridge;
pub use presentation::{
    sha256_hex, PresentationError, PresentationWorktree, RehearsalProgress, RehearsalRunner,
    RehearsalStep,
};
