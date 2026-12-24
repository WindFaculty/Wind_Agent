//! Browser and desktop control.
//!
//! [`DesktopControl`] is what other parts of the app ask of the desktop.

mod browser;
mod browser_error;
mod browsing;
mod control;
mod settings;

pub use browser::*;
pub use browser_error::*;
pub use browsing::*;
pub use control::*;
pub use settings::*;
