//! Arbitration tests, crate-internal.
//!
//! The end-to-end scenarios live in
//! `runtime/wind-runtime/tests/delegation_parent_join.rs`; these are the
//! classification table and the ordering rule on their own, because both are
//! pure and a pure function deserves a pure test.

use super::*;
use crate::join::arbitration::FailureRecord;
use crate::join::record::ChildRecord;
use crate::tasks::contract::{
    AssignmentId, RecoveryAction, WorkerOutput, WorkerResult, WorkerStatus,
};
use wind_kernel::{TaskAttemptId, TaskId};

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

fn result(id: &str, status: WorkerStatus) -> WorkerResult {
    WorkerResult {
        assignment_id: AssignmentId::new("asn_1"),
        task_id: task(id),
        attempt_id: TaskAttemptId::new("tatt_1").unwrap(),
        generation: 1,
        status,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    }
}

fn record(index: usize, id: &str, status: WorkerStatus, action: RecoveryAction) -> ChildRecord {
    ChildRecord::from_result(
        index,
        &result(id, status),
        action,
        format!("{id} finished"),
        0,
    )
}

fn empty_aggregation() -> Aggregation {
    Aggregation::fold(task("tsk_parent"), &[], &[])
}

#[test]
fn only_fail_parent_is_fatal() {
    // A child that says "I need a human" or "here is my partial" is not a
    // reason to tear down a fan-out that is otherwise working.
    assert_eq!(
        FailureClass::classify(WorkerStatus::Failed, RecoveryAction::FailParent),
        FailureClass::Fatal
    );
    for action in [
        RecoveryAction::Escalate,
        RecoveryAction::Retry,
        RecoveryAction::Replace,
    ] {
        let class = FailureClass::classify(WorkerStatus::Failed, action);
        assert_eq!(class, FailureClass::Signal, "{action} must be a Signal");
        assert!(
            !class.cancels_siblings(),
            "{action} must not cancel siblings"
        );
        assert!(
            !class.is_root_cause(),
            "{action} must not be the root cause"
        );
    }
    for action in [RecoveryAction::AcceptPartial, RecoveryAction::SkipOptional] {
        let class = FailureClass::classify(WorkerStatus::Failed, action);
        assert_eq!(class, FailureClass::Handled, "{action} must be Handled");
        assert!(!class.cancels_siblings());
    }
    assert!(FailureClass::Fatal.cancels_siblings());
    assert!(FailureClass::Fatal.is_root_cause());
}

#[test]
fn silence_and_cancellation_are_consequences_not_causes() {
    for status in [WorkerStatus::Unknown, WorkerStatus::Cancelled] {
        let class = FailureClass::classify(status, RecoveryAction::FailParent);
        assert_eq!(
            class,
            FailureClass::Collateral,
            "{status} is a consequence whatever action is attached"
        );
        assert!(!class.cancels_siblings());
        assert!(!class.is_root_cause());
    }
    // A success claim is handled by definition: nothing about it invalidates a
    // sibling, which is the point of the class being orthogonal to the status.
    assert_eq!(
        FailureClass::classify(WorkerStatus::Succeeded, RecoveryAction::AcceptPartial),
        FailureClass::Handled
    );
    assert_eq!(
        FailureClass::classify(WorkerStatus::Partial, RecoveryAction::AcceptPartial),
        FailureClass::Handled
    );
}

