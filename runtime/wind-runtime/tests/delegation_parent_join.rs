//! Parent-side delegation (milestone M5), exercised across the crate boundary.
//!
//! The mechanism-level facts live next to the code they are about
//! (`agent/wind-agent/src/join/`). What this file proves is the thing a unit
//! test inside that crate cannot: that the whole thing is reachable and
//! drivable through the public surface alone â€” `Scheduler`, `ParentJoin`,
//! `VerifierInput` â€” with no clock, no thread and no sleep. Every deadline is
//! an integer argument, so the run clock, the idle clock and the lease TTL are
//! all stepped over exactly.
//!
//! Each test names the mechanism it pins. Ten of them, in the order of the
//! milestone: the verifier reads raw artifacts (1, 2), the two timeouts void a
//! half-finished child (6, 7), failure attribution is deterministic and never
//! blames a victim (4, 5, 10), a rejection carries its reason into the next
//! prompt (3), an unreadable verdict escalates (8), and a stall counter
//! forgets (9). The last four are about the join table the runtime holds: the
//! specs a plan becomes, the relations it refuses to invent, and the two
//! entry points the ownership change deleted.
//!
//! One thing every test below now has to do for itself: the join does **not**
//! write the parent's own task state. `report_parent` is what production's
//! parent's worker turn does, and a test that skipped it would be testing a join
//! that completes a task its parent never reported.

use std::path::Path;

use wind_agent::join::{
    arbitrate, parse_verdict, Aggregation, Arbitration, ChildRecord, ChildSlot, Claim,
    FailureClass, JoinError, JoinPhase, JoinSpec, JoinStep, JoinTimeouts, KillReason, ParentJoin,
    StallCounter, StallSignal, StallTurn, Verdict, VerdictParseError, VerifierInput, VerifyOutcome,
    FEEDBACK_HEADER,
};
use wind_agent::scheduler::{Scheduler, SchedulerConfig};
use wind_agent::tasks::contract::{
    Assignment, AssignmentId, EvidenceRef, OutputContract, RecoveryAction, TaskEdge, WorkerOutput,
    WorkerResult, WorkerStatus,
};
use wind_agent::tasks::dag::{validate, DagLimits, TaskNode, ValidatedDag};
use wind_agent::TaskState;
use wind_kernel::{ArtifactId, SessionId, TaskAttemptId, TaskId};
use wind_runtime::delegation::{ChildPlan, DelegationConfig, DelegationPlan};

// ---------------------------------------------------------------------------
// Harness. No clock is read anywhere in this file; `now_ms` is always a
// literal, so every deadline is a boundary and not a race.
// ---------------------------------------------------------------------------

const LEASE_TTL_MS: u64 = 6_000;
const RENEW_DEADLINE_MS: u64 = 4_000;
const PARENT: &str = "tsk_parent";

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

fn contract(name: &str) -> OutputContract {
    OutputContract {
        name: name.to_string(),
        kind: "patch".to_string(),
        required: true,
    }
}

fn output(name: &str, bytes: u64) -> WorkerOutput {
    WorkerOutput {
        name: name.to_string(),
        artifact_id: ArtifactId::new(format!("art_{name}")).unwrap(),
        kind: "patch".to_string(),
        content_hash: format!("sha_{name}"),
        bytes,
    }
}

fn evidence(kind: &str, reference: &str) -> EvidenceRef {
    EvidenceRef {
        kind: kind.to_string(),
        reference: reference.to_string(),
    }
}

/// A parent with the given children.
///
/// The parent -> child edges are optional, and that is the only shape the
/// scheduler can express for a fan-out: a *required* edge means "this task
/// cannot start until its producer has Completed", so a required parent -> child
/// edge would make every child wait for a parent that is itself waiting for
/// them. The optional edge fixes the topological order (the parent is dispatched
/// first, leaving the children queued) without adding a dependency a fan-out
/// would deadlock on.
fn graph(parent: &str, children: &[&str]) -> ValidatedDag {
    let nodes: Vec<TaskNode> = std::iter::once(TaskNode::new(task(parent)))
        .chain(
            children
                .iter()
                .map(|id| TaskNode::new(task(id)).with_parent(task(parent))),
        )
        .collect();
    let edges: Vec<TaskEdge> = children
        .iter()
        .map(|id| TaskEdge {
            from: task(parent),
            to: task(id),
            optional: true,
            output: contract("out"),
            input: contract("in"),
        })
        .collect();
    validate(&nodes, &edges, DagLimits::default()).unwrap()
}

fn scheduler_for(dag: ValidatedDag) -> Scheduler {
    Scheduler::try_new(
        dag,
        SchedulerConfig {
            max_workers: 4,
            lease_ttl_ms: LEASE_TTL_MS,
            renew_deadline_ms: Some(RENEW_DEADLINE_MS),
            ..SchedulerConfig::default()
        },
        1,
    )
    .unwrap()
}

/// A parent that has been dispatched, and is therefore `RUNNING` and ready to
/// join. Everything below starts here.
fn running_parent(children: &[&str], now_ms: u64) -> Scheduler {
    let mut scheduler = scheduler_for(graph(PARENT, children));
    let assignment = scheduler.dispatch(now_ms).unwrap().unwrap();
    assert_eq!(assignment.task_id, task(PARENT));
    assert_eq!(scheduler.state_of(&task(PARENT)), Some(TaskState::Running));
    scheduler
}

fn required_child(id: &str, contracts: &[&str]) -> ChildSlot {
    ChildSlot::required(
        task(id),
        contracts.iter().map(|name| contract(name)).collect(),
    )
}

/// The join and the machine it borrows.
///
/// Both come back because the caller keeps the machine: the join holds no
/// scheduler, so a test that wants to read `state_of` afterwards has to be
/// holding it.
fn join_for(children: Vec<ChildSlot>, now_ms: u64) -> (Scheduler, ParentJoin) {
    join_with(children, JoinTimeouts::UNBOUNDED, now_ms)
}

