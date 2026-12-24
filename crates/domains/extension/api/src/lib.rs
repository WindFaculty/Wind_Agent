//! What a user adds to the agent: skills, hooks, MCP servers and external agents.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod discovery;
mod hooks;
mod manager;
mod mcp;
mod settings;
mod skills;
mod usage;

pub use discovery::*;
pub use hooks::*;
pub use manager::*;
pub use mcp::*;
pub use settings::*;
pub use skills::*;
pub use usage::*;
