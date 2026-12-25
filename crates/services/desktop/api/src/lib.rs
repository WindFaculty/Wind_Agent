//! Browser and desktop control.
//!
//! [`Browser`] and [`DesktopControl`] are what other parts of the app ask of
//! the desktop. The same two traits are behind the service in its own process
//! ([`RemoteBrowser`], [`RemoteDesktop`]) and inside the host.

mod browser;
mod browser_error;
mod browsing;
mod bytes;
mod control;
mod ports;
mod remote;
mod serve;
mod service;
mod settings;

pub use browser::*;
pub use browser_error::*;
pub use browsing::*;
pub use bytes::Bytes;
pub use control::*;
pub use ports::*;
pub use remote::*;
pub use serve::*;
pub use service::*;
pub use settings::*;
