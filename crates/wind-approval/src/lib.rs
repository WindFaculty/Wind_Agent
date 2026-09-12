//! Approval runtime (G04-09).
//!
//! An approval grants exactly one operation: the one whose identity and
//! canonical arguments hash the user saw. There is no "approve shell forever"
//! scope in the MVP. This crate persists requests/decisions and validates
//! them; it never executes anything.

pub mod error;
pub mod service;

pub use error::ApprovalError;
pub use service::ApprovalService;

pub use wind_storage::{ApprovalDecisionRow, ApprovalRequestRow};
