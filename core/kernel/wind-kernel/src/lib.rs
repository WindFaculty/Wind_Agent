//! `wind-kernel` — shared runtime primitives for WindAgent Core V2 (P02).
//!
//! The kernel is intentionally tiny and business-free:
//!
//! * [`identity`] — canonical typed identifiers (`SessionId`, `TurnId`, ...);
//! * [`error`] — the public error taxonomy (`ErrorCode`, `DomainError`,
//!   `RuntimeError`);
//! * [`time`] — `Timestamp`, the `Clock` port and `SystemClock`;
//! * [`cancellation`] — cooperative token and capability-neutral reason;
//! * [`event`] — capability-neutral `EventMetadata`.
//!
//! Architecture gate (P02): the kernel must never depend on `wind-agent`,
//! `wind-model`, `wind-session`, `wind-storage`, SQLite, HTTP clients, Win32,
//! `clap` or desktop crates. `core/kernel/wind-kernel/tests/kernel_purity.rs`
//! and the workspace dependency policy enforce this.
//!
//! `wind-domain` and `wind-contracts` re-export these items as a compatibility
//! bridge (P02 → P13), so existing callers keep compiling unchanged.

pub mod cancellation;
pub mod error;
pub mod event;
pub mod identity;
pub mod time;

pub use cancellation::{CancelToken, CancellationReason, CancellationToken};
pub use error::{
    DomainError, ErrorCategory, ErrorCode, InternalErrorKind, Result, RuntimeError,
    MAX_MESSAGE_SAFE_LEN,
};
pub use event::EventMetadata;
pub use identity::{
    AgentId, AgentRunId, ArtifactId, CommandId, CorrelationId, EventId, IdError, IdKind, IdSource,
    OperationId, PrincipalId, RepositoryId, RequestId, SessionId, SnapshotId, TaskAttemptId,
    TaskId, ToolCallId, TurnId, WorkspaceId, ID_SPECS, MAX_ID_LEN,
};
pub use time::{Clock, SystemClock, Timestamp};