#[test]
fn the_rank_order_is_fatal_signal_handled_collateral() {
    let ranked = [
        FailureClass::Fatal,
        FailureClass::Signal,
        FailureClass::Handled,
        FailureClass::Collateral,
    ];
    for pair in ranked.windows(2) {
        assert!(
            pair[0].rank() < pair[1].rank(),
            "{:?} must outrank {:?}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn a_cancelled_sibling_is_never_the_root_cause() {
    // The shape the brief is about: one child dies for real, and a sibling is
    // cancelled because of it. Reporting the sibling would send the operator to
    // a child that was working.
    let records = vec![
        record(
            0,
            "tsk_real",
            WorkerStatus::Failed,
            RecoveryAction::FailParent,
        ),
        record(
            1,
            "tsk_victim",
            WorkerStatus::Cancelled,
            RecoveryAction::SkipOptional,
        ),
    ];
    let arbitration = arbitrate(&records, &empty_aggregation());
    let root = arbitration.root_cause().expect("the real failure is fatal");
    assert_eq!(root.task_id, task("tsk_real"));
    assert_eq!(root.index, 0);
    assert!(arbitration
        .ordered()
        .iter()
        .all(|entry| entry.class != FailureClass::Collateral || entry.index >= 1));
}

#[test]
fn ties_break_on_the_stable_key_not_on_completion_order() {
    // Two fatals, submitted in the opposite order from the roster. The report
    // must be identical, because "which child finished first" is a property of
    // the machine's load and not of the graph.
    let first = arbitrate(
        &[
            record(0, "tsk_b", WorkerStatus::Failed, RecoveryAction::FailParent),
            record(1, "tsk_a", WorkerStatus::Failed, RecoveryAction::FailParent),
        ],
        &empty_aggregation(),
    );
    let second = arbitrate(
        &[
            record(1, "tsk_a", WorkerStatus::Failed, RecoveryAction::FailParent),
            record(0, "tsk_b", WorkerStatus::Failed, RecoveryAction::FailParent),
        ],
        &empty_aggregation(),
    );
    assert_eq!(first.report(), second.report());
    assert_eq!(
        first.root_cause().map(|entry| entry.index),
        Some(0),
        "the roster position is the key, not the arrival order"
    );
    assert_eq!(first, second);
}

#[test]
fn an_unexplained_failure_escalates_instead_of_being_attributed() {
    // Nothing is fatal. The join must not pick the loudest casualty and call it
    // the cause.
    let records = vec![record(
        0,
        "tsk_a",
        WorkerStatus::Unknown,
        RecoveryAction::Replace,
    )];
    let arbitration = arbitrate(&records, &empty_aggregation());
    assert!(arbitration.root_cause().is_none());
    assert!(
        arbitration.requires_escalation(),
        "a silent required child with no fatal sibling is a human's problem"
    );
}

#[test]
fn a_handled_fan_out_does_not_escalate() {
    let records = vec![
        record(
            0,
            "tsk_a",
            WorkerStatus::Succeeded,
            RecoveryAction::AcceptPartial,
        ),
        record(
            1,
            "tsk_b",
            WorkerStatus::Partial,
            RecoveryAction::AcceptPartial,
        ),
    ];
    let arbitration = arbitrate(&records, &empty_aggregation());
    assert!(arbitration.root_cause().is_none());
    assert!(!arbitration.requires_escalation());
}

/// A child that claims success without producing a required output breaks its
/// own claim. That is a `Fatal` even though the status it reported was not a
/// failure at all — which is the case a status-only classifier would miss.
#[test]
fn a_broken_claim_is_fatal_even_though_the_status_was_success() {
    let records = vec![record(
        0,
        "tsk_a",
        WorkerStatus::Succeeded,
        RecoveryAction::AcceptPartial,
    )];
    let aggregation = Aggregation::fold(
        task("tsk_parent"),
        &[(task("tsk_a"), true, false, vec!["out_a".to_string()])],
        &records,
    );
    assert_eq!(aggregation.missing_required().len(), 1);
    let arbitration = arbitrate(&records, &aggregation);
    let root = arbitration.root_cause().expect("a broken claim is fatal");
    assert_eq!(root.class, FailureClass::Fatal);
    assert_eq!(root.status, WorkerStatus::Succeeded);
}

#[test]
fn a_gap_on_a_child_that_already_failed_is_not_a_second_failure() {
    let records = vec![record(
        0,
        "tsk_a",
        WorkerStatus::Failed,
        RecoveryAction::FailParent,
    )];
    let aggregation = Aggregation::fold(
        task("tsk_parent"),
        &[(task("tsk_a"), true, false, vec!["out_a".to_string()])],
        &records,
    );
    assert_eq!(aggregation.missing_required().len(), 1);
    let arbitration = arbitrate(&records, &aggregation);
    assert_eq!(
        arbitration.ordered().len(),
        1,
        "one child, one failure: the gap is that child's own failure, not a new one"
    );
}

#[test]
fn a_voided_child_grounds_nothing_and_counts_for_nothing() {
    let outputs = vec![WorkerOutput {
        name: "out_a".to_string(),
        artifact_id: wind_kernel::ArtifactId::new("art_a").unwrap(),
        kind: "patch".to_string(),
        content_hash: "sha_a".to_string(),
        bytes: 42,
    }];
    let live = ChildRecord::from_result(
        0,
        &WorkerResult {
            assignment_id: AssignmentId::new("asn_a"),
            task_id: task("tsk_a"),
            attempt_id: TaskAttemptId::new("tatt_a").unwrap(),
            generation: 1,
            status: WorkerStatus::Succeeded,
            artifacts: outputs,
            evidence: Vec::new(),
        },
        RecoveryAction::AcceptPartial,
        "reported",
        0,
    );
    let roster = [(task("tsk_a"), true, false, vec!["out_a".to_string()])];
    let before = Aggregation::fold(task("tsk_parent"), &roster, std::slice::from_ref(&live));
    assert_eq!(before.artifact_count(), 1);
    assert!(before.missing_required().is_empty());

    let mut killed = live.clone();
    killed.kill(KillReason::RunTimeout { limit_ms: 10 });
    let after = Aggregation::fold(task("tsk_parent"), &roster, &[killed]);
    assert_eq!(
        after.artifact_count(),
        0,
        "a voided child contributes nothing"
    );
    assert_eq!(after.artifact_bytes(), 0);
    assert_eq!(after.voided(), &[task("tsk_a")]);
    assert_eq!(
        after.missing_required().len(),
        1,
        "and a required child that contributed nothing is a gap"
    );
}

#[test]
fn a_failure_record_prints_its_own_key() {
    let entry = FailureRecord {
        task_id: task("tsk_a"),
        index: 2,
        class: FailureClass::Fatal,
        status: WorkerStatus::Failed,
        action: RecoveryAction::FailParent,
        note: "the migration was never written".to_string(),
    };
    assert_eq!(
        entry.to_string(),
        "[2] tsk_a (FATAL): the migration was never written"
    );
}
