//! The agent loop as other domains see it: its context and tool settings.
//!
//! Types only so far; the service trait joins them when the domain moves here.

pub mod guest;
mod settings;

pub use settings::*;
