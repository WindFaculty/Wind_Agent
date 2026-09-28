//! Unit tests for the coding loop's pure decision helpers.
use super::complete::{verdict_of, VerificationVerdict};
use super::*;
use crate::domain::verification::VerificationCheckResult;
use wind_kernel::Timestamp;

fn check(
    criterion_id: &str,
    required: bool,
    passed: bool,
    executed: bool,
) -> VerificationCheckResult {
    VerificationCheckResult {
        criterion_id: criterion_id.to_string(),
        required,
        passed,
        executed,
        detail: if executed {
            "ran".to_string()
        } else {
            "verification check requires approval (approval apr_1); verification is inconclusive"
                .to_string()
        },
        evidence: Vec::new(),
        artifact_refs: Vec::new(),
    }
}

fn verdict(state: VerificationState, results: Vec<VerificationCheckResult>) -> VerificationVerdict {
    verdict_of(&VerificationResult {
        verification_id: "ver_1-r1".to_string(),
        state,
        results,
        started_at: Timestamp::from_unix_seconds(0).unwrap(),
        finished_at: Timestamp::from_unix_seconds(1).unwrap(),
    })
}

/// A check that never ran proves nothing about the work. Reporting it as a
/// failed check sends the model to repair something that may not be broken and
/// fails the turn with a reason that misdescribes what happened, so the loop
/// reads `INCONCLUSIVE` as its own outcome rather than folding it into `Failed`.
#[test]
fn an_inconclusive_verdict_is_not_a_failed_one() {
    let result = verdict(
        VerificationState::Inconclusive,
        vec![check("required_command", true, false, false)],
    );
    assert_eq!(result, VerificationVerdict::Inconclusive);
    assert_ne!(
        result,
        VerificationVerdict::Fail,
        "a check that never ran must not be reported as a failed check"
    );
}

#[test]
fn an_executed_failing_check_is_a_failure() {
    let result = verdict(
        VerificationState::Failed,
        vec![check("required_command", true, false, true)],
    );
    assert_eq!(result, VerificationVerdict::Fail);
}

#[test]
fn an_executed_passing_check_passes() {
    let result = verdict(
        VerificationState::Passed,
        vec![check("required_command", true, true, true)],
    );
    assert_eq!(result, VerificationVerdict::Pass);
}

/// Fail-closed: a verdict that claims `Passed` while a required check never
/// ran contradicts its own evidence, so it is a failure, not a pass.
#[test]
fn a_passed_state_with_an_unexecuted_required_check_fails_closed() {
    let result = verdict(
        VerificationState::Passed,
        vec![check("required_command", true, false, false)],
    );
    assert_eq!(result, VerificationVerdict::Fail);
}

/// A model that answers with prose produces a reused verdict, and a reused
/// verdict must never consume the repair budget. Before P41 every failing
/// round cost a repair, so a turn could burn `max_repair_rounds` and fail
/// as "repair budget exhausted" having changed nothing.
#[test]
fn a_reused_verdict_never_consumes_a_repair_round() {
    // repairs is already at the ceiling: only a genuinely fresh verdict
    // could still buy a repair round.
    assert_eq!(
        failed_verdict(false, 2, 0, 2),
        FailedVerdict::NoRepairBudget,
        "a fresh verdict with no repair budget left must fail"
    );
    assert_eq!(
        failed_verdict(true, 2, 0, 2),
        FailedVerdict::Stalled,
        "a reused verdict must stall, not report the repair budget"
    );
}

#[test]
fn a_fresh_failing_verdict_is_a_repair_round() {
    assert_eq!(failed_verdict(false, 0, 3, 2), FailedVerdict::Repair);
    assert_eq!(failed_verdict(false, 1, 0, 2), FailedVerdict::Repair);
}

/// Stalling is bounded by MAX_STALLED_ROUNDS, so a model that only ever
/// talks fails with a specific reason instead of spinning until the
/// model-call budget dies.
#[test]
fn stalling_is_bounded_and_fails_with_its_own_reason() {
    let last = MAX_STALLED_ROUNDS - 1;
    assert_eq!(failed_verdict(true, 0, last, 2), FailedVerdict::Stalled);
    assert_eq!(
        failed_verdict(true, 0, MAX_STALLED_ROUNDS, 2),
        FailedVerdict::NoProgressBudget
    );
}
