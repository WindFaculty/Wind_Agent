//! The machine service: machines of one session, the machine that many agents
//! share, their screens and terminals, and what the service asks of its host.

mod host;
mod own;
mod screens;
mod shared;

pub use host::*;
pub use own::*;
pub use screens::*;
pub use shared::*;
