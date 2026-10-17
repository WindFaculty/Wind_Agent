//! Host control plane (WA03).
//!
//! The control plane lets a UI/CLI client observe and steer the durable host
//! without owning it. Layout:
//!
//! ```text
//! contract   typed service boundary + task/health DTOs
//! handler    RuntimeControl: request -> runtime facade calls
//! grants     grants_decide: approval decisions (the resolve path grants_get lacks)
//! usage      usage_get: durable token/cost totals + gateway counters
//! router     router telemetry: dashboard, health, request list/detail
//! delegation delegation_submit/get/cancel: sub-agent fan-out over the pipe
//! server     transport-agnostic frame decode/dispatch/encode
//! client     shared typed client (desktop shell + CLI + tests)
//! transport  transport port + loopback double
//! projection snapshot watermark + deduped event tail
//! pipe_transport  named-pipe transport wiring (production)
//! ```

pub mod agent;
pub mod assets;
pub mod client;
pub mod contract;
pub mod delegation;
pub mod deliverable;
pub mod execution;
pub mod film;
pub mod grants;
pub mod handler;
pub mod integration;
pub mod pipe_transport;
pub mod projection;
pub mod projects;
pub mod recording;
pub mod render_engine;
pub mod router;
pub mod server;
pub mod transport;
pub mod usage;

pub use agent::{
    AgentMessagePageView, AgentMessageView, AgentSessionDetailView, AgentSessionSummaryView,
    AgentUsageView, CancelledView, ChatAttachmentView, DeletedView, DesktopEventView, LogEntryView,
    MessagePartView, ModelUsageBreakdownView, PageInfoView, SentTurnView, SubAgentDetailView,
    SubAgentNodeView, TodoItemView, TokenTotalsView, ToolInvocationView, ToolUsageBreakdownView,
};
pub use client::{Backoff, ControlClient, ControlClientError};
pub use contract::{
    AgentSummaryView, ControlService, HealthView, SnapshotView, TaskSummaryView, TaskTreeRowView,
    TaskView, TurnTreeView, DEFAULT_TAIL_BATCH, DEFAULT_TAIL_RETENTION, MAX_TAIL_BATCH,
};
pub use execution::RouterProgressStore;
pub use handler::RuntimeControl;
pub use pipe_transport::PipeTransport;
pub use projection::{AppliedBatch, ControlProjection, ProjectionError};
pub use server::{ControlServer, ServerError};
pub use transport::{ControlTransport, LoopbackTransport, TransportError};
// Wire contract re-exports so consumers (CLI/desktop) need only `wind-runtime`.
pub use wind_protocol::control::{
    ControlEvent, ControlMethod, ControlRequest, ControlResponse, EventTail, SnapshotWatermark,
};
// Re-exported so the CLI (which only depends on `wind-runtime`) can configure
// the pipe without importing `wind-platform` directly.
pub use wind_platform::ipc::PipeOptions;
