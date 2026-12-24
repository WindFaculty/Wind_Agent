//! The virtual assistant of the person at the machine.
//!
//! [`Assistant`] has two halves. The live half is a voice conversation with
//! Gemini Live: it hears the microphone, sees the screen the person shares and
//! uses tools of the open workspace ([`Assistant::start`]). The desktop half
//! does one task at a time: it looks at the screen, asks a planner model for
//! [`commands`], lets the [`gate`] judge each of them and acts
//! ([`Assistant::run_task`]).
//!
//! What it needs is in [`Deps`]; [`AssistantHost`] is the part the app answers.
//! [`gate`] and [`decide`] also judge what workers do on the desktop.

mod capture;
pub mod commands;
pub mod decide;
mod executor;
mod frames;
pub mod gate;
pub mod history;
mod host;
mod instant;
mod live;
mod planner;
mod prompt;
mod service;
mod state;
mod stt;
mod tasks;
mod tools;

pub use host::{AssistantHost, Change, FileEntry, FileText, Found, Hit};
pub use service::Assistant;
pub use state::{Deps, Shared};
