//! Context core compatibility bridge (P08).
//!
//! The context capability moved to `core/context/wind-context`. This crate only
//! re-exports the same API so pre-P08 callers keep compiling; it is removed at
//! P13 once every caller imports `wind-context` directly.
//!
//! Explicit re-exports only: no logic, no glob re-exports.

pub use wind_context::{
    build_context, estimate_tokens, BuiltContext, ContextBuildRequest, ContextError, ContextLimits,
    HistoryMessage, TruncationStrategy,
};
