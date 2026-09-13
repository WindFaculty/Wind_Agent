//! Deterministic token estimate and input budget.

/// Deterministic token estimate: `ceil(utf8_bytes / 4)`. Deliberately
/// conservative and provider-independent; a real tokenizer is a later phase.
pub fn estimate_tokens(text: &str) -> u64 {
    let bytes = text.len() as u64;
    bytes.div_ceil(4)
}

/// Budget input for one turn.
#[derive(Debug, Clone)]
pub struct ContextLimits {
    /// Model context window. `None` means UNKNOWN; the builder must not guess.
    pub context_limit: Option<u64>,
    /// Tokens reserved for the model's output.
    pub reserved_output_tokens: u64,
    /// Safety reserve for estimation error.
    pub safety_reserve_tokens: u64,
    /// Explicit gateway input cap, if any.
    pub max_input_tokens: Option<u64>,
}

impl ContextLimits {
    /// Available input budget, or `None` when no verified limit exists.
    pub fn available_input_tokens(&self) -> Option<u64> {
        let model_budget = self.context_limit.map(|limit| {
            limit
                .saturating_sub(self.reserved_output_tokens)
                .saturating_sub(self.safety_reserve_tokens)
        });
        match (model_budget, self.max_input_tokens) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_is_byte_bound_ceiling() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }

    #[test]
    fn budget_uses_the_smallest_verified_bound() {
        let limits = ContextLimits {
            context_limit: Some(100),
            reserved_output_tokens: 30,
            safety_reserve_tokens: 10,
            max_input_tokens: Some(40),
        };
        assert_eq!(limits.available_input_tokens(), Some(40));

        let limits = ContextLimits {
            context_limit: Some(100),
            reserved_output_tokens: 30,
            safety_reserve_tokens: 10,
            max_input_tokens: None,
        };
        assert_eq!(limits.available_input_tokens(), Some(60));

        let limits = ContextLimits {
            context_limit: None,
            reserved_output_tokens: 0,
            safety_reserve_tokens: 0,
            max_input_tokens: Some(40),
        };
        assert_eq!(limits.available_input_tokens(), Some(40));
    }

    #[test]
    fn unknown_limit_stays_unknown() {
        let limits = ContextLimits {
            context_limit: None,
            reserved_output_tokens: 10,
            safety_reserve_tokens: 10,
            max_input_tokens: None,
        };
        assert_eq!(limits.available_input_tokens(), None);
    }
}
