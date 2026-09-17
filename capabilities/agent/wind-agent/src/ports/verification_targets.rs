//! P20.4/P20.5: targeted verification planning port.
//!
//! The agent owns *when* verification runs (a mutation is never COMPLETED
//! without a passing deterministic check). The composition root owns *what*
//! the targeted check is: it implements this port over the code-intelligence
//! graph (changed symbol -> tested_by edges -> targeted test commands) with a
//! path/name heuristic fallback. Commands are already-formed criteria, so the
//! agent never needs to know about packages or languages.

use crate::domain::verification::VerificationCriterion;
use serde::{Deserialize, Serialize};

/// One deterministic check derived for the changed files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationTarget {
    /// Why this target exists ("tested_by edge", "path heuristic", ...).
    pub reason: String,
    /// Workspace-relative files this target verifies.
    pub paths: Vec<String>,
    /// The command criterion to execute through the tool pipeline.
    pub criterion: VerificationCriterion,
}

/// Supplies deterministic verification commands for changed files.
pub trait VerificationTargetPort: Send + Sync {
    /// Targeted checks for exactly the changed files. Returns an empty list
    /// when nothing can be derived (the caller then keeps the existing
    /// "effectful task without verification" failure).
    fn targets_for_changed(&self, changed_paths: &[String]) -> Vec<VerificationTarget>;
}
