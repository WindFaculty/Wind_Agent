//! Host application settings shared by the agent, gateway and desktop layers.
//!
//! Types only so far; persistence and validation stay in the host until the
//! setting domain moves here.

mod settings;

pub use settings::*;
