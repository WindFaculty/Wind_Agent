//! What starts a run: schedules and triggers.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod attention;
mod manager;
mod settings;
mod trigger;

pub use attention::*;
pub use manager::*;
pub use settings::*;
pub use trigger::*;
