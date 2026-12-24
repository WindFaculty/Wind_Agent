//! Virtual machines of the host and the sessions that run inside them.
//!
//! [`vm::Machines`] is the layer. [`vm::ops`] are its operations, [`guest_io`]
//! carries a workspace into a machine and its changes back, [`maintenance`] keeps
//! the disk in order.

pub mod guest_io;
pub mod maintenance;
pub mod ports;
pub mod vm;
