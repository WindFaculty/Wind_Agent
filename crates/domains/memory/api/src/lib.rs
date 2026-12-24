//! What the agent remembers, and the upkeep of it.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod maintenance;
mod memory;
mod service;
mod settings;

pub use maintenance::*;
pub use memory::*;
pub use service::*;
pub use settings::*;
