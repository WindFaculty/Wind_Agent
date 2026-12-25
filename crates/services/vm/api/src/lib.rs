//! Virtual machines: state, commands, file sync and display.
//!
//! [`OwnMachines`], [`SharedMachines`], [`Screens`] and [`Terminals`] are the
//! service; it calls its host through [`VmHost`].

mod agent_vm;
mod call;
mod service;
mod shared_call;
mod vm;

pub use agent_vm::*;
pub use call::*;
pub use service::*;
pub use shared_call::*;
pub use vm::*;
