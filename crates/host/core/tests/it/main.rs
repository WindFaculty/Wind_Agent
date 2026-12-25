//! Tests of the parts of the host that need the whole host.

mod code_graph;
mod eval;
#[cfg(windows)]
mod gateway;
#[cfg(windows)]
mod merge;
mod vm_display;
mod vm_session;
mod worktree;
