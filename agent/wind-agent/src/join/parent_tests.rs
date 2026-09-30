//! Parent-machine tests, crate-internal.
//!
//! The ten milestone scenarios live in
//! `runtime/wind-runtime/tests/delegation_parent_join.rs`, where they run
//! through the public surface across the crate boundary. What is here is what
//! only this crate can see: the phase machine's legality against the real
//! transition table, the join's refusal to be walked around the verifier, and
//! the fact that two joins can share one scheduler because neither of them owns
//! it.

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
    let (mut scheduler, mut join) = joined(
        running_parent(
            graph("tsk_parent", &["tsk_a", "tsk_b", "tsk_c"]),
            "tsk_parent",
            0,
        ),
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
    let JoinStep::Spawn(_) = join.spawn(&mut scheduler, 0).unwrap() else {
        panic!("the first call must dispatch");
    };
    for (child, output) in [("tsk_a", "out_a"), ("tsk_b", "out_b"), ("tsk_c", "out_c")] {
        let assignment = issued(&scheduler, &join, child);
        let step = join
            .submit(
                &mut scheduler,
                &succeeded(&assignment, vec![artifact(output, 10)]),
                10,
            )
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
        &scheduler,
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    )
    .expect_err("a pending parent is not joining");
    assert_eq!(
        error,
        JoinError::NotInPhase {
            want: JoinPhase::Spawning,
            got: JoinPhase::Finished,
        }
    );
}

/// The join does not write the parent's own row. It reaches its own `Verifying`
/// phase and stops there, and the scheduler still says `RUNNING` — which is why
/// the parent's own worker result, and not the join, is what moves it.
#[test]
fn the_join_does_not_write_the_parents_own_state() {
    let (mut scheduler, mut join) = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    );
    let _ = join.spawn(&mut scheduler, 0).unwrap();
    let assignment = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &succeeded(&assignment, vec![artifact("out_a", 5)]),
            10,
        )
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("a satisfied child must reach the verifier");
    };
    assert_eq!(join.phase(), JoinPhase::Verifying);
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Running),
        "the join reached its own phase and wrote nothing: the parent's \
         RUNNING -> VERIFYING move belongs to the parent's own result"
    );

    // So `finish` is refused, by the scheduler's own gate and not by the join's.
    let error = join
        .finish(
            &mut scheduler,
            parse_verdict("answer=PASSED; reason=all good"),
            20,
        )
        .expect_err("the parent is not VERIFYING, so it may not be completed");
    assert!(matches!(error, JoinError::Scheduler(_)), "{error:?}");

    // The parent's own turn is what unblocks it, and then the same verdict works.
    report_parent(&mut scheduler, "tsk_parent", 30);
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Verifying)
    );
    assert_eq!(
        join.finish(
            &mut scheduler,
            parse_verdict("answer=PASSED; reason=all good"),
            40
        )
        .unwrap(),
        JoinStep::Completed
    );
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Completed)
    );
}

/// `finish` before the children are in is refused, and the parent is not
/// completed. This is the invariant-1 guard: the only route to `Completed`
/// requires the parent to be in `VERIFYING` in the scheduler, and the join will
/// not even take the verdict before then.
#[test]
fn a_verdict_arriving_early_is_refused_not_honoured() {
    let (mut scheduler, mut join) = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    );
    let _ = join.spawn(&mut scheduler, 0).unwrap();
    let error = join
        .finish(
            &mut scheduler,
            parse_verdict("answer=PASSED; reason=all good"),
            10,
        )
        .expect_err("the parent is not verifying yet");
    assert_eq!(
        error,
        JoinError::NotInPhase {
            want: JoinPhase::Verifying,
            got: JoinPhase::WaitingChildren,
        }
    );
    assert_ne!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Completed),
        "a refused finish must leave the parent exactly where it was"
    );
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Running)
    );
}

