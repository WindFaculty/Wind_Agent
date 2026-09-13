//! P09 compatibility bridge for `wind-approval`.
//!
//! The approval runtime moved to `core/security/wind-security`
//! (`wind_security::approval`). This crate only re-exports the old surface so
//! existing callers keep compiling; it is removed at P13.

/// Compatibility module path (`wind_approval::error`).
pub mod error {
    pub use wind_security::approval::ApprovalError;
}

/// Compatibility module path (`wind_approval::service`).
pub mod service {
    pub use wind_security::approval::ApprovalService;
}

pub use wind_security::approval::{
    ApprovalDecisionRow, ApprovalError, ApprovalRequestRow, ApprovalService,
};
