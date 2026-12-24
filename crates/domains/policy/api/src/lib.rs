//! What an action needs: permission categories, sandbox modes and the safety judge.
//!
//! [`Policy`] answers whether an [`Action`] may happen under the [`Rules`] of a
//! session.

mod action;
mod command;
mod common;
mod decision;
mod notification;
mod secret;
mod settings;

pub use action::*;
pub use command::*;
pub use common::*;
pub use decision::*;
pub use notification::*;
pub use secret::*;
pub use settings::*;
