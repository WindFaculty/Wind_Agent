//! Code intelligence: the code graph and language servers.
//!
//! [`CodeService`] is what the host calls and [`HostFiles`] what it answers.

pub mod graph;
mod lsp;
mod service;
mod settings;
mod tool;

pub use graph::*;
pub use lsp::*;
pub use service::*;
pub use settings::*;
pub use tool::*;
