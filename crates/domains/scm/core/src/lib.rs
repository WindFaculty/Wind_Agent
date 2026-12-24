//! Git and worktree domain. [`Scm`] is the entry point for the host; what it
//! needs from the program around it is answered through [`ScmHost`].

pub mod ai;
pub mod ci;
pub mod exec;
mod host;
pub mod prompt;
pub mod repo;
mod service;
pub mod template;
pub mod types;
pub mod worktree;

pub use host::{CatalogChoice, ModelCall, ScmConfig, ScmHost};
pub use repo::{CommandResult, RunStatus};
pub use service::*;
pub use types::*;
