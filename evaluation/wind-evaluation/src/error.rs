//! Independent evaluator errors.

use std::fmt;

/// A rejected evaluation operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvaluationError {
    /// A task set is malformed (duplicate id, empty field).
    InvalidTaskSet { detail: String },
    /// A run configuration is inconsistent between candidate and baseline.
    ConditionMismatch { detail: String },
    /// The holdout was touched by candidate-visible code.
    HoldoutViolation { detail: String },
    /// A grader write was attempted outside the evaluator authority.
    GraderWriteDenied { subject: String },
    /// No task with that id exists.
    UnknownTask(String),
}

impl fmt::Display for EvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvaluationError::InvalidTaskSet { detail } => {
                write!(f, "invalid task set: {detail}")
            }
            EvaluationError::ConditionMismatch { detail } => {
                write!(f, "candidate and baseline conditions differ: {detail}")
            }
            EvaluationError::HoldoutViolation { detail } => {
                write!(f, "holdout violation: {detail}")
            }
            EvaluationError::GraderWriteDenied { subject } => {
                write!(f, "grader write denied for {subject}")
            }
            EvaluationError::UnknownTask(task) => write!(f, "unknown evaluation task: {task}"),
        }
    }
}

impl std::error::Error for EvaluationError {}