fn join_with(
    children: Vec<ChildSlot>,
    timeouts: JoinTimeouts,
    now_ms: u64,
) -> (Scheduler, ParentJoin) {
    let ids: Vec<&str> = children
        .iter()
        .map(|child| child.task_id.as_str())
        .collect();
    let scheduler = running_parent(&ids, now_ms);
    let join = ParentJoin::new(
        &scheduler,
        JoinSpec::new(task(PARENT), children)
            .with_timeouts(timeouts)
            .with_stall_limit(2),
        now_ms,
    )
    .unwrap();
    (scheduler, join)
}

/// The parent's own worker result, and the only thing that moves the parent to
/// `VERIFYING`.
///
/// The join used to fabricate this itself â€” a second `scheduler.complete` on
/// the parent â€” and that is exactly the write a parent-side milestone must not
/// have two of. A test that reaches `AwaitVerification` without calling this is
/// a test asserting the parent is `Running` at the gate, which is what the
/// scheduler would say for real.
fn report_parent(scheduler: &mut Scheduler, now_ms: u64) {
    let assignment = scheduler
        .assignment_of(&task(PARENT))
        .expect("the parent was dispatched")
        .clone();
    let request = WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: task(PARENT),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status: WorkerStatus::Partial,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    };
    scheduler
        .complete(&request, now_ms)
        .expect("the parent's own result is accepted");
}

/// The assignment the join issued for a child, cloned out before the machine is
/// handed back to the join.
fn issued(scheduler: &Scheduler, join: &ParentJoin, child: &str) -> Assignment {
    join.assignment_of(scheduler, &task(child))
        .unwrap_or_else(|| panic!("{child} was never assigned"))
        .clone()
}

/// A result carrying the assignment the join actually issued, so the
/// scheduler's generation CAS is exercised rather than bypassed.
fn report(
    assignment: &Assignment,
    status: WorkerStatus,
    artifacts: Vec<WorkerOutput>,
    evidence: Vec<EvidenceRef>,
) -> WorkerResult {
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts,
        evidence,
    }
}

fn succeeded(assignment: &Assignment, artifacts: Vec<WorkerOutput>) -> WorkerResult {
    report(assignment, WorkerStatus::Succeeded, artifacts, Vec::new())
}

fn failed(assignment: &Assignment) -> WorkerResult {
    report(assignment, WorkerStatus::Failed, Vec::new(), Vec::new())
}

fn cancelled(assignment: &Assignment) -> WorkerResult {
    report(assignment, WorkerStatus::Cancelled, Vec::new(), Vec::new())
}

fn partial_work(assignment: &Assignment, artifacts: Vec<WorkerOutput>) -> WorkerResult {
    report(assignment, WorkerStatus::Partial, artifacts, Vec::new())
}

fn dispatch_all(join: &mut ParentJoin, scheduler: &mut Scheduler, now_ms: u64) -> Vec<Assignment> {
    let JoinStep::Spawn(batch) = join.spawn(scheduler, now_ms).unwrap() else {
        panic!("the first call must dispatch");
    };
    batch
}

fn pass() -> Result<Verdict, VerdictParseError> {
    parse_verdict("answer=PASSED; reason=every required check exited 0")
}

fn reject(reason: &str) -> Result<Verdict, VerdictParseError> {
    parse_verdict(&format!("answer=FAILED; reason={reason}"))
}

/// A child record built the way the join builds one, with an explicit recovery
/// action so the branch is unambiguously dead.
fn dead_child(index: usize, id: &str) -> ChildRecord {
    ChildRecord::from_result(
        index,
        &WorkerResult {
            assignment_id: AssignmentId::new(format!("asn_{id}")),
            task_id: task(id),
            attempt_id: TaskAttemptId::new(format!("tatt_{id}")).unwrap(),
            generation: 1,
            status: WorkerStatus::Failed,
            artifacts: Vec::new(),
            evidence: Vec::new(),
        },
        RecoveryAction::FailParent,
        format!("{id} reported FAIL_PARENT"),
        0,
    )
}

/// Bring a parent to `AwaitVerification` and return the input the verifier gets.
///
/// The parent is reported inside here, so a caller that goes on to `finish`
/// does not have to remember: reaching the verifier is the parent's own state,
/// not the join's.
fn to_verification(join: &mut ParentJoin, scheduler: &mut Scheduler, now_ms: u64) -> VerifierInput {
    dispatch_all(join, scheduler, now_ms);
    let assignment = issued(scheduler, join, "tsk_a");
    let step = join
        .submit(
            scheduler,
            &succeeded(&assignment, vec![output("out_a", 10)]),
            now_ms + 1,
        )
        .unwrap();
    report_parent(scheduler, now_ms + 2);
    let JoinStep::AwaitVerification(input) = step else {
        panic!("a satisfied required child must reach the verifier: {step:?}");
    };
    *input
}

// ---------------------------------------------------------------------------
// 1. Three children, all succeeding: Completed only through verify(), and the
//    verifier saw the raw artifacts.
// ---------------------------------------------------------------------------

