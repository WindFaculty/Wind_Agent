//! P20.4/P20.5: resolve the verification request for a completion attempt.
//!
//! Explicit plans always win. Otherwise, when effects were observed and the
//! mode allows derivation, the composition root's [`VerificationTargetPort`]
//! supplies targeted commands (tests mapped to the changed symbols plus a
//! language checker fallback). Every derived request is deterministic: the
//! same changed set always produces the same criteria in the same order.

use crate::domain::verification::{VerificationCriterion, VerificationMode, VerificationRequest};
use crate::ports::verification_targets::{VerificationTarget, VerificationTargetPort};
use wind_kernel::{SessionId, TurnId};

/// Resolve the plan to run for one completion attempt.
///
/// Returns `None` when no plan exists *and* no derivation is allowed/possible;
/// the caller then keeps the "effectful task without verification" failure.
pub fn resolve_verification(
    mode: VerificationMode,
    explicit: Option<&VerificationRequest>,
    targets: Option<&dyn VerificationTargetPort>,
    changed_paths: &[String],
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Option<VerificationRequest> {
    if let Some(explicit) = explicit {
        return Some(explicit.clone());
    }
    if !mode.derives_plans() {
        return None;
    }
    let port = targets?;
    let derived = port.targets_for_changed(changed_paths);
    request_from_targets(derived, session_id, turn_id)
}

/// Build one deterministic request from the derived targets. Criteria are
/// deduplicated by (kind, params) while keeping first-seen order.
pub fn request_from_targets(
    targets: Vec<VerificationTarget>,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Option<VerificationRequest> {
    let mut criteria: Vec<VerificationCriterion> = Vec::new();
    for (index, target) in targets.into_iter().enumerate() {
        let mut criterion = target.criterion;
        criterion.criterion_id = format!("targeted_{index}");
        criterion.required = true;
        if criteria
            .iter()
            .any(|known| known.kind == criterion.kind && known.params == criterion.params)
        {
            continue;
        }
        criteria.push(criterion);
    }
    if criteria.is_empty() {
        return None;
    }
    Some(VerificationRequest {
        verification_id: format!("ver_auto_{}", turn_id.as_str()),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        task_id: None,
        plan_version: 1,
        criteria,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::verification::VerificationMode;
    use serde_json::json;

    fn criterion(name: &str) -> VerificationCriterion {
        VerificationCriterion {
            criterion_id: "placeholder".to_string(),
            kind: "command_exit_zero".to_string(),
            required: false,
            params: json!({"executable": "cargo", "args": ["test", name]}),
        }
    }

    fn session() -> SessionId {
        SessionId::new("ses_1").unwrap()
    }

    fn turn() -> TurnId {
        TurnId::new("trn_1").unwrap()
    }

    struct FixedPort(Vec<VerificationTarget>);

    impl VerificationTargetPort for FixedPort {
        fn targets_for_changed(&self, _changed_paths: &[String]) -> Vec<VerificationTarget> {
            self.0.clone()
        }
    }

    #[test]
    fn manual_mode_never_derives() {
        let port = FixedPort(vec![VerificationTarget {
            reason: "tested_by".to_string(),
            paths: vec!["src/a.rs".to_string()],
            criterion: criterion("alpha"),
        }]);
        assert!(resolve_verification(
            VerificationMode::Manual,
            None,
            Some(&port),
            &["src/a.rs".to_string()],
            &session(),
            &turn()
        )
        .is_none());
    }

    #[test]
    fn auto_mode_derives_deterministically_and_dedupes() {
        let port = FixedPort(vec![
            VerificationTarget {
                reason: "tested_by".to_string(),
                paths: vec!["src/a.rs".to_string()],
                criterion: criterion("alpha"),
            },
            VerificationTarget {
                reason: "tested_by".to_string(),
                paths: vec!["src/a.rs".to_string()],
                criterion: criterion("alpha"),
            },
            VerificationTarget {
                reason: "fallback".to_string(),
                paths: vec!["src/a.rs".to_string()],
                criterion: VerificationCriterion {
                    criterion_id: "placeholder".to_string(),
                    kind: "command_exit_zero".to_string(),
                    required: false,
                    params: json!({"executable": "cargo", "args": ["check"]}),
                },
            },
        ]);
        let request = resolve_verification(
            VerificationMode::Auto,
            None,
            Some(&port),
            &["src/a.rs".to_string()],
            &session(),
            &turn(),
        )
        .expect("derived plan");
        assert_eq!(request.verification_id, "ver_auto_trn_1");
        assert_eq!(request.criteria.len(), 2, "duplicate criterion collapsed");
        assert!(request.criteria.iter().all(|criterion| criterion.required));
        assert_eq!(request.criteria[0].criterion_id, "targeted_0");
        assert_eq!(request.criteria[1].criterion_id, "targeted_2");
    }

    #[test]
    fn explicit_plans_always_win() {
        let explicit = VerificationRequest {
            verification_id: "ver_explicit".to_string(),
            session_id: session(),
            turn_id: turn(),
            task_id: None,
            plan_version: 1,
            criteria: vec![criterion("explicit")],
        };
        let port = FixedPort(vec![VerificationTarget {
            reason: "tested_by".to_string(),
            paths: vec!["src/a.rs".to_string()],
            criterion: criterion("derived"),
        }]);
        let request = resolve_verification(
            VerificationMode::Auto,
            Some(&explicit),
            Some(&port),
            &["src/a.rs".to_string()],
            &session(),
            &turn(),
        )
        .expect("explicit plan");
        assert_eq!(request.verification_id, "ver_explicit");
        assert_eq!(request.criteria.len(), 1);
    }

    #[test]
    fn an_empty_derivation_stays_none() {
        let port = FixedPort(Vec::new());
        assert!(resolve_verification(
            VerificationMode::Auto,
            None,
            Some(&port),
            &[],
            &session(),
            &turn()
        )
        .is_none());
    }
}
