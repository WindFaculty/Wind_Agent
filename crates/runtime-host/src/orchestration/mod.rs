//! Orchestration core (DOC-AUTO-005 · TASK-ORCH-003): runs, tasks,
//! dispatches, workers, messages, deliveries, gates and receipts live in the
//! work database (`crate::work::orchestration`).

pub mod approvals;
pub mod bridge;
pub mod commands;
pub(crate) mod company;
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

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use crate::runs::Runs;

/// Coordinators, their workers and the mail between them.
pub struct Orchestrator {
    pub(crate) layer: Arc<Runs>,
    /// Change-log cursor and flush lock for `orch/update` notifications (PH14).
    pub orchestration_events: Arc<events::OrchestrationEvents>,
    /// In-memory executors of orchestration workers (PH08); empty right after
    /// host startup (PH09 reconciles durable state against `live_executors`).
    pub orchestration_workers: Arc<workers::WorkerPool>,
    /// Event-driven wake pump for orchestration mailboxes (PH09).
    pub orchestration_wake: Arc<wake::OrchestrationWake>,
    /// In-memory raw worker tokens for the MCP bridge (PH12); DB stores only
    /// sha256 hashes.
    pub orchestration_tokens: Arc<tokens::OrchTokens>,
    /// Lazily started loopback HTTP bridge for `--mcp-orch` children (PH12).
    pub orch_bridge: tokio::sync::OnceCell<Arc<bridge::OrchBridge>>,
    /// Quyền đọc/thao tác ứng dụng Windows cho worker orchestration (FW6).
    pub worker_desktop: Arc<crate::desktop::worker::WorkerDesktop>,
    pub acp: Arc<crate::acp::AcpService>,
    pub(crate) company: OnceLock<Arc<dyn company::CompanyTasks>>,
}

impl Deref for Orchestrator {
    type Target = Arc<Runs>;

    fn deref(&self) -> &Arc<Runs> {
        &self.layer
    }
}
