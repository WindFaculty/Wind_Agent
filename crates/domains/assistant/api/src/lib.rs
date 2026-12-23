//! The desktop assistant: its state, tasks and updates.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod assistant;
mod settings;

pub use assistant::*;
pub use settings::*;
