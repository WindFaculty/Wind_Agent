//! Deterministic verification (G04-11): model text never marks a task
//! complete; every criterion runs through the tool pipeline and is persisted.
//!
//! The verification contracts (criteria, request, result) are pure domain
//! vocabulary and live in `crate::domain::verification`; this folder owns the
//! runner and plan execution.

pub mod plan;
pub mod runner;
pub mod targeted;

pub use crate::domain::verification::{
    VerificationCheckResult, VerificationCriterion, VerificationMode, VerificationRequest,
    VerificationResult,
};
pub use crate::ports::verification_targets::{VerificationTarget, VerificationTargetPort};
pub use plan::command_plan;
pub use runner::VerificationRunner;
pub use targeted::{request_from_targets, resolve_verification};
