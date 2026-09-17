//! Effect classification and the replay matrix (WA05.P2.T4).
//!
//! The effect class decides what may happen after an unknown outcome. It is
//! declared by the adapter and never inferred from an operation name or a
//! command string.

wind_kernel::string_enum!(
    /// Effect class of one integration tool.
    EffectClass {
        ReadOnly => "READ_ONLY",
        IdempotentWrite => "IDEMPOTENT_WRITE",
        ReversibleWrite => "REVERSIBLE_WRITE",
        NonReversibleUnknown => "NON_REVERSIBLE_UNKNOWN",
        LongRunning => "LONG_RUNNING",
    }
);

impl EffectClass {
    /// Whether executing the tool can change state outside the process image.
    pub const fn mutates(self) -> bool {
        !matches!(self, EffectClass::ReadOnly)
    }

    /// The recovery rule attached to this effect class.
    pub const fn replay_rule(self) -> ReplayRule {
        match self {
            EffectClass::ReadOnly => ReplayRule::BoundedRetry,
            EffectClass::IdempotentWrite => ReplayRule::IdempotencyKey,
            EffectClass::ReversibleWrite => ReplayRule::CheckpointCompensation,
            EffectClass::NonReversibleUnknown => ReplayRule::ReconcileRequired,
            EffectClass::LongRunning => ReplayRule::KeepOccupancy,
        }
    }
}

/// How a tool may be retried after a failure or an unknown outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayRule {
    /// Read-only work may be retried with a bounded attempt budget.
    BoundedRetry,
    /// Retry must reuse the declared idempotency key so the external system
    /// collapses duplicates.
    IdempotencyKey,
    /// Retry requires a checkpoint and its compensation before the effect.
    CheckpointCompensation,
    /// The effect may already be committed and cannot be undone: reconcile the
    /// external state before deciding anything.
    ReconcileRequired,
    /// A long-running operation keeps its occupancy until it reaches a terminal
    /// state; it is never blindly retried while running.
    KeepOccupancy,
}

/// Concrete retry plan for one attempt of one tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayDecision {
    pub allow_retry: bool,
    pub reuse_idempotency_key: bool,
    pub requires_checkpoint: bool,
    pub requires_reconcile: bool,
    pub keep_occupancy: bool,
    pub reason: &'static str,
}

impl ReplayDecision {
    fn deny(reason: &'static str) -> Self {
        Self {
            allow_retry: false,
            reuse_idempotency_key: false,
            requires_checkpoint: false,
            requires_reconcile: false,
            keep_occupancy: false,
            reason,
        }
    }
}

/// Decide whether an attempt may be retried. `attempts_used` is the number of
/// attempts already spent (the current attempt is not counted as retryable when
/// it equals `max_attempts`).
pub fn plan_replay(
    class: EffectClass,
    attempts_used: u32,
    max_attempts: u32,
    has_idempotency_key: bool,
    has_checkpoint: bool,
) -> ReplayDecision {
    match class {
        EffectClass::ReadOnly => {
            if attempts_used < max_attempts {
                ReplayDecision {
                    allow_retry: true,
                    reuse_idempotency_key: false,
                    requires_checkpoint: false,
                    requires_reconcile: false,
                    keep_occupancy: false,
                    reason: "read-only retry within the attempt budget",
                }
            } else {
                ReplayDecision::deny("read-only attempt budget exhausted")
            }
        }
        EffectClass::IdempotentWrite => {
            if !has_idempotency_key {
                ReplayDecision::deny("idempotent write needs a declared idempotency key")
            } else if attempts_used < max_attempts {
                ReplayDecision {
                    allow_retry: true,
                    reuse_idempotency_key: true,
                    requires_checkpoint: false,
                    requires_reconcile: false,
                    keep_occupancy: false,
                    reason: "idempotent write retried with the same key",
                }
            } else {
                ReplayDecision::deny("idempotent write attempt budget exhausted")
            }
        }
        EffectClass::ReversibleWrite => {
            if !has_checkpoint {
                ReplayDecision::deny("reversible write needs a checkpoint before retry")
            } else if attempts_used < max_attempts {
                ReplayDecision {
                    allow_retry: true,
                    reuse_idempotency_key: false,
                    requires_checkpoint: true,
                    requires_reconcile: false,
                    keep_occupancy: false,
                    reason: "reversible write retried from its checkpoint",
                }
            } else {
                ReplayDecision::deny("reversible write attempt budget exhausted")
            }
        }
        EffectClass::NonReversibleUnknown => ReplayDecision {
            allow_retry: false,
            reuse_idempotency_key: false,
            requires_checkpoint: false,
            requires_reconcile: true,
            keep_occupancy: false,
            reason: "non-reversible effect must be reconciled before any retry",
        },
        EffectClass::LongRunning => ReplayDecision {
            allow_retry: false,
            reuse_idempotency_key: false,
            requires_checkpoint: false,
            requires_reconcile: false,
            keep_occupancy: true,
            reason: "long-running operation keeps its occupancy until terminal",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_retries_are_bounded() {
        let allowed = plan_replay(EffectClass::ReadOnly, 1, 3, false, false);
        assert!(allowed.allow_retry);
        let exhausted = plan_replay(EffectClass::ReadOnly, 3, 3, false, false);
        assert!(!exhausted.allow_retry);
    }

    #[test]
    fn idempotent_write_requires_a_key() {
        assert!(!plan_replay(EffectClass::IdempotentWrite, 0, 3, false, false).allow_retry);
        let decision = plan_replay(EffectClass::IdempotentWrite, 0, 3, true, false);
        assert!(decision.allow_retry);
        assert!(decision.reuse_idempotency_key);
    }

    #[test]
    fn reversible_write_needs_a_checkpoint() {
        assert!(!plan_replay(EffectClass::ReversibleWrite, 0, 3, false, false).allow_retry);
        let decision = plan_replay(EffectClass::ReversibleWrite, 0, 3, false, true);
        assert!(decision.allow_retry);
        assert!(decision.requires_checkpoint);
    }

    #[test]
    fn non_reversible_unknown_must_reconcile() {
        let decision = plan_replay(EffectClass::NonReversibleUnknown, 0, 3, false, false);
        assert!(!decision.allow_retry);
        assert!(decision.requires_reconcile);
    }

    #[test]
    fn long_running_keeps_occupancy() {
        let decision = plan_replay(EffectClass::LongRunning, 0, 3, false, false);
        assert!(decision.keep_occupancy);
        assert!(!decision.allow_retry);
    }

    #[test]
    fn classification_roundtrips() {
        for class in EffectClass::ALL {
            assert_eq!(EffectClass::parse(class.as_str()), Some(*class));
        }
    }
}
