//! Orchestration core (DOC-AUTO-005 · TASK-ORCH-003): runs, tasks,
//! dispatches, workers, messages, deliveries, gates and receipts live in the
//! work database (`crate::work::orchestration`).

pub mod approvals;
pub mod bridge;
pub mod commands;
pub mod control;
pub mod events;
pub mod lifecycle;
pub mod limits;
pub mod mailbox;
pub mod mcp_server;
pub mod orch_view;
pub(crate) mod outcome;
pub mod service;
pub mod tokens;
pub mod wake;
pub mod worker_log;
pub mod workers;
