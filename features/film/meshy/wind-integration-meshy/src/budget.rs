//! The Meshy credit budget.
//!
//! This ledger is intentionally independent from the LLM token budget: a
//! provider task's credits are never folded into `TokenBudget`. It only guards
//! whether a new billable submit is affordable.

use crate::error::MeshyError;

/// A hard ceiling on Meshy credits spent by this runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshyBudget {
    limit_credits: u32,
    spent_credits: u32,
}

impl MeshyBudget {
    /// A budget with an explicit credit ceiling. `0` refuses every paid submit.
    pub fn new(limit_credits: u32) -> Self {
        Self {
            limit_credits,
            spent_credits: 0,
        }
    }

    /// An unlimited budget (still tracked) — for tests and manual runs.
    pub fn unlimited() -> Self {
        Self::new(u32::MAX)
    }

    pub fn limit_credits(&self) -> u32 {
        self.limit_credits
    }

    pub fn spent_credits(&self) -> u32 {
        self.spent_credits
    }

    pub fn remaining_credits(&self) -> u32 {
        self.limit_credits.saturating_sub(self.spent_credits)
    }

    /// Whether `cost` more credits would stay within the ceiling.
    pub fn can_afford(&self, cost: u32) -> bool {
        self.spent_credits.saturating_add(cost) <= self.limit_credits
    }

    /// Authorize a cost or fail with the exact numbers.
    pub fn authorize(&self, cost: u32) -> Result<(), MeshyError> {
        if self.can_afford(cost) {
            Ok(())
        } else {
            Err(MeshyError::BudgetExceeded {
                spent: self.spent_credits,
                requested: cost,
                limit: self.limit_credits,
            })
        }
    }

    /// Record actual spend. Callers authorize first; this saturates rather than
    /// panicking so a provider that reports more than estimated cannot crash a
    /// completed task.
    pub fn spend(&mut self, cost: u32) {
        self.spent_credits = self.spent_credits.saturating_add(cost);
    }
}

impl Default for MeshyBudget {
    fn default() -> Self {
        Self::unlimited()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_refuses_beyond_ceiling() {
        let budget = MeshyBudget::new(5);
        assert!(matches!(
            budget.authorize(20),
            Err(MeshyError::BudgetExceeded {
                requested: 20,
                limit: 5,
                ..
            })
        ));
    }

    #[test]
    fn spend_tracks_separately_from_llm_tokens() {
        let mut budget = MeshyBudget::new(100);
        assert!(budget.authorize(20).is_ok());
        budget.spend(20);
        assert_eq!(budget.spent_credits(), 20);
        assert_eq!(budget.remaining_credits(), 80);
    }
}
