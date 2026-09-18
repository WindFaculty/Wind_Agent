//! Memory domain errors.

use std::fmt;

/// A rejected memory operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryError {
    /// A record is malformed (empty id, bad scope, ...).
    Invalid(String),
    /// The referenced record does not exist.
    NotFound(String),
    /// A lesson transition is not legal from its current status.
    IllegalTransition { from: String, to: String },
    /// A retrieval query tried to reach outside its declared scope.
    ScopeViolation(String),
    /// A source revision is newer than the lesson was verified against.
    Stale { lesson_id: String, source: String },
    /// The learning queue or budget refused more work.
    BudgetExceeded(String),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemoryError::Invalid(detail) => write!(f, "invalid memory record: {detail}"),
            MemoryError::NotFound(id) => write!(f, "memory record not found: {id}"),
            MemoryError::IllegalTransition { from, to } => {
                write!(f, "illegal lesson transition {from} -> {to}")
            }
            MemoryError::ScopeViolation(detail) => write!(f, "memory scope violation: {detail}"),
            MemoryError::Stale { lesson_id, source } => {
                write!(f, "lesson {lesson_id} is stale against source {source}")
            }
            MemoryError::BudgetExceeded(detail) => write!(f, "learning budget exhausted: {detail}"),
        }
    }
}

impl std::error::Error for MemoryError {}
