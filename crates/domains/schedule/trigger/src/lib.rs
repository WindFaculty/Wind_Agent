//! Triggers (DOC-AUTO-004 · TASK-ORCH-020): GitHub polling and local loopback
//! webhooks. A trigger turns one deduplicated GitHub event into one run.
//!
//! [`TriggerService`] is the way in. It owns the tables, the poll loop and the
//! webhook listener; [`TriggerHost`] is what it asks of the host, above all to
//! start the run.

mod claim;
mod core;
mod error;
mod github;
mod hmac;
mod host;
mod payload;
mod secret;
mod service;
pub mod store;
pub mod template;
mod webhook;

pub use claim::{CiFixClaim, MANUAL_CI_FIX_TRIGGER_ID};
pub use host::{GhOutput, RunRequest, TriggerConfig, TriggerHost};
pub use service::{TriggerService, parse_webhook_bind};
pub use store::TriggerStore;
