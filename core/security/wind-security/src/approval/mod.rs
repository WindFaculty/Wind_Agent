//! Approval runtime (G04-09).
//!
//! An approval grants exactly one operation: the one whose identity and
//! canonical arguments hash the user saw. There is no "approve shell forever"
//! scope in the MVP. This module persists requests/decisions and validates
//! them; it never executes anything.

pub mod contract;
pub mod error;
pub mod runtime;

pub use contract::{ApprovalDecision, ApprovalRequest};
pub use error::ApprovalError;
pub use runtime::ApprovalService;

pub use wind_storage::{ApprovalDecisionRow, ApprovalRequestRow};
