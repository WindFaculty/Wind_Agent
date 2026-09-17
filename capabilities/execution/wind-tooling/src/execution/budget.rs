//! Attempt budget semantics: how many dispatch attempts one operation may
//! consume before the runtime refuses to retry it.

use thiserror::Error;

/// Maximum number of physical attempts allowed for one logical operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptBudget {
    pub max_attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AttemptBudgetError {
    #[error("attempt budget exhausted (max {max_attempts})")]
    Exhausted { max_attempts: u32 },
}

impl AttemptBudget {
    pub const fn new(max_attempts: u32) -> Self {
        Self { max_attempts }
    }

    /// Next attempt number given the number of attempts already persisted.
    pub fn next_attempt(&self, existing_attempts: u32) -> Result<u32, AttemptBudgetError> {
        if existing_attempts >= self.max_attempts {
            return Err(AttemptBudgetError::Exhausted {
                max_attempts: self.max_attempts,
            });
        }
        Ok(existing_attempts + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_numbered_until_the_budget_is_spent() {
        let budget = AttemptBudget::new(2);
        assert_eq!(budget.next_attempt(0), Ok(1));
        assert_eq!(budget.next_attempt(1), Ok(2));
        assert_eq!(
            budget.next_attempt(2),
            Err(AttemptBudgetError::Exhausted { max_attempts: 2 })
        );
    }
}