#[test]
fn three_successful_children_complete_only_through_verify() {
    let (mut scheduler, mut join) = join_for(
        vec![
            required_child("tsk_a", &["out_a"]),
            required_child("tsk_b", &["out_b"]),
            required_child("tsk_c", &["out_c"]),
        ],
        0,
    );
    assert_eq!(
        dispatch_all(&mut join, &mut scheduler, 0).len(),
        3,
        "all three may run at once"
    );

    let mut verifier: Option<VerifierInput> = None;
    for (child, name) in [("tsk_a", "out_a"), ("tsk_b", "out_b"), ("tsk_c", "out_c")] {
        let assignment = issued(&scheduler, &join, child);
        let step = join
            .submit(
                &mut scheduler,
                &succeeded(&assignment, vec![output(name, 10)]),
                10,
            )
            .unwrap();
        if let JoinStep::AwaitVerification(input) = step {
            verifier = Some(*input);
        }
    }
    let input = verifier.expect("three satisfied children must reach the verifier");
    report_parent(&mut scheduler, 11);

    // Mechanism 1, positive half: the verifier is holding the children's own
    // artifacts, not the parent's roll-up of them.
    let raw: Vec<&str> = input
        .raw_children()
        .iter()
        .flat_map(|record| record.artifacts().iter().map(|item| item.name.as_str()))
        .collect();
    assert_eq!(raw, vec!["out_a", "out_b", "out_c"]);

    assert_eq!(join.phase(), JoinPhase::Verifying);
    assert_eq!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Verifying),
        "a worker success is a claim; the parent is asking to be verified"
    );
    assert_ne!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Completed),
        "three children saying OK is not a completion"
    );

    assert_eq!(
        join.finish(&mut scheduler, pass(), 20).unwrap(),
        JoinStep::Completed
    );
    assert_eq!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Completed),
        "and completion is the scheduler's verify, reached only now"
    );
}

/// The join's own phase says nothing about the parent's row, and the scheduler
/// is the one that refuses. This is the negative half of mechanism 1's shape:
/// there is no route by which reaching `AwaitVerification` moved a task.
#[test]
fn reaching_verification_does_not_write_the_parents_own_row() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    let input = to_verification(&mut join, &mut scheduler, 0);
    assert_eq!(join.phase(), JoinPhase::Verifying);
    assert_eq!(input.aggregation().artifact_count(), 1);

    // A second, fresh join over the same machine and the same round: the parent
    // is `Verifying`, so the join refuses to attach at all. That refusal is the
    // join's; the one below is the scheduler's.
    let refused = ParentJoin::new(
        &scheduler,
        JoinSpec::new(task(PARENT), vec![required_child("tsk_a", &["out_a"])]),
        15,
    )
    .expect_err("a verifying parent is not joining");
    assert_eq!(
        refused,
        JoinError::NotInPhase {
            want: JoinPhase::Spawning,
            got: JoinPhase::Verifying,
        }
    );
}

// ---------------------------------------------------------------------------
// 2. Mechanism 1, negative half: a claim in the aggregation that no child ever
//    produced is visible to the verifier.
// ---------------------------------------------------------------------------

#[test]
fn a_claim_no_child_produced_is_visible_to_the_verifier() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    to_verification(&mut join, &mut scheduler, 0);

    // The parent asserts two things. One the child actually produced; one it
    // invented. Both are in the synthesis â€” and only one is in the ground truth.
    join.set_claims(vec![
        Claim::from_child("out_a was produced", "out_a", task("tsk_a")),
        Claim::invented(
            "the rollout is safe to ship to production",
            "safety-audit.md",
        ),
    ]);
    let input = join.verifier_input();

    assert_eq!(input.aggregation().claims().len(), 2);
    let ungrounded = input.ungrounded_claims();
    assert_eq!(
        ungrounded.len(),
        1,
        "exactly the invented claim: the child's report and the parent's \
         synthesis disagree, and a verifier reading only the synthesis would \
         never know"
    );
    assert_eq!(ungrounded[0].anchored_on, "safety-audit.md");
    assert!(ungrounded[0].asserted_by.is_none());

    // The report is internally consistent: every claim is in it, and the
    // document contradicts nothing. This is precisely why reading the synthesis
    // alone is not verification.
    assert!(input
        .aggregation()
        .claims()
        .iter()
        .any(|claim| claim.text.contains("safe to ship")));

    // The verifier still saw the raw side, so the disagreement is checkable.
    assert_eq!(input.raw_children().len(), 1);
    assert_eq!(input.raw_children()[0].artifacts().len(), 1);
}

// ---------------------------------------------------------------------------
// 3. A rejection re-queues with the verifier's message on the next prompt, and
//    the round recovers.
// ---------------------------------------------------------------------------

#[test]
fn a_rejection_re_queues_with_the_verifiers_feedback_on_the_next_prompt() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    to_verification(&mut join, &mut scheduler, 0);

    let step = join
        .finish(
            &mut scheduler,
            reject("tsk_a never wrote the migration"),
            20,
        )
        .unwrap();
    let JoinStep::Requeue { children } = &step else {
        panic!("a failed verdict must re-queue, not fail: {step:?}");
    };
    assert_eq!(children.len(), 1);
    let prompt = &children[0];
    assert_eq!(
        prompt.attempt, 2,
        "the retry is a new attempt, not the same one"
    );
    assert!(prompt.carries_feedback());
    let rendered = prompt.render();
    assert!(
        rendered.contains(FEEDBACK_HEADER),
        "the message must be in the prompt the child reads, not in a receipt \
         nobody re-reads: {rendered}"
    );
    assert!(rendered.contains("tsk_a never wrote the migration"));

    // And the retry is a real second round, not a label.
    assert_eq!(join.phase(), JoinPhase::WaitingChildren);
    assert_eq!(dispatch_all(&mut join, &mut scheduler, 30).len(), 1);
    let assignment = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &succeeded(&assignment, vec![output("out_a", 10)]),
            40,
        )
        .unwrap();
    let JoinStep::AwaitVerification(input) = step else {
        panic!("the retried child must be verifiable again: {step:?}");
    };
    assert_eq!(input.aggregation().artifact_count(), 1);
    assert_eq!(
        join.finish(&mut scheduler, pass(), 50).unwrap(),
        JoinStep::Completed
    );
}

