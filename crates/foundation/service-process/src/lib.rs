//! A service in a process of its own.
//!
//! [`Service`] is the side that uses it: it starts the program, checks its
//! build, pings it, starts it again after a crash with growing pauses and stops
//! it cleanly. [`run`] is the main function of the program. Both talk through a
//! [`Peer`], so a service can call its host the same way.

mod peer;
mod process;
mod serve;

pub use peer::Peer;
pub use process::{Service, ServiceConfig, ServiceState, ServiceStatus, Start};
pub use serve::{ServeError, build_id, main, run};
