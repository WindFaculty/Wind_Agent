//! Code intelligence: the code graph and language servers.
//!
//! Types only so far; the service trait joins them when the domain moves here.

pub mod graph;
mod lsp;
mod settings;
mod tool;

pub use graph::*;
pub use lsp::*;
pub use settings::*;
pub use tool::*;
