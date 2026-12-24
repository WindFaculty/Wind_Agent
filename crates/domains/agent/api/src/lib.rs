//! The agent loop as other domains see it: its context and tool settings.
//!
//! Types only so far; the service trait joins them when the domain moves here.

pub mod guest;
pub mod guest_worker;
mod gui_step;
mod settings;

pub use gui_step::{GuiAction, GuiStep};
pub use settings::*;
