//! Parent-machine tests, crate-internal.
//!
//! The ten milestone scenarios live in
//! `runtime/wind-runtime/tests/delegation_parent_join.rs`, where they run
//! through the public surface across the crate boundary. What is here is what
//! only this crate can see: the phase machine's legality against the real
//! transition table, and the join's refusal to be walked around the verifier.

use super::*;
use crate::join::harness::*;
use crate::join::{parse_verdict, FailureClass, JoinPhase, JoinStep, JoinTimeouts, ParentJoin};
use crate::tasks::contract::WorkerStatus;

#[test]
fn every_phase_move_is_legal_in_the_real_table() {
    let moves = [
        (JoinPhase::Spawning, JoinPhase::WaitingChildren),
        (JoinPhase::WaitingChildren, JoinPhase::Verifying),
        (JoinPhase::Verifying, JoinPhase::Finished),
    ];
    for (from, to) in moves {
        assert!(
            from.may_advance_to(to),
            "{from:?} -> {to:?} is not in the real transition table"
        );
    }
    // The table itself is permissive on purpose — `Running -> Completed` exists
    // so a leaf task can finish from its own verification — which is exactly
    // why `may_advance_to` is not the guard. The guard is `Scheduler::verify`,
    // which refuses any state other than `Verifying`, and `finish`, which
    // refuses any phase other than `Verifying`. Both are asserted below and in
    // the cross-crate suite; a permissive table is not a licence to use it.
}

/// A parent with three successful children reaches `AwaitVerification` and stays
/// there until the verifier says so. Nothing in the join completes it.
#[test]
fn every_child_succeeded_is_still_not_completion() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a", "tsk_b", "tsk_c"]), "tsk_parent", 0),
        spec(
            "tsk_parent",
            vec![
                required_child("tsk_a", &["out_a"]),
                required_child("tsk_b", &["out_b"]),
                required_child("tsk_c", &["out_c"]),
            ],
        ),
        0,
    );
    let JoinStep::Spawn(_) = join.spawn(0).unwrap() else {
        panic!("the first call must dispatch");
    };
    for (child, output) in [
        ("tsk_a", "out_a"),
        ("tsk_b", "out_b"),
        ("tsk_c", "out_c"),
    ] {
        let step = join
            .submit(&succeeded(&join, child, vec![artifact(output, 10)]), 10)
            .unwrap();
        if let JoinStep::AwaitVerification(input) = &step {
            assert_eq!(join.phase(), JoinPhase::Verifying);
            assert_eq!(input.raw_children().len(), 3);
            assert_eq!(input.aggregation().artifact_count(), 3);
            return;
        }
    }
    panic!("three satisfied children must reach the verifier");
}

/// The parent is in `RUNNING` in the scheduler when the join starts, and the
/// join refuses to take over a task in any other state. Without this a join
/// could be pointed at a task the scheduler had already retired.
#[test]
fn a_join_only_attach_to_a_running_parent() {
    let scheduler = scheduler_for(graph("tsk_parent", &["tsk_a"]));
    // Nothing dispatched: the parent is still `PENDING`.
    let error = ParentJoin::new(
        scheduler,
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    )
    .expect_err("a pending parent is not joining");
    assert_eq!(error, JoinError::NotInPhase {
        want: JoinPhase::Spawning,
        got: JoinPhase::Finished,
    });
}

/// `finish` before the children are in is refused, and the parent is not
/// completed. This is the invariant-1 guard: the only route to `Completed`
/// requires the parent to be in `VERIFYING` in the scheduler, and the join will
/// not even take the verdict before then.
#[test]
fn a_verdict_arriving_early_is_refused_not_honoured() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    );
    let _ = join.spawn(0).unwrap();
    let error = join
        .finish(parse_verdict("answer=PASSED; reason=all good"), 10)
        .expect_err("the parent is not verifying yet");
    assert_eq!(
        error,
        JoinError::NotInPhase {
            want: JoinPhase::Verifying,
            got: JoinPhase::WaitingChildren,
        }
    );
    assert_ne!(
        join.scheduler().state_of(&task("tsk_parent")),
        Some(TaskState::Completed),
        "a refused finish must leave the parent exactly where it was"
    );
    assert_eq!(join.scheduler().state_of(&task("tsk_parent")), Some(TaskState::Running));
}

