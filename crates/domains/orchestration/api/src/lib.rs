//! A coordinator and its workers: tasks, dispatches, messages and gates.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod orch;

pub use orch::*;
