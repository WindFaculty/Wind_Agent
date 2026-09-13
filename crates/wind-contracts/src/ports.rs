//! Foundation ports (ADR-001 §3.2). Runtime code depends on these traits; only
//! the composition root and adapters know concrete implementations. No storage
//! handle, process handle or credential ever crosses a port boundary.

use crate::dto::{CanonicalToolCall, ModelRequest, ModelResult, ToolResult};
use serde_json::Value;
use wind_domain::RuntimeError;

/// Time source (P02: moved to `wind-kernel`; re-exported for compatibility).
/// Tests use the deterministic fake clock fixture.
pub use wind_kernel::time::{Clock, SystemClock};

/// Entity kinds and ID allocation are kernel primitives (P05: moved to
/// `wind-kernel`; re-exported here for compatibility).
pub use wind_kernel::identity::{IdKind, IdSource};

/// Model gateway port. Provider credentials live behind this boundary and are
/// never part of a `ModelRequest`.
pub trait ModelGateway: Send + Sync {
    fn complete(&self, request: ModelRequest) -> Result<ModelResult, RuntimeError>;
}

/// Tool execution port. Implementations own sandboxing/approval concerns.
pub trait ToolExecutor: Send + Sync {
    fn execute(&self, call: CanonicalToolCall) -> Result<ToolResult, RuntimeError>;
}

/// Advisory Python worker port (ADR-009). The worker never receives DB paths or
/// credentials; Rust validates every response before use.
pub trait WorkerClient: Send + Sync {
    fn call(&self, method: &str, params: Value) -> Result<Value, RuntimeError>;
}
