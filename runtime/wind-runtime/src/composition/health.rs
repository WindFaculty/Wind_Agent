//! Runtime health gate (P02).
//!
//! Recovery and terminal-commit failures must never be swallowed: the runtime
//! records the first cause, the control-plane health view reports `DEGRADED`,
//! and the durable row is left non-terminal so the next startup reconciliation
//! classifies it. Degraded is sticky for the life of the process; only a
//! restart (and a successful recovery) clears it.

use std::sync::Mutex;

/// Process-wide degraded state shared by the runtime and its workers.
#[derive(Debug, Default)]
pub struct RuntimeHealth {
    degraded_reason: Mutex<Option<String>>,
}

impl RuntimeHealth {
    /// Record the first degradation cause. Later causes are logged by the
    /// caller but never replace the root cause.
    pub fn mark_degraded(&self, reason: impl Into<String>) {
        let mut guard = match self.degraded_reason.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.is_none() {
            *guard = Some(reason.into());
        }
    }

    pub fn degraded_reason(&self) -> Option<String> {
        match self.degraded_reason.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}