/// A result for a task the parent never spawned is refused before it can reach
/// the scheduler, so a stranger's result cannot land in this parent's
/// aggregation.
#[test]
fn a_stranger_result_never_reaches_the_aggregation() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    );
    let _ = join.spawn(0).unwrap();
    let stranger = report(
        &join,
        "tsk_a",
        WorkerStatus::Succeeded,
        vec![artifact("out_a", 1)],
        Vec::new(),
    );
    let mut alien = stranger.clone();
    alien.task_id = task("tsk_nowhere");
    assert_eq!(join.submit(&alien, 10), Err(JoinError::NotAChild(task("tsk_nowhere"))));
    assert!(join.records().is_empty());
}

/// An optional producer that never exists is recorded and does not block. A
/// required one that never reports does block, which is the whole difference.
#[test]
fn an_absent_optional_producer_is_tolerated_and_a_required_one_is_not() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec(
            "tsk_parent",
            vec![
                required_child("tsk_a", &["out_a"]),
                optional_child("tsk_optional").absent(),
            ],
        ),
        0,
    );
    let JoinStep::Spawn(batch) = join.spawn(0).unwrap() else {
        panic!("the first call must dispatch");
    };
    assert_eq!(batch.len(), 1, "the absent producer is not a task in the graph");
    let step = join
        .submit(&succeeded(&join, "tsk_a", vec![artifact("out_a", 5)]), 10)
        .unwrap();
    let JoinStep::AwaitVerification(input) = step else {
        panic!("a required child that reported and an absent optional one may verify");
    };
    assert_eq!(input.aggregation().absent_optional(), &[task("tsk_optional")]);
    assert!(input.aggregation().missing_required().is_empty());
}

/// The idle clock and the run clock are different failures, and the join says
/// which one fired.
#[test]
fn a_child_that_answers_reports_while_another_still_stall_does() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a", "tsk_b"]), "tsk_parent", 0),
        spec(
            "tsk_parent",
            vec![
                required_child("tsk_a", &["out_a"]),
                required_child("tsk_b", &["out_b"]),
            ],
        )
        .with_timeouts(JoinTimeouts::new(Some(10_000), Some(1_000))),
        0,
    );
    let _ = join.spawn(0).unwrap();
    // tsk_a reports; the clock resets and tsk_b is still inside its run budget,
    // so the join keeps waiting rather than killing the sibling that answered.
    let step = join
        .submit(&succeeded(&join, "tsk_a", vec![artifact("out_a", 5)]), 900)
        .unwrap();
    assert_eq!(step, JoinStep::Waiting);
    let step = join.tick(1_800).unwrap();
    assert_eq!(step, JoinStep::Waiting);
    let step = join.tick(10_100).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!("the stalled child is a collateral casualty with no fatal sibling: \
                it must escalate, not be attributed to the sibling that answered");
    };
    assert!(reason.contains("tsk_b"), "{reason}");
    assert!(reason.contains("RUN_TIMEOUT"), "{reason}");
}

/// A child killed on a timeout is `Unknown`, never `Failed`, its contributions
/// are voided, and — because nothing is fatal and nothing can be named the
/// cause — the parent escalates rather than guessing.
#[test]
fn a_timeout_is_unknown_and_voids_what_the_child_had() {
    let mut join = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])])
            .with_timeouts(JoinTimeouts::new(Some(500), None)),
        0,
    );
    let _ = join.spawn(0).unwrap();
    let step = join.tick(500).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!("a required child that went silent must escalate, not be reported as a \
                failure it never claimed");
    };
    assert!(reason.contains("tsk_a"), "{reason}");
    let record = join
        .records()
        .iter()
        .find(|record| record.task_id() == &task("tsk_a"))
        .expect("the killed child keeps a record");
    assert_eq!(
        record.status(),
        WorkerStatus::Unknown,
        "a child that stopped answering did not report a failure"
    );
    assert!(!record.contributed());
    assert!(record.killed().is_some());
    assert_eq!(record.class(), FailureClass::Collateral);
    let aggregation = join.aggregation();
    assert_eq!(aggregation.artifact_count(), 0);
    assert_eq!(aggregation.voided(), &[task("tsk_a")]);
    assert_eq!(
        aggregation.missing_required().len(),
        1,
        "`Unknown` does not satisfy a required contract"
    );
}
