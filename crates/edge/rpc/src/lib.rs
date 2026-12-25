//! Serves API v4: typed routing, one execution per `request_id`, replayable
//! events and long-running jobs.
//!
//! This crate knows nothing about what the methods do. The host registers its
//! handlers in a [`Router`], wraps it in a [`Server`] and calls
//! [`Server::serve`] for every connection. State that must outlive a
//! connection (events, jobs, finished commands) belongs to the server.

pub mod frame;
mod hub;
mod jobs;
mod router;
mod server;

pub use hub::EventHub;
pub use jobs::{JobHandle, Jobs};
pub use router::{Call, Router};
pub use server::{HostDescription, MAX_FRAME_BYTES, Server};