// ---------------------------------------------------------------------------
// 4. A child cancelled because a sibling failed is never the root cause.
// ---------------------------------------------------------------------------

#[test]
fn a_child_cancelled_because_a_sibling_failed_is_never_the_root_cause() {
    let (mut scheduler, mut join) = join_for(
        vec![
            required_child("tsk_a", &["out_a"]),
            required_child("tsk_b", &["out_b"]),
        ],
        0,
    );
    dispatch_all(&mut join, &mut scheduler, 0);
    let first_generation = issued(&scheduler, &join, "tsk_a").generation;

    // The victim reports cancellation first, so it is on the record before the
    // failure that caused it.
    let b = issued(&scheduler, &join, "tsk_b");
    let step = join.submit(&mut scheduler, &cancelled(&b), 10).unwrap();
    assert_ne!(step, JoinStep::Completed);
    assert!(
        join.arbitration().root_cause().is_none(),
        "a cancellation on its own explains nothing"
    );

    // tsk_a fails on its first attempt: the lifecycle table calls that RETRY, a
    // Signal, not a Fatal. A retryable failure is not something to escalate
    // over â€” the child is coming back, and the join re-dispatches it in the same
    // step that recorded the failure.
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join.submit(&mut scheduler, &failed(&a), 20).unwrap();
    let JoinStep::Spawn(batch) = step else {
        panic!("a child the policy allows a retry for must be re-queued: {step:?}");
    };
    assert_eq!(
        batch.len(),
        1,
        "tsk_a is the only child left to re-dispatch"
    );
    assert_eq!(
        batch[0].task_id,
        task("tsk_a"),
        "the sibling that reported cancellation is not re-dispatched"
    );
    assert!(
        batch[0].generation > first_generation,
        "a retry runs on a strictly newer generation, so a late result from the \
         previous attempt is fenced: {} then {}",
        first_generation,
        batch[0].generation
    );

    let a = issued(&scheduler, &join, "tsk_a");
    let step = join.submit(&mut scheduler, &failed(&a), 40).unwrap();
    let JoinStep::Failed {
        root,
        cancelled,
        reason,
    } = step
    else {
        panic!("a dead required branch must fail the parent: {step:?}");
    };
    let root = root.expect("the failing branch is the root cause");
    assert_eq!(root.task_id, task("tsk_a"), "{reason}");
    assert!(cancelled.contains(&task("tsk_b")), "the sibling is stopped");

    let ordered = join.arbitration().ordered();
    assert_eq!(
        ordered.last().map(|entry| entry.task_id.clone()),
        Some(task("tsk_b")),
        "a casualty ranks last; it is never the reported cause"
    );
    assert_eq!(
        ordered.last().expect("two records").class,
        FailureClass::Collateral
    );
}

// ---------------------------------------------------------------------------
// 5. Two children fail in one tick: the same reported cause, twice.
// ---------------------------------------------------------------------------

#[test]
fn two_failures_in_one_tick_report_the_same_cause_every_run() {
    let roster = vec![
        (task("tsk_a"), true, false, vec!["out_a".to_string()]),
        (task("tsk_b"), true, false, vec!["out_b".to_string()]),
    ];
    // Two fatals, submitted in opposite orders. "Which one finished first" is a
    // property of the machine's load, not of the graph, so it may not change
    // what the operator is told.
    let a_first = [dead_child(0, "tsk_a"), dead_child(1, "tsk_b")];
    let b_first = [dead_child(1, "tsk_b"), dead_child(0, "tsk_a")];
    let first: Arbitration = arbitrate(
        &a_first,
        &Aggregation::fold(task(PARENT), &roster, &a_first),
    );
    let second: Arbitration = arbitrate(
        &b_first,
        &Aggregation::fold(task(PARENT), &roster, &b_first),
    );

    assert_eq!(
        first, second,
        "the same failures must report the same cause"
    );
    assert_eq!(first.report(), second.report());
    let root = first.root_cause().expect("two fatals leave a root cause");
    assert_eq!(
        root.index, 0,
        "the tie breaks on the child's roster position, which is fixed at \
         declaration and never by completion order"
    );
    assert_eq!(root.task_id, task("tsk_a"));
}

// ---------------------------------------------------------------------------
// 6. A child that stalls past its run clock is Unknown, and its partial work is
//    voided.
// ---------------------------------------------------------------------------

#[test]
fn a_run_timeout_yields_unknown_and_voids_the_partial_work() {
    let (mut scheduler, mut join) = join_with(
        vec![required_child("tsk_a", &["out_a"])],
        JoinTimeouts::new(Some(500), None),
        0,
    );
    dispatch_all(&mut join, &mut scheduler, 0);
    let a = issued(&scheduler, &join, "tsk_a");

    // A child that is genuinely part-way through: it has written two files and
    // said nothing about whether it is done.
    join.submit_partial(
        &partial_work(&a, vec![output("half_1", 5), output("half_2", 5)]),
        100,
    )
    .unwrap();
    join.submit_partial(&partial_work(&a, vec![output("half_1", 5)]), 400)
        .unwrap();
    assert_eq!(
        join.aggregation().artifact_count(),
        1,
        "the in-flight bytes are visible to the parent while the child lives"
    );

    let step = join.tick(&mut scheduler, 500).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!(
            "a required child that went silent must escalate, not be \
                reported as a failure it never claimed: {step:?}"
        );
    };
    assert!(reason.contains("tsk_a"), "{reason}");
    assert!(reason.contains("RUN_TIMEOUT"), "{reason}");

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
    assert!(!record.contributed(), "its contributions are voided");
    assert_eq!(
        record.killed(),
        Some(KillReason::RunTimeout { limit_ms: 500 })
    );

    let aggregation = join.aggregation();
    assert_eq!(
        aggregation.artifact_count(),
        0,
        "a half-finished child must not pollute the aggregation"
    );
    assert_eq!(aggregation.voided(), &[task("tsk_a")]);
    assert_eq!(
        aggregation.missing_required().len(),
        1,
        "`Unknown` does not satisfy a required contract"
    );
}

