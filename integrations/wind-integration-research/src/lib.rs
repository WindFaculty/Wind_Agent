//! `wind-integration-research` — research with provenance (WA07.P4).
//!
//! Source records keep URL/provider, retrieval time, an optional publication
//! time that is never fabricated, a SHA-256 snapshot and license metadata.
//! Values are normalized with a recorded transformation lineage; calculations
//! are deterministic and reproducible from a code hash; claims distinguish
//! fact/estimate/inference/unknown and link to a source section; and an
//! independent verifier checks citations, freshness, arithmetic, uncertainty
//! and scope.
//!
//! Market research never carries trading permission. See `README.md`.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod calculation;
pub mod claim;
pub mod error;
pub mod fixture;
pub mod normalize;
pub mod report;
pub mod source;

pub use adapter::{ResearchAdapter, RESEARCH_OPERATIONS};
pub use calculation::{Calculation, Expr};
pub use claim::{find_contradictions, Claim, ClaimKind, Contradiction, SourceRef};
pub use error::ResearchError;
pub use normalize::{
    unit_from_code, Dimension, Lineage, NormalizedValue, Quantity, Transformation, Unit,
};
pub use report::{
    action_permission, is_trading_action, ActionDecision, Report, ReportIssue, ReportVerifier,
    Severity, VerificationReport, Verdict, RESEARCH_PERMISSIONS,
};
pub use source::{sha256_hex, SourceRecord, SourceLedger};
