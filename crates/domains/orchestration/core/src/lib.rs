//! Coordinators and their workers: runs, tasks, dispatches, the mail between
//! them, and what the user is asked or told.
//!
//! Everything here is a transaction on the work database. Starting workers,
//! waking coordinators and judging approvals is up to the host.

pub mod attention;
pub mod commands;
pub mod control;
pub mod error;
pub mod lifecycle;
pub mod mailbox;
pub mod outbox;
pub mod outcome;
mod schema;
pub mod store;
pub mod tokens;
pub mod worker;
pub mod worker_log;

pub use store::OrchStore;
pub(crate) use windagent_db::{DbError as StoreError, DbResult as StoreResult};
