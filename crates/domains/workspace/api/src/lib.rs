//! Workspaces: their files, the change sets made to them and the review of those changes.
//!
//! [`Workspace`] is an open project; everything that touches its files goes
//! through it. `windagent-workspace` implements it.

mod changeset;
mod common;
mod edit;
mod error;
mod fs;
mod notification;
mod paths;
mod read;
mod repo_map;
mod review;
mod search;
mod service;
mod session;
mod workspace;

pub use changeset::*;
pub use common::*;
pub use edit::*;
pub use error::*;
pub use fs::*;
pub use notification::*;
pub use paths::*;
pub use read::*;
pub use repo_map::*;
pub use review::*;
pub use search::*;
pub use service::*;
pub use session::*;
pub use workspace::*;