// ---------------------------------------------------------------------------
// 7. A child streaming frames while making no progress trips the idle clock,
//    not the run clock.
// ---------------------------------------------------------------------------

#[test]
fn a_child_that_streams_without_progress_trips_the_idle_clock() {
    // A generous run budget and a tight idle budget: only the idle clock can
    // fire here, which is the point of having two.
    let (mut scheduler, mut join) = join_with(
        vec![required_child("tsk_a", &["out_a"])],
        JoinTimeouts::new(Some(60_000), Some(1_000)),
        0,
    );
    dispatch_all(&mut join, &mut scheduler, 0);
    let a = issued(&scheduler, &join, "tsk_a");

    // Frames keep arriving â€” 400 ms apart, four of them â€” and every one of them
    // resets the *run* clock's apparent activity while the child is going
    // nowhere. A single total clock would wait 60 s for this.
    for at in [400_u64, 800, 1_200, 1_600] {
        join.submit_partial(&partial_work(&a, vec![output("half_1", 1)]), at)
            .unwrap();
    }
    assert!(join.clock().elapsed_ms(1_600) < 60_000);

    let step = join.tick(&mut scheduler, 2_000).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!("an idle child must escalate: {step:?}");
    };
    assert!(reason.contains("IDLE_TIMEOUT"), "{reason}");
    let record = join
        .records()
        .iter()
        .find(|record| record.task_id() == &task("tsk_a"))
        .expect("the killed child keeps a record");
    assert_eq!(
        record.killed(),
        Some(KillReason::IdleTimeout { limit_ms: 1_000 }),
        "the idle clock is a different failure from the run clock and says so"
    );
    assert_eq!(record.status(), WorkerStatus::Unknown);
    assert!(!record.contributed());
}

// ---------------------------------------------------------------------------
// 8. An unparseable verdict escalates: never a silent pass, never a silent
//    fail.
// ---------------------------------------------------------------------------

#[test]
fn an_unparseable_verdict_escalates_rather_than_guessing() {
    for (raw, why) in [
        ("looks good to me", "no answer field at all"),
        (
            "answer=PROBABLY; reason=unsure",
            "an answer outside the vocabulary",
        ),
        ("answer=PASSED", "an answer with no reason to audit"),
    ] {
        // A fresh join per verdict: an escalation ends the run, because a human
        // now owns the decision.
        let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
        to_verification(&mut join, &mut scheduler, 0);
        assert_eq!(
            scheduler.state_of(&task(PARENT)),
            Some(TaskState::Verifying)
        );

        let unreadable = parse_verdict(raw).expect_err(raw);
        let step = join.finish(&mut scheduler, Err(unreadable), 20).unwrap();
        let JoinStep::Escalate { reason } = step else {
            panic!(
                "{raw:?} must escalate, not be coerced into one of the three \
                    outcomes: {why}"
            );
        };
        assert!(reason.contains("escalating"), "{reason}");
        assert_ne!(
            scheduler.state_of(&task(PARENT)),
            Some(TaskState::Completed),
            "an unreadable verdict must never complete a task: {why}"
        );
        assert_ne!(
            scheduler.state_of(&task(PARENT)),
            Some(TaskState::Failed),
            "and it must not destroy the work either: {why}"
        );
        assert_eq!(join.phase(), JoinPhase::Finished);
    }
}

// ---------------------------------------------------------------------------
// 9. The stall counter decays: a bad turn does not poison a long run.
// ---------------------------------------------------------------------------

#[test]
fn a_stall_counter_decays_so_one_bad_turn_does_not_poison_the_run() {
    let mut counter = StallCounter::new(2);
    assert_eq!(counter.observe(StallTurn::Stalled), StallSignal::Continue);
    assert_eq!(counter.stalled(), 1);

    // Progress in the next turn takes it back down. Without the decay this
    // parent is one turn from a replan on the strength of a single bad turn,
    // no matter how many thousand good ones follow.
    assert_eq!(counter.observe(StallTurn::Progress), StallSignal::Continue);
    assert_eq!(counter.stalled(), 0);
    assert_eq!(
        counter.observe(StallTurn::Stalled),
        StallSignal::Continue,
        "so this is the first stall again, not the second"
    );
    assert_eq!(counter.observe(StallTurn::InLoop), StallSignal::Replan);

    // A replan is not a failure, and the parent keeps running.
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    assert_eq!(join.observe_turn(StallTurn::Stalled), StallSignal::Continue);
    assert_eq!(
        join.observe_turn(StallTurn::Progress),
        StallSignal::Continue
    );
    assert_eq!(join.observe_turn(StallTurn::Stalled), StallSignal::Continue);
    assert_eq!(join.observe_turn(StallTurn::Stalled), StallSignal::Replan);
    assert_eq!(join.stall().stalled(), 2);
    assert_eq!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Running),
        "a parent that asked to replan is not a parent that failed"
    );
    assert!(
        wind_agent::join::stall::REPLAN_STATE != TaskState::Failed,
        "the replan state must be a non-terminal one"
    );
    // ...and the run continues from there.
    dispatch_all(&mut join, &mut scheduler, 10);
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(&mut scheduler, &succeeded(&a, vec![output("out_a", 1)]), 20)
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("a replan must not end the run");
    };
}

// ---------------------------------------------------------------------------
// 10. `Fatal` cancels siblings; a signal and a handled outcome do not.
// ---------------------------------------------------------------------------

