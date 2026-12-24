//! Tool contract shared by the agent loop and concrete tools.
//!
//! This module is a lower layer: it must not depend on `session`, `loop_`,
//! `tools` or the old `subagent` module.

mod contract;
mod helpers;
mod registry;
pub mod session;
pub mod subagent;

pub use contract::*;
pub use helpers::*;
pub use registry::*;
pub use session::*;
pub use subagent::*;
