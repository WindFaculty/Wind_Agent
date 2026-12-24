//! What an action needs: permission categories, sandbox modes and the safety judge.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod common;
mod notification;
mod settings;

pub use common::*;
pub use notification::*;
pub use settings::*;