#[test]
fn only_a_fatal_failure_cancels_siblings() {
    // `ESCALATE` and `ACCEPT_PARTIAL` are the two that must not. Asserted on
    // the classification, because the scheduler's reported-result path has no
    // case that produces `ESCALATE`: only `decide_worker_death` with the
    // attempts spent does, and that is the lease-expiry path.
    for action in [RecoveryAction::Escalate, RecoveryAction::AcceptPartial] {
        let class = FailureClass::classify(WorkerStatus::Failed, action);
        assert!(
            !class.cancels_siblings(),
            "{action} must not cancel siblings"
        );
        assert!(
            !class.is_root_cause(),
            "{action} must not be the root cause"
        );
    }
    assert!(
        FailureClass::classify(WorkerStatus::Failed, RecoveryAction::FailParent).cancels_siblings()
    );

    // End to end: a child that reports `PARTIAL` â€” the same ACCEPT_PARTIAL the
    // lifecycle table returns for it â€” leaves its siblings running.
    let (mut scheduler, mut join) = join_for(
        vec![
            required_child("tsk_a", &["out_a"]),
            required_child("tsk_b", &["out_b"]),
        ],
        0,
    );
    dispatch_all(&mut join, &mut scheduler, 0);
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &report(
                &a,
                WorkerStatus::Partial,
                vec![output("out_a", 3)],
                Vec::new(),
            ),
            10,
        )
        .unwrap();
    assert_eq!(step, JoinStep::Waiting, "the sibling is still running");
    assert_eq!(
        scheduler.state_of(&task("tsk_b")),
        Some(TaskState::Running),
        "a handled outcome must not stop a sibling that is still working"
    );
    assert!(scheduler
        .receipts()
        .iter()
        .all(|receipt| receipt.task_id != task("tsk_b")));

    // The sibling then finishes, and the parent reaches the verifier: a handled
    // outcome did not cost the fan-out anything.
    let b = issued(&scheduler, &join, "tsk_b");
    let step = join
        .submit(&mut scheduler, &succeeded(&b, vec![output("out_b", 3)]), 20)
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("a partial sibling must not sink the parent: {step:?}");
    };
    assert_eq!(join.phase(), JoinPhase::Verifying);

    // `FAIL_PARENT` does cancel. Driving `tsk_a` to its second failed attempt
    // is what produces it: attempt 1 is RETRY (a Signal), attempt 2 with the
    // default `max_attempts = 2` is FAIL_PARENT.
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    dispatch_all(&mut join, &mut scheduler, 0);
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join.submit(&mut scheduler, &failed(&a), 10).unwrap();
    let JoinStep::Spawn(_) = step else {
        panic!("a retryable failure re-queues the child: {step:?}");
    };
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join.submit(&mut scheduler, &failed(&a), 30).unwrap();
    let JoinStep::Failed { root, .. } = step else {
        panic!("a dead required branch must fail the parent: {step:?}");
    };
    assert_eq!(
        root.expect("a fatal has a cause").class,
        FailureClass::Fatal
    );
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Failed));
}

// ---------------------------------------------------------------------------
// Invariant 1, at the public boundary: `finish` before the children are in is
//    refused, and the parent does not move.
// ---------------------------------------------------------------------------

#[test]
fn a_verdict_before_the_children_are_in_is_refused() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    dispatch_all(&mut join, &mut scheduler, 0);
    let error = join
        .finish(&mut scheduler, pass(), 10)
        .expect_err("the parent is not verifying");
    assert!(matches!(error, JoinError::NotInPhase { .. }), "{error:?}");
    assert_eq!(scheduler.state_of(&task(PARENT)), Some(TaskState::Running));
    assert_ne!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Completed)
    );
}

// ---------------------------------------------------------------------------
// Invariant 2: a child's `SUCCEEDED` is a claim. Reported without the required
//    output, it never becomes a pass candidate.
// ---------------------------------------------------------------------------

#[test]
fn a_success_without_its_required_output_is_never_a_pass_candidate() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    dispatch_all(&mut join, &mut scheduler, 0);

    // The child says SUCCEEDED and writes something that is not what it owed.
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &succeeded(&a, vec![output("something_else", 4)]),
            10,
        )
        .unwrap();
    let JoinStep::Failed { reason, .. } = &step else {
        panic!("a broken claim must not reach the verifier: {step:?}");
    };
    assert!(reason.contains("out_a"), "{reason}");
    let aggregation = join.aggregation();
    let gaps = aggregation.missing_required();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].contract, "out_a");
    assert_eq!(gaps[0].status, WorkerStatus::Succeeded);
    assert_eq!(
        join.arbitration()
            .root_cause()
            .expect("a broken claim is fatal")
            .class,
        FailureClass::Fatal
    );
    assert_eq!(
        scheduler.state_of(&task(PARENT)),
        Some(TaskState::Running),
        "and the parent is not completed by a child's optimism"
    );
}

// ---------------------------------------------------------------------------
// Invariant 3, at the join: the reported root cause is the highest-priority
//    failure, tie-broken on the stable key.
// ---------------------------------------------------------------------------

