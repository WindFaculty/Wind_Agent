//! What each domain and service asks of the host, answered here and nowhere
//! else.
//!
//! One file per domain. A domain names what it needs in a trait of its own; the
//! file here implements it with the host's layers. Domains never see the host.

pub(crate) mod assistant;
pub mod code;
pub(crate) mod company;
pub(crate) mod extension;
pub(crate) mod memory;
pub(crate) mod run;
pub(crate) mod schedule;
pub(crate) mod scm;
pub(crate) mod vm;
pub(crate) mod web_search;
mod worktree;
