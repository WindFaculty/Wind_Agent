//! A service in a process of its own.
//!
//! [`Service`] is the side that uses it: it starts the program, checks its
//! build, pings it, starts it again after a crash with growing pauses and stops
//! it cleanly. [`run`] is the main function of the program. Both talk through a
//! [`Peer`], so a service can call its host the same way.
//!
//! With [`Start::Detached`] the service outlives the host: [`run_detached`] is
//! its main function and the next host connects to it again.

mod config;
mod detached;
mod door;
mod link;
mod peer;
mod process;
mod serve;

pub use config::{ServiceConfig, Start, build_id};
pub use link::Link;
pub use peer::Peer;
pub use process::{Service, ServiceState, ServiceStatus};
pub use serve::{ServeError, main, main_detached, run, run_detached};
