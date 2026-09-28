//! Verifier-input tests, crate-internal.
//!
//! The cross-crate version of this file is
//! `runtime/wind-runtime/tests/delegation_parent_join.rs`; what is here is the
//! grounding rule on its own, because it is the highest-value claim in the
//! milestone and it deserves a test that cannot be diluted by setup noise.

use super::*;
use crate::join::arbitration::arbitrate;
use crate::join::record::ChildRecord;
use crate::tasks::contract::{
    AssignmentId, EvidenceRef, OutputContract, RecoveryAction, WorkerOutput, WorkerResult,
    WorkerStatus,
};
use wind_kernel::{ArtifactId, TaskAttemptId, TaskId};

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

fn output(name: &str) -> WorkerOutput {
    WorkerOutput {
        name: name.to_string(),
        artifact_id: ArtifactId::new(format!("art_{name}")).unwrap(),
        kind: "patch".to_string(),
        content_hash: format!("sha_{name}"),
        bytes: 10,
    }
}

fn child(id: &str, artifacts: Vec<WorkerOutput>, evidence: Vec<EvidenceRef>) -> ChildRecord {
    ChildRecord::from_result(
        0,
        &WorkerResult {
            assignment_id: AssignmentId::new(format!("asn_{id}")),
            task_id: task(id),
            attempt_id: TaskAttemptId::new(format!("tatt_{id}")).unwrap(),
            generation: 1,
            status: WorkerStatus::Succeeded,
            artifacts,
            evidence,
        },
        RecoveryAction::AcceptPartial,
        "reported",
        0,
    )
}

fn aggregation(records: &[ChildRecord], claims: Vec<Claim>) -> Aggregation {
    let contracts = vec![OutputContract {
        name: "out_a".to_string(),
        kind: "patch".to_string(),
        required: true,
    }];
    let roster: Vec<(TaskId, bool, bool, Vec<String>)> = records
        .iter()
        .map(|record| {
            (
                record.task_id().clone(),
                true,
                false,
                contracts.iter().map(|c| c.name.clone()).collect(),
            )
        })
        .collect();
    let folded = Aggregation::fold(task("tsk_parent"), &roster, records);
    // Exercised so the contract gate is proven to be live in this fixture too.
    let _ = arbitrate(records, &folded);
    folded.with_claims(claims)
}

/// The mechanism-1 case, at the unit level: a claim the parent asserts and no
/// child ever produced is *reported*, not merely missing. A verifier reading
/// only the synthesis would see a coherent document and pass it.
#[test]
fn a_claim_the_children_never_produced_is_visible_to_the_verifier() {
    let records = vec![child("tsk_a", vec![output("out_a")], Vec::new())];
    let claim = Claim::invented("the migration is safe to ship", "audit.md");
    let input = VerifierInput::build(
        task("tsk_parent"),
        &records,
        &aggregation(&records, vec![claim.clone()]),
    );

    let ungrounded = input.ungrounded_claims();
    assert_eq!(ungrounded.len(), 1, "the invented claim must be reported");
    assert_eq!(ungrounded[0].text, "the migration is safe to ship");
    assert!(ungrounded[0].asserted_by.is_none());
    assert!(!input.grounding(&claim).is_grounded());
}

#[test]
fn a_claim_a_child_actually_produced_is_grounded() {
    let records = vec![child("tsk_a", vec![output("out_a")], Vec::new())];
    let claim = Claim::from_child("out_a was produced", "out_a", task("tsk_a"));
    let input = VerifierInput::build(
        task("tsk_parent"),
        &records,
        &aggregation(&records, vec![claim.clone()]),
    );
    assert!(input.ungrounded_claims().is_empty());
    let ClaimGrounding::Raw { artifacts, .. } = input.grounding(&claim) else {
        panic!("out_a is in the child's own artifact list");
    };
    assert_eq!(artifacts, vec!["out_a:art_out_a".to_string()]);
}

#[test]
fn evidence_grounds_a_claim_too() {
    let records = vec![child(
        "tsk_a",
        vec![output("out_a")],
        vec![EvidenceRef {
            kind: "test_run".to_string(),
            reference: "cargo test".to_string(),
        }],
    )];
    let claim = Claim::from_child("the suite ran", "cargo test", task("tsk_a"));
    let input = VerifierInput::build(
        task("tsk_parent"),
        &records,
        &aggregation(&records, vec![claim]),
    );
    let ClaimGrounding::Raw { evidence, .. } =
        input.grounding(&Claim::from_child("", "cargo test", task("tsk_a")))
    else {
        panic!("evidence references ground claims too");
    };
    assert_eq!(evidence, vec!["test_run:cargo test".to_string()]);
}

/// Voiding must reach the verifier as well, or "the work was discarded" is only
/// true for the parent and the verifier still sees it as available evidence.
#[test]
fn a_voided_child_is_still_visible_but_grounds_nothing() {
    let mut records = vec![child("tsk_a", vec![output("out_a")], Vec::new())];
    let claim = Claim::from_child("out_a was produced", "out_a", task("tsk_a"));
    let before = VerifierInput::build(
        task("tsk_parent"),
        &records,
        &aggregation(&records, vec![claim.clone()]),
    );
    assert!(before.grounding(&claim).is_grounded());

    records[0].kill(KillReason::IdleTimeout { limit_ms: 5 });
    let after = VerifierInput::build(
        task("tsk_parent"),
        &records,
        &aggregation(&records, vec![claim.clone()]),
    );
    assert_eq!(
        after.raw_children().len(),
        1,
        "the verifier must still see what was discarded"
    );
    assert_eq!(after.raw_children()[0].artifacts().len(), 1);
    assert!(
        !after.grounding(&claim).is_grounded(),
        "output the join threw away cannot support a claim"
    );
    assert_eq!(after.ungrounded_claims().len(), 1);
}

/// The parent must not be able to shrink the raw half. `build` takes a slice of
/// records and clones it; there is no constructor that takes an aggregation, so
/// "verify the report" without the children's output does not compile.
#[test]
fn the_raw_half_cannot_be_dropped() {
    let records = vec![child("tsk_a", vec![output("out_a")], Vec::new())];
    let folded = aggregation(&records, Vec::new());
    let input = VerifierInput::build(task("tsk_parent"), &records, &folded);
    assert_eq!(input.raw_children().len(), 1);
    assert_eq!(input.parent(), &task("tsk_parent"));
    // The input owns its own copy, so a caller mutating its own slice afterwards
    // cannot reach in and edit what the verifier reads.
    let mut owned = records.clone();
    let snapshot = VerifierInput::build(task("tsk_parent"), &owned, &folded);
    owned.clear();
    assert_eq!(snapshot.raw_children().len(), 1);
}