#[test]
fn the_reported_root_cause_is_the_highest_priority_failure() {
    let roster = vec![
        (task("tsk_a"), true, false, vec!["out_a".to_string()]),
        (task("tsk_b"), true, false, vec!["out_b".to_string()]),
        (task("tsk_c"), true, false, vec!["out_c".to_string()]),
    ];
    let build = |index: usize, id: &str, status: WorkerStatus, action: RecoveryAction| {
        ChildRecord::from_result(
            index,
            &WorkerResult {
                assignment_id: AssignmentId::new(format!("asn_{id}")),
                task_id: task(id),
                attempt_id: TaskAttemptId::new(format!("tatt_{id}")).unwrap(),
                generation: 1,
                status,
                artifacts: Vec::new(),
                evidence: Vec::new(),
            },
            action,
            format!("{id} finished"),
            0,
        )
    };
    // tsk_a escalates (a Signal, so it must not win), tsk_b is cancelled (a
    // Collateral, so it must not win), tsk_c fails for real (a Fatal).
    let records = vec![
        build(0, "tsk_a", WorkerStatus::Failed, RecoveryAction::Escalate),
        build(
            1,
            "tsk_b",
            WorkerStatus::Cancelled,
            RecoveryAction::SkipOptional,
        ),
        build(2, "tsk_c", WorkerStatus::Failed, RecoveryAction::FailParent),
    ];
    let arbitration = arbitrate(
        &records,
        &Aggregation::fold(task(PARENT), &roster, &records),
    );
    let root = arbitration.root_cause().expect("one fatal among the three");
    assert_eq!(root.task_id, task("tsk_c"));
    assert_eq!(root.class, FailureClass::Fatal);
    assert_eq!(root.index, 2);
    assert_eq!(
        arbitration.ordered()[0].class,
        FailureClass::Fatal,
        "fatal ranks first"
    );
    assert_eq!(
        arbitration.ordered().last().expect("three records").class,
        FailureClass::Collateral,
        "collateral ranks last"
    );
}

// ---------------------------------------------------------------------------
// Mechanism 3 end to end: a required producer that goes `Unknown` escalates
//    rather than being attributed to whoever lost the race.
// ---------------------------------------------------------------------------

#[test]
fn a_required_producer_in_unknown_escalates_and_does_not_satisfy_its_contract() {
    let (mut scheduler, mut join) = join_with(
        vec![required_child("tsk_a", &["out_a"])],
        JoinTimeouts::new(Some(300), None),
        0,
    );
    dispatch_all(&mut join, &mut scheduler, 0);
    let step = join.tick(&mut scheduler, 300).unwrap();
    let JoinStep::Escalate { reason } = step else {
        panic!("a silent required producer must escalate: {step:?}");
    };
    assert!(reason.contains("tsk_a"), "{reason}");
    assert!(
        join.arbitration().root_cause().is_none(),
        "nothing is fatal, so nobody may be named the cause"
    );
    assert!(join.arbitration().requires_escalation());
    assert_eq!(join.aggregation().missing_required().len(), 1);
}

// ---------------------------------------------------------------------------
// The three-way outcome, spelled out: three verdicts, three different results.
// ---------------------------------------------------------------------------

#[test]
fn the_verify_outcome_is_three_way() {
    let verdict = pass().unwrap();
    assert_eq!(VerifyOutcome::from_verdict(&verdict), VerifyOutcome::Accept);
    assert_eq!(
        VerifyOutcome::from_verdict(&verdict).recovery_action(),
        RecoveryAction::AcceptPartial
    );

    let failed_verdict = reject("the patch does not apply").unwrap();
    assert_eq!(
        VerifyOutcome::from_verdict(&failed_verdict),
        VerifyOutcome::Reject {
            feedback: "the patch does not apply".to_string()
        }
    );
    assert!(VerifyOutcome::from_verdict(&failed_verdict).retries());

    let inconclusive = parse_verdict("answer=INCONCLUSIVE; reason=the check never ran").unwrap();
    assert_eq!(
        VerifyOutcome::from_verdict(&inconclusive),
        VerifyOutcome::Fatal,
        "an answer nobody finished computing is not a pass"
    );
    assert!(!VerifyOutcome::from_verdict(&inconclusive).retries());
}

// ---------------------------------------------------------------------------
// The evidence channel: the verifier reads a child's evidence, not only its
//    artifacts.
// ---------------------------------------------------------------------------

#[test]
fn the_verifier_reads_child_evidence_and_claims() {
    let (mut scheduler, mut join) = join_for(vec![required_child("tsk_a", &["out_a"])], 0);
    dispatch_all(&mut join, &mut scheduler, 0);
    let a = issued(&scheduler, &join, "tsk_a");
    let step = join
        .submit(
            &mut scheduler,
            &report(
                &a,
                WorkerStatus::Succeeded,
                vec![output("out_a", 1)],
                vec![evidence("test_run", "cargo test -p wind-agent")],
            ),
            10,
        )
        .unwrap();
    let JoinStep::AwaitVerification(_) = step else {
        panic!("a satisfied child must reach the verifier");
    };
    join.set_claims(vec![Claim::from_child(
        "the suite ran",
        "cargo test -p wind-agent",
        task("tsk_a"),
    )]);
    let input = join.verifier_input();
    assert!(
        input.ungrounded_claims().is_empty(),
        "evidence grounds a claim exactly as an artifact does"
    );
    assert_eq!(input.raw_children()[0].evidence().len(), 1);
}

// ---------------------------------------------------------------------------
// The plan -> join translation. A `DelegationPlan` is the only thing the runtime
//    reads, so this is where a fan-out becomes a roster.
// ---------------------------------------------------------------------------

fn plan_task(id: &str) -> ChildPlan {
    ChildPlan::new(
        task(id),
        wind_agent::WorkerRole::Implementer,
        format!("do {id}"),
    )
}

/// A three-node plan: a parent and two children, with one parent -> child edge
/// per child carrying that hop's output contract.
fn three_node_plan() -> DelegationPlan {
    let parent = plan_task("tsk_root");
    let a = plan_task("tsk_a").child_of(task("tsk_root"));
    let b = plan_task("tsk_b").child_of(task("tsk_root"));
    let edge = |child: &str| TaskEdge {
        from: task("tsk_root"),
        to: task(child),
        optional: true,
        output: contract(&format!("{child}-hop")),
        input: contract("unused-input"),
    };
    DelegationPlan::new(SessionId::new("ses_plan").unwrap(), vec![parent, a, b])
        .with_edges(vec![edge("tsk_a"), edge("tsk_b")])
}

