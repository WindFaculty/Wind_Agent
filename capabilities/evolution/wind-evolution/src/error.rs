//! Evolution domain errors.
//!
//! Every failure is a typed, finite reason: an illegal lifecycle edge, a digest
//! that no longer matches the referenced artifact, a contract/security gate that
//! failed or a budget that cannot be settled. There is no generic "evolution
//! failed" variant.

use std::fmt;

use crate::candidates::CandidateState;

/// A rejected evolution operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvolutionError {
    /// A manifest is malformed or missing a required field.
    InvalidManifest { subject: String, detail: String },
    /// A lifecycle transition is not legal from the current state.
    IllegalTransition {
        candidate: String,
        from: CandidateState,
        to: CandidateState,
    },
    /// Contract or security tests did not pass in the isolated build.
    ContractFailed { candidate: String, detail: String },
    /// Independent evaluation failed a hard gate, so the candidate is rejected.
    EvaluationGateFailed { candidate: String, reason: String },
    /// No candidate with that id is known.
    UnknownCandidate(String),
    /// A digest does not match the artifact it is supposed to identify.
    DigestMismatch {
        subject: String,
        expected: String,
        actual: String,
    },
    /// Evidence was produced for a different (now obsolete) bundle digest.
    StaleEvidence { detail: String },
    /// Settling an experiment would exceed its reservation.
    BudgetExceeded { reserved: u64, actual: u64 },
    /// An experiment budget was already settled.
    AlreadySettled { experiment: String },
    /// The subject is not eligible for the requested operation.
    NotEligible { subject: String, reason: String },
    /// A referenced record does not exist.
    NotFound(String),
}

impl fmt::Display for EvolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvolutionError::InvalidManifest { subject, detail } => {
                write!(f, "invalid evolution manifest {subject}: {detail}")
            }
            EvolutionError::IllegalTransition {
                candidate,
                from,
                to,
            } => write!(
                f,
                "candidate {candidate} cannot move from {} to {}",
                from.as_str(),
                to.as_str()
            ),
            EvolutionError::ContractFailed { candidate, detail } => {
                write!(f, "candidate {candidate} failed its contract: {detail}")
            }
            EvolutionError::EvaluationGateFailed { candidate, reason } => {
                write!(f, "candidate {candidate} failed a hard gate: {reason}")
            }
            EvolutionError::UnknownCandidate(candidate) => {
                write!(f, "unknown candidate: {candidate}")
            }
            EvolutionError::DigestMismatch {
                subject,
                expected,
                actual,
            } => write!(
                f,
                "digest mismatch for {subject}: expected {expected}, got {actual}"
            ),
            EvolutionError::StaleEvidence { detail } => {
                write!(f, "stale evidence: {detail}")
            }
            EvolutionError::BudgetExceeded { reserved, actual } => write!(
                f,
                "experiment budget exceeded: reserved {reserved}, actual {actual}"
            ),
            EvolutionError::AlreadySettled { experiment } => {
                write!(f, "experiment budget already settled: {experiment}")
            }
            EvolutionError::NotEligible { subject, reason } => {
                write!(f, "{subject} is not eligible: {reason}")
            }
            EvolutionError::NotFound(record) => write!(f, "record not found: {record}"),
        }
    }
}

impl std::error::Error for EvolutionError {}
