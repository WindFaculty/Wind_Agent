//! Tool transition semantics (G04, Core V2 §15).
//!
//! Every terminal event must be derived from a [`TransitionResult`]: only
//! `changed == true` may publish a state-change event. The adapter produces
//! `changed` from the atomic compare-and-set; the domain owns the intent graph
//! below so "is this transition legal at all" is decided by core, while the
//! repository only guarantees atomicity.
//!
//! Wiring note (P06): the storage CAS remains the enforcement point for the
//! current runtime; this graph is the core-owned authority the adapter checks
//! against as ports are inverted.

use crate::lifecycle::ToolOperationState;

/// Outcome of one attempted state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionResult<S> {
    pub previous: S,
    pub current: S,
    pub changed: bool,
}

impl<S: Copy> TransitionResult<S> {
    pub const fn new(previous: S, current: S, changed: bool) -> Self {
        Self {
            previous,
            current,
            changed,
        }
    }

    /// A transition that did not change the row (stale/losing actor).
    pub const fn unchanged(previous: S) -> Self {
        Self {
            previous,
            current: previous,
            changed: false,
        }
    }
}

impl ToolOperationState {
    /// Whether `to` is a legal next state for this operation state.
    ///
    /// Terminal states allow nothing; `OutcomeUnknown` is a hold state that
    /// never transitions again without an explicit reconciliation decision.
    pub const fn can_transition_to(self, to: ToolOperationState) -> bool {
        use ToolOperationState as St;
        match self {
            St::Created => matches!(to, St::Validated),
            St::Validated => matches!(to, St::Authorized | St::WaitingApproval | St::Denied),
            St::WaitingApproval => matches!(to, St::Authorized | St::Denied),
            St::Authorized => matches!(to, St::Dispatching | St::Cancelled),
            St::Dispatching => matches!(
                to,
                St::Dispatched | St::Succeeded | St::Failed | St::Cancelled | St::OutcomeUnknown
            ),
            St::Dispatched => matches!(
                to,
                St::Succeeded | St::Failed | St::Cancelled | St::OutcomeUnknown
            ),
            St::Succeeded | St::Failed | St::Denied | St::Cancelled | St::OutcomeUnknown => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ToolOperationState as St;

    #[test]
    fn happy_path_transitions_are_legal() {
        let path = [
            (St::Created, St::Validated),
            (St::Validated, St::Authorized),
            (St::Authorized, St::Dispatching),
            (St::Dispatching, St::Succeeded),
        ];
        for (from, to) in path {
            assert!(from.can_transition_to(to), "{from} -> {to}");
        }
    }

    #[test]
    fn approval_and_denial_paths_are_legal() {
        assert!(St::Validated.can_transition_to(St::WaitingApproval));
        assert!(St::WaitingApproval.can_transition_to(St::Authorized));
        assert!(St::Validated.can_transition_to(St::Denied));
        assert!(St::Authorized.can_transition_to(St::Cancelled));
        assert!(St::Dispatching.can_transition_to(St::OutcomeUnknown));
    }

    #[test]
    fn terminal_states_never_transition() {
        for state in [
            St::Succeeded,
            St::Failed,
            St::Denied,
            St::Cancelled,
            St::OutcomeUnknown,
        ] {
            for to in St::ALL {
                assert!(!state.can_transition_to(*to), "{state} -> {to}");
            }
        }
    }

    #[test]
    fn transition_result_flags_only_real_changes() {
        let changed = TransitionResult::new(St::Authorized, St::Dispatching, true);
        assert!(changed.changed);
        let stale = TransitionResult::unchanged(St::Dispatching);
        assert!(!stale.changed);
        assert_eq!(stale.previous, stale.current);
    }
}