/// Two parents, one `Scheduler`, two joins that borrow it in turn.
///
/// The claim under test is not that both work — it is that the *second* one sees
/// the first one's writes. A join that owned its scheduler could not be in the
/// same room as a second one, and a borrow that quietly cloned the machine would
/// pass every other test in this file and still be a second machine.
#[test]
fn two_joins_borrow_the_same_scheduler_without_corrupting_each_other() {
    let mut scheduler = scheduler_for(two_parents());
    // The optional parent -> child edges put both parents at the head of the
    // topological walk, so the first two dispatches are the parents.
    for _ in 0..2 {
        let dispatched = scheduler.dispatch(0).unwrap().unwrap();
        assert!(dispatched.task_id.as_str().starts_with("tsk_"));
        assert!(!dispatched.task_id.as_str().ends_with("_a"));
    }
    let (left, mut left_join) = joined(
        scheduler,
        spec(
            "tsk_left",
            vec![required_child("tsk_left_a", &["out_left"])],
        ),
        0,
    );
    let (mut sched, mut right_join) = joined(
        left,
        spec(
            "tsk_right",
            vec![required_child("tsk_right_a", &["out_right"])],
        ),
        0,
    );

    // Interleave: each join borrows, releases, and the other borrows. A guard
    // that escaped would not compile, and a clone would leave the two views
    // disagreeing about the first join's children.
    let JoinStep::Spawn(batch) = left_join.spawn(&mut sched, 10).unwrap() else {
        panic!("the left fan-out dispatches");
    };
    let left_assignment = batch[0].clone();
    let JoinStep::Spawn(batch) = right_join.spawn(&mut sched, 20).unwrap() else {
        panic!("the right fan-out dispatches");
    };
    let right_assignment = batch[0].clone();
    assert_eq!(left_assignment.task_id, task("tsk_left_a"));
    assert_eq!(right_assignment.task_id, task("tsk_right_a"));

    let step = left_join
        .submit(
            &mut sched,
            &succeeded(&left_assignment, vec![artifact("out_left", 3)]),
            30,
        )
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("the left round is finished");
    };
    let step = right_join
        .submit(
            &mut sched,
            &succeeded(&right_assignment, vec![artifact("out_right", 4)]),
            40,
        )
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("the right round is finished too");
    };

    // One machine, one view: the right join's writes are visible to the left
    // join's read of the same scheduler, and neither roster saw the other's
    // child.
    assert_eq!(
        sched.state_of(&task("tsk_right_a")),
        Some(TaskState::Verifying)
    );
    assert_eq!(
        sched.state_of(&task("tsk_left_a")),
        Some(TaskState::Verifying)
    );
    assert_eq!(left_join.aggregation().artifact_count(), 1);
    assert_eq!(right_join.aggregation().artifact_count(), 1);
    assert_eq!(
        left_join.spec().children[0].task_id,
        task("tsk_left_a"),
        "neither roster grew the other's child"
    );
}

/// A result for a task the parent never spawned is refused before it can reach
/// the scheduler, so a stranger's result cannot land in this parent's
/// aggregation.
#[test]
fn a_stranger_result_never_reaches_the_aggregation() {
    let (mut scheduler, mut join) = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])]),
        0,
    );
    let _ = join.spawn(&mut scheduler, 0).unwrap();
    let mut alien = succeeded(
        &issued(&scheduler, &join, "tsk_a"),
        vec![artifact("out_a", 1)],
    );
    alien.task_id = task("tsk_nowhere");
    assert_eq!(
        join.submit(&mut scheduler, &alien, 10),
        Err(JoinError::NotAChild(task("tsk_nowhere")))
    );
    assert!(join.records().is_empty());
}

/// An optional producer that never exists is recorded and does not block. A
/// required one that never reports does block, which is the whole difference.
#[test]
fn an_absent_optional_producer_is_tolerated_and_a_required_one_is_not() {
    let (mut scheduler, mut join) = joined(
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
    report_parent(&mut scheduler, "tsk_parent", 1);
    let JoinStep::Spawn(batch) = join.spawn(&mut scheduler, 0).unwrap() else {
        panic!("the first call must dispatch");
    };
    assert_eq!(
        batch.len(),
        1,
        "the absent producer is not a task in the graph"
    );
    let assignment = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &succeeded(&assignment, vec![artifact("out_a", 5)]),
            10,
        )
        .unwrap();
    let JoinStep::AwaitVerification(input) = step else {
        panic!("a required child that reported and an absent optional one may verify");
    };
    assert_eq!(
        input.aggregation().absent_optional(),
        &[task("tsk_optional")]
    );
    assert!(input.aggregation().missing_required().is_empty());
}

/// The idle clock and the run clock are different failures, and the join says
/// which one fired.
#[test]
fn a_child_that_answers_reports_while_another_still_stall_does() {
    let (mut scheduler, mut join) = joined(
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
    let _ = join.spawn(&mut scheduler, 0).unwrap();
    // tsk_a reports; the clock resets and tsk_b is still inside its run budget,
    // so the join keeps waiting rather than killing the sibling that answered.
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &succeeded(&a, vec![artifact("out_a", 5)]),
            900,
        )
        .unwrap();
    assert_eq!(step, JoinStep::Waiting);
    let step = join.tick(&mut scheduler, 1_800).unwrap();
    assert_eq!(step, JoinStep::Waiting);
    let step = join.tick(&mut scheduler, 10_100).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!(
            "the stalled child is a collateral casualty with no fatal sibling: \
                it must escalate, not be attributed to the sibling that answered"
        );
    };
    assert!(reason.contains("tsk_b"), "{reason}");
    assert!(reason.contains("RUN_TIMEOUT"), "{reason}");
}

/// A child killed on a timeout is `Unknown`, never `Failed`, its contributions
/// are voided, and — because nothing is fatal and nothing can be named the
/// cause — the parent escalates rather than guessing.
#[test]
fn a_timeout_is_unknown_and_voids_what_the_child_had() {
    let (mut scheduler, mut join) = joined(
        running_parent(graph("tsk_parent", &["tsk_a"]), "tsk_parent", 0),
        spec("tsk_parent", vec![required_child("tsk_a", &["out_a"])])
            .with_timeouts(JoinTimeouts::new(Some(500), None)),
        0,
    );
    let _ = join.spawn(&mut scheduler, 0).unwrap();
    let step = join.tick(&mut scheduler, 500).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!(
            "a required child that went silent must escalate, not be reported as a \
                failure it never claimed"
        );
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