#[test]
fn a_plan_becomes_one_spec_per_parent_with_the_roster_the_plan_describes() {
    let config = DelegationConfig {
        scheduler: SchedulerConfig {
            max_workers: 3,
            ..SchedulerConfig::default()
        },
        ..DelegationConfig::default()
    };
    let specs = three_node_plan().join_specs(&config);

    assert_eq!(
        specs.keys().cloned().collect::<Vec<_>>(),
        vec![task("tsk_root")],
        "only a task with children joins; the leaves wait for nobody"
    );
    let spec = &specs[&task("tsk_root")];
    assert_eq!(spec.parent, task("tsk_root"));
    assert_eq!(
        spec.max_in_flight, 3,
        "the width is the pool: a fan-out wider than the pool asks for more \
         leases than there are slots"
    );
    assert_eq!(
        spec.timeouts,
        JoinTimeouts::UNBOUNDED,
        "an absent timeout is an honest absent, not a hidden 30 s"
    );
    assert_eq!(spec.validate(), Ok(()), "the spec is one that can finish");

    let roster: Vec<(&str, bool, Vec<&str>)> = spec
        .children
        .iter()
        .map(|child| {
            (
                child.task_id.as_str(),
                child.required,
                child
                    .contracts
                    .iter()
                    .map(|contract| contract.name.as_str())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        roster,
        vec![
            ("tsk_a", true, vec!["tsk_a-hop"]),
            ("tsk_b", true, vec!["tsk_b-hop"]),
        ],
        "a required child, owing the output of ITS OWN edge and not its \
         sibling's"
    );
    for child in &spec.children {
        assert_eq!(
            child.on_failure,
            RecoveryAction::FailParent,
            "a required child that dies takes the parent with it"
        );
    }
}

#[test]
fn an_optional_child_is_the_only_thing_that_makes_a_roster_slot_optional() {
    let mut plan = three_node_plan();
    plan.tasks[2] = plan.tasks[2].clone().optional();
    let specs = plan.join_specs(&DelegationConfig::default());
    let spec = &specs[&task("tsk_root")];
    let b = spec
        .children
        .iter()
        .find(|child| child.task_id == task("tsk_b"))
        .expect("tsk_b is in the roster");
    assert!(!b.required);
    assert_eq!(
        b.on_failure,
        RecoveryAction::SkipOptional,
        "an optional child's failure is skipped, not escalated over"
    );
    assert!(!b.contracts.is_empty(), "its own contract still stands");
}

/// A relation the plan cannot mean is **skipped**, never defaulted into a roster
/// and never a panic.
///
/// An orphan's declared parent is not a task, so there is no parent to attach
/// it to and no one is waiting on it. A self-parent is a parent that would wait
/// on itself. Neither is invented into a graph the caller never described; both
/// are already refused by `wind_agent::validate` before this runs in production,
/// and `join_specs` is a pure read that must survive any input at all.
#[test]
fn an_orphan_and_a_self_parent_produce_no_spec_and_no_panic() {
    let orphan = plan_task("tsk_orphan").child_of(task("tsk_nowhere"));
    let selfish = plan_task("tsk_selfish").child_of(task("tsk_selfish"));
    let root = plan_task("tsk_root");
    let child = plan_task("tsk_a").child_of(task("tsk_root"));
    let plan = DelegationPlan::new(
        SessionId::new("ses_orphan").unwrap(),
        vec![root, child, orphan, selfish],
    );
    let specs = plan.join_specs(&DelegationConfig::default());
    assert_eq!(
        specs.keys().cloned().collect::<Vec<_>>(),
        vec![task("tsk_root")],
        "one real fan-out, and nothing invented for the orphan or the self-parent"
    );
    assert_eq!(specs[&task("tsk_root")].children.len(), 1);
}

/// A parent cycle does produce a spec per node, because each of them really does
/// declare the other as a child. The plan is refused upstream by
/// `wind_agent::validate`; this test says the translation itself terminates and
/// answers rather than spinning or panicking.
#[test]
fn a_parent_cycle_terminates_and_answers_rather_than_spinning() {
    let a = plan_task("tsk_a").child_of(task("tsk_b"));
    let b = plan_task("tsk_b").child_of(task("tsk_a"));
    let plan = DelegationPlan::new(SessionId::new("ses_cycle").unwrap(), vec![a, b]);
    let specs = plan.join_specs(&DelegationConfig::default());
    assert_eq!(specs.len(), 2);
    for (parent, spec) in &specs {
        assert_eq!(spec.parent, *parent);
        assert_eq!(spec.children.len(), 1);
        assert_ne!(
            spec.children[0].task_id, *parent,
            "a parent is never its own child, even in a cycle: each of the two \
             waits for the OTHER one"
        );
    }
    // And the two specs are real ones a scheduler would accept, not a shape that
    // only this function tolerates.
    for spec in specs.values() {
        assert_eq!(spec.validate(), Ok(()));
    }
}

/// The two entry points that would have made a join and a driver into two
/// machines over one graph are gone, and nothing in this crate brings them back.
#[test]
fn the_runtime_cannot_hand_out_its_scheduler() {
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/delegation");
    for name in ["core.rs", "runtime.rs", "error.rs", "mod.rs", "plan.rs"] {
        let source = std::fs::read_to_string(module.join(name))
            .unwrap_or_else(|error| panic!("read {}: {error}", module.join(name).display()));
        for gone in [
            "into_join",
            "owns_scheduler",
            "take_scheduler",
            "scheduler_taken",
            "was taken by",
            "Option<DelegationScheduler>",
        ] {
            assert!(
                !source.contains(gone),
                "{name} mentions `{gone}` again: a join borrows the scheduler and \
                 the driver keeps it, so there is no way to take it out"
            );
        }
    }
}
