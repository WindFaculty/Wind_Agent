//! One contract, two ways to run it.
//!
//! [`service!`] declares the trait of a service. The code that uses a service
//! holds `Arc<dyn Trait>` and does not know which of these is behind it:
//!
//! - the service itself, inside the caller's process (tests and debugging);
//! - the generated client, which sends each call to another process through a
//!   [`Caller`]. The generated [`Handler`] answers there.
//!
//! `windagent-service-process` carries the calls and looks after the process.

pub mod bytes;
mod contract;
mod fault;

pub use bytes::Bytes;
pub use contract::{Caller, Handler, Handlers};
pub use fault::{CallError, Failure};

/// Used by [`service!`].
#[doc(hidden)]
pub mod __private {
    pub use crate::contract::{call, encode, open, reply, rows, take};
    pub use futures_util::future::BoxFuture;
    pub use futures_util::stream::BoxStream;
    pub use serde_json::Value;
}
