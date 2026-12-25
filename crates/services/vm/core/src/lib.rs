//! Virtual machine service: the guest daemon hub, the live display relay,
//! autoscale policy, per-session feature flags and GUI session state.
//!
//! `service` is one machine per session, `shared` one machine for many agents.
//! The service knows no session, workspace or gateway type; whoever runs it
//! answers the traits in `ports`.

pub mod autoscale;
pub mod display;
pub mod features;
pub mod front;
pub mod guestd;
pub mod gui;
pub mod ports;
pub mod service;
pub mod shared;
