//! Virtual machine service: the guest daemon hub, the live display relay,
//! autoscale policy, per-session feature flags and GUI session state.
//!
//! Submodules are independent of the host; remaining host needs in later
//! phases cross narrow traits declared here.

pub mod autoscale;
pub mod display;
pub mod features;
pub mod guestd;
pub mod gui;
