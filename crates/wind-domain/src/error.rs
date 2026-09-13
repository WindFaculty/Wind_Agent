//! Compatibility bridge (P02): the error taxonomy moved to `wind-kernel`.
//! Existing `wind_domain::error::*` and `wind_domain::*` imports keep working
//! unchanged. Re-exports are explicit (no glob) on purpose:
//! `tests/architecture/public_surface.rs` forbids cross-crate glob re-exports.

pub use wind_kernel::error::{
    DomainError, ErrorCategory, ErrorCode, InternalErrorKind, RuntimeError, MAX_MESSAGE_SAFE_LEN,
};
