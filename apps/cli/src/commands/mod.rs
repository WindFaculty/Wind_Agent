//! CLI commands. Each command returns an exit code from [`crate::exit`].

pub mod artifact;
pub mod auth;
pub mod backup;
pub mod chat;
mod chat_outcome;
mod chat_session;
mod chat_ui;
pub mod config;
pub mod control;
pub mod debug;
pub mod deps;
pub mod doctor;
pub mod router;
pub mod router_progress;
mod run_control;
pub mod schema;
pub mod session;
pub mod setup;
pub mod tooling;
