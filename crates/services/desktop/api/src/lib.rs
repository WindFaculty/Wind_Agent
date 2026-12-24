//! Browser and desktop control.
//!
//! [`DesktopControl`] is what other parts of the app ask of the desktop.

mod browser;
mod control;
mod settings;

pub use browser::*;
pub use control::*;
pub use settings::*;
