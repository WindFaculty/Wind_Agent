//! Virtual machines: state, commands, file sync and display.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod agent_vm;
mod call;
mod shared_call;
mod vm;

pub use agent_vm::*;
pub use call::*;
pub use shared_call::*;
pub use vm::*;
