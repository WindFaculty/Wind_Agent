//! Git: status, conflicts, CI runs and worktrees.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod git;
mod manager;
mod settings;
mod worktree;

pub use git::*;
pub use manager::*;
pub use settings::*;
pub use worktree::*;
