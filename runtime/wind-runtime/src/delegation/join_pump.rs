//! The parent-side join, stepped once per `pump` and translated into durable
//! state (milestone M6).
//!
//! # Where this runs and why it may not do anything slow
//!
//! [`advance`] is called from [`DelegationRuntime::pump`](super::runtime::DelegationRuntime::pump),
//! which runs on the composition root's single driver thread. A model call on
//! that thread stalls every delegation runtime in the process, so the whole
//! design of this module is: **the join never runs a turn.** The verification is
//! a task like any other (§ "The verifier is a task", below), dispatched by the
//! driver, executed by `run_sub_agent` on its own thread, and read back out of
//! `worker_results` like any other result.
//!
//! # Order, and the two things each step is for
//!
//! ```text
//! seed      parents the scheduler has now dispatched
//! spawn     the join's own vocabulary; the runtime's wins (see below)
//! observe   tell the join which of ITS children the RUNTIME leased
//! reconcile worker_results -> join.submit_recorded, never a second complete
//! tick      the two clocks
//! translate the terminal step, in SQLite
//! ```
//!
//! ## 1. Seeding happens here, not at `open`
//!
//! `ParentJoin::new` refuses any parent that is not `Running`, and a freshly
//! built `Scheduler` has every node `Pending` (`scheduler/dispatch.rs:319-320`).
//! `dispatch` is what makes a parent `Running`. So at `open` the honest answer is
//! zero joins, and the first `pump` is the first moment one can exist. The
//! precondition is kept: it is the invariant that stops a join from being used to
//! walk a task around the lifecycle.
//!
//! ## 2. `spawn` is not what starts the work
//!
//! `ParentJoin::spawn` calls `Scheduler::dispatch_batch` and returns assignments.
//! It starts nothing, because in `wind-agent` the caller owns the worker pool. In
//! this runtime `pump` is that caller and it dispatches through the driver,
//! reserves the budget and starts the thread, so **the runtime's vocabulary wins
//! and the join's is bookkeeping**: what the join hands back is not work in
//! progress, it is a set of leases that now exist. They are returned to `pump`,
//! which puts them through the same ticket/lease/thread path as everything else,
//! because the alternative — a lease nobody will ever run — is a task that only
//! stops when its lease expires.
//!
//! ## 3. Reconcile, do not complete twice
//!
//! The worker thread already called `Scheduler::complete` and committed the
//! durable row before anyone reconciles. Completing again would be refused on the
//! lease (`LeaseTable::complete_from` consumes it) and the refusal would take the
//! record with it, so this path uses
//! [`ParentJoin::submit_recorded`](wind_agent::join::ParentJoin::submit_recorded),
//! which reads the decision back off the machine. A row with `fenced = 1` is
//! skipped: a zombie is evidence for an operator, never a claim the join may
//! aggregate.
//!
//! ## 4. The verifier is a task
//!
//! The plan declares it — [`ChildPlan::verifying`](super::ChildPlan::verifying) —
//! because `Scheduler` builds its graph once at `open` and exposes no way to add
//! a node, so a child created at `AwaitVerification` could never be dispatched.
//! What the join controls is WHEN it runs, and it does that with the one
//! ordering lever the scheduler has: a **required data edge from every child**.
//! `Scheduler::dependencies_satisfied` requires the producer to be `Completed`,
//! so the verifier stays `Pending` until `settle_children` completes the children
//! the join has already accepted. Nothing new is threaded and nothing new is
//! stored; the ordering is the existing state machine.
//!
//! # What is still a limit
//!
//! * A plan with no verifier child leaves its parent in `VERIFYING` forever. The
//!   join has no verdict to apply and must not invent one; the honest state is
//!   "a human decides", and it is visible as such.
//! * A verdict is read out of the verifier's `evidence` entries, because
//!   `WorkerOutput` carries a hash and a byte count and never the bytes. The
//!   production `AgentLoopTurn` reports its turn id there, so the production
//!   verifier does not yet produce a parseable verdict. It is dispatched, it is
//!   fenced, and it is read back — only the text is missing.

use std::collections::BTreeMap;
use std::sync::Arc;

use wind_adapters::persistence::{DelegationWriter, Fence, FenceLoss, WorkerResultRepository};
use wind_agent::join::{
    parse_verdict, JoinError, JoinPhase, JoinSpec, JoinStep, Verdict, VerdictParseError,
};
use wind_agent::tasks::contract::{WorkerResult, WorkerStatus};
use wind_agent::{Assignment, TaskState};
use wind_kernel::{TaskId, Timestamp};

use super::DelegationCore;
use super::DelegationError;

/// What one [`advance`] produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct JoinAdvance {
    /// Leases a join took that `pump`'s own dispatch loop had not already handed
    /// out. They go back through the runtime's dispatch path, because a lease
    /// with no worker is a task that only stops when its lease expires.
    pub extra: Vec<Assignment>,
    /// One line per decision, for [`PumpReport`](super::PumpReport). An operator
    /// reading why a parent is still `VERIFYING` reads this, not a log.
    pub notes: Vec<String>,
}

/// Step every join this runtime holds, once.
pub(crate) fn advance(
    core: &Arc<DelegationCore>,
    now_ms: u64,
    dispatched: &[TaskId],
) -> Result<JoinAdvance, DelegationError> {
    let mut out = JoinAdvance::default();
    // Only a task that may actually fan out gets a join. `join_specs` is the
    // plan's shape; whether a plan's parent is a fan-out parent is a property of
    // the ROLE and the grant it was issued, and that is the same two halves
    // `submit_child` requires. A parent that may not spawn runs as a plain turn.
    let specs: BTreeMap<TaskId, JoinSpec> = core
        .specs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(parent, _)| core.is_fan_out(parent))
        .map(|(parent, spec)| (parent.clone(), spec.clone()))
        .collect();
    core.seed_joins(&specs, now_ms);
    let parents = core.join_parents();
    if parents.is_empty() {
        return Ok(out);
    }

    for parent in &parents {
        step_spawn(core, parent, now_ms, &mut out);
        core.join_mut(parent, |join| {
            if let Some(join) = join {
                join.observe_dispatched(dispatched, now_ms);
            }
        });
    }
    for parent in &parents {
        reconcile(core, parent, now_ms, &mut out);
    }
    for parent in &parents {
        drive(core, parent, now_ms, &mut out);
    }
    // Release every parked verifier, whatever happened above: one that is
    // waiting must re-read the join's phase rather than sit on a stale "no".
    core.wake.1.notify_all();
    for parent in &parents {
        // A finished join answers `spawn` with `Finished` forever, so keeping one
        // would re-walk it every pump for the life of the process.
        if core.join_of(parent, |join| {
            join.is_some_and(|join| join.phase() == JoinPhase::Finished)
        }) {
            core.drop_join(parent);
        }
    }
    Ok(out)
}

/// The join's own dispatch vocabulary, whose output is bookkeeping, not work.
fn step_spawn(core: &Arc<DelegationCore>, parent: &TaskId, now_ms: u64, out: &mut JoinAdvance) {
    let step = core.join_mut(parent, |join| match join {
        Some(join) => core.with_scheduler(|scheduler| join.spawn(scheduler, now_ms)),
        None => Ok(JoinStep::Waiting),
    });
    match step {
        Ok(JoinStep::Spawn(batch)) => out.extra.extend(batch),
        Ok(_) => {}
        // A finished join is dropped at the end of this pass; not an event.
        Err(JoinError::Finished) => {}
        Err(error) => out
            .notes
            .push(format!("{parent}: the join refused to spawn: {error}")),
    }
}

/// Feed the join every child result this runtime has durably recorded.
fn reconcile(core: &Arc<DelegationCore>, parent: &TaskId, now_ms: u64, out: &mut JoinAdvance) {
    for child in roster(core, parent) {
        let Some(result) = recorded_result(core, &child) else {
            continue;
        };
        let step = core.join_mut(parent, |join| match join {
            Some(join) => {
                core.with_scheduler(|scheduler| join.submit_recorded(scheduler, &result, now_ms))
            }
            None => Ok(JoinStep::Waiting),
        });
        match step {
            Ok(step) => {
                // The step `submit_recorded` decided is the same vocabulary
                // `drive` honours, and dropping it is how a `Failed` produced by
                // a result's arrival would never become durable or visible: the
                // next pass would step the join again and read nothing new.
                translate(core, parent, Ok(step), now_ms, out);
            }
            Err(JoinError::NotAChild(_)) | Err(JoinError::Finished) => {}
            Err(error) => out.notes.push(format!(
                "{parent}: {child}'s result was not admitted: {error}"
            )),
        }
    }
}

/// One tick of the join, and the verdict if one has arrived.
fn drive(core: &Arc<DelegationCore>, parent: &TaskId, now_ms: u64, out: &mut JoinAdvance) {
    let verifying = core.join_of(parent, |join| {
        join.is_some_and(|join| join.phase() == JoinPhase::Verifying)
    });
    if verifying {
        if let Some(verdict) = verdict(core, parent, out) {
            let step = core.join_mut(parent, |join| match join {
                Some(join) => {
                    core.with_scheduler(|scheduler| join.finish(scheduler, verdict, now_ms))
                }
                None => Ok(JoinStep::Waiting),
            });
            translate(core, parent, step, now_ms, out);
            return;
        }
    }
    let step = core.join_mut(parent, |join| match join {
        Some(join) => core.with_scheduler(|scheduler| join.tick(scheduler, now_ms)),
        None => Ok(JoinStep::Waiting),
    });
    translate(core, parent, step, now_ms, out);
}

/// The one place a join step becomes durable state.
fn translate(
    core: &Arc<DelegationCore>,
    parent: &TaskId,
    step: Result<JoinStep, JoinError>,
    now_ms: u64,
    out: &mut JoinAdvance,
) {
    match step {
        Ok(JoinStep::Waiting) | Ok(JoinStep::Spawn(_)) | Err(JoinError::Finished) => {}
        Ok(JoinStep::AwaitVerification(_)) => {
            // Nothing to write: the parent's own row is `VERIFYING` because its
            // own worker reported, and the verdict has not been read yet. What
            // this step DOES do is release any verifier waiting on the worker
            // thread — see `GatedTurn`.
            tracing::debug!(
                component = "wind-delegation",
                event = "delegation.join.awaiting_verification",
                parent = %parent,
                "every child is settled and the join is asking for a verdict"
            );
        }
        Ok(JoinStep::Completed) => {
            let _ = verify_durably(core, parent, TaskState::Completed, out);
        }
        Ok(JoinStep::Failed {
            reason,
            cancelled,
            root,
        }) => {
            for task in &cancelled {
                core.fence(task, now_ms);
            }
            let cause = root
                .map(|root| format!(" (root cause: {})", root.task_id))
                .unwrap_or_default();
            tracing::warn!(
                component = "wind-delegation",
                event = "delegation.join.failed",
                parent = %parent,
                reason = %reason,
                cancelled = cancelled.len(),
                "a required child took the parent down; the parent is failed durably"
            );
            out.notes.push(format!("{parent} FAILED: {reason}{cause}"));
            let _ = verify_durably(core, parent, TaskState::Failed, out);
        }
        Ok(JoinStep::Escalate { reason }) => {
            // A human decides. The join is finished and the parent stays
            // `VERIFYING` in both machines: there is no third answer, and a
            // coerced pass or a coerced fail would both be lies.
            tracing::error!(
                component = "wind-delegation",
                event = "delegation.join.escalated",
                parent = %parent,
                reason = %reason,
                "the fan-out needs a human; the parent stays VERIFYING and this runtime \
                 will not settle it"
            );
            core.degrade(format!("delegation join for {parent} escalated: {reason}"));
            out.notes.push(format!("{parent} ESCALATED: {reason}"));
        }
        Ok(JoinStep::Requeue { children }) => {
            for prompt in &children {
                // The verifier's words go into the goal the NEXT dispatch of that
                // child is built from, and the child's OWN task goes with them: a
                // prompt that says "do it again" and names the task id but not the
                // task is a worse retry than the one that was rejected. The
                // feedback is bounded because it is model prose; the previous goal
                // is not, because it is this plan's own text and it was already
                // unbounded on the way in.
                let feedback: String = prompt
                    .render()
                    .chars()
                    .take(super::MAX_FAILURE_TEXT)
                    .collect();
                let previous = core
                    .plan_of(&prompt.task_id)
                    .map(|plan| plan.goal)
                    .unwrap_or_default();
                let goal = format!("{feedback}\n\nPREVIOUS TASK:\n{previous}");
                if core.rewrite_goal(&prompt.task_id, &goal) {
                    out.notes.push(format!(
                        "{parent} REQUEUED {} at attempt {}",
                        prompt.task_id, prompt.attempt
                    ));
                } else {
                    out.notes.push(format!(
                        "{parent} re-queued {} but it is not in this runtime's plan, so \
                         the feedback has nowhere to go",
                        prompt.task_id
                    ));
                }
            }
        }
        Err(error) => out
            .notes
            .push(format!("{parent}: the join could not be stepped: {error}")),
    }
}

/// The durable half of a terminal decision.
///
/// A `StaleGeneration` refusal is NOT swallowed. It means the task was
/// re-dispatched after the verdict was issued, so the verdict belongs to an
/// attempt that no longer owns the row — completing it would be a zombie write.
/// The runtime degrades and says so rather than pretending the tick was clean.
fn verify_durably(
    core: &Arc<DelegationCore>,
    task: &TaskId,
    to: TaskState,
    out: &mut JoinAdvance,
) -> Result<(), DelegationError> {
    let Some(generation) = core.with_scheduler(|scheduler| {
        scheduler
            .assignment_of(task)
            .map(|assignment| assignment.generation)
    }) else {
        out.notes.push(format!(
            "{task}: no assignment was ever issued, so {to} was not written"
        ));
        return Ok(());
    };
    let task_id = task.clone();
    let fence = core.storage.commit(move |tx| {
        DelegationWriter.verify_parent(tx, &task_id, generation, to, Timestamp::now_utc())
    })?;
    match fence {
        Fence::Applied => Ok(()),
        Fence::Refused(FenceLoss::StaleGeneration { presented, current }) => {
            tracing::error!(
                component = "wind-delegation",
                event = "delegation.verification_superseded",
                task = %task,
                to = %to,
                presented_generation = presented,
                current_generation = current,
                "a verdict from a superseded attempt did not settle the task; the row \
                 belongs to a newer attempt and was left alone"
            );
            core.degrade(format!(
                "the {to} of {task} was refused: it was re-dispatched at generation \
                 {current} while the verdict was still in flight from {presented}"
            ));
            out.notes.push(format!(
                "{task}: the {to} was REFUSED, it was re-dispatched at generation \
                 {current} while the verdict was issued at {presented}"
            ));
            Ok(())
        }
        Fence::Refused(loss) => {
            tracing::warn!(
                component = "wind-delegation",
                event = "delegation.verification_refused",
                task = %task,
                to = %to,
                loss = loss.as_str(),
                "the durable verification was refused"
            );
            out.notes
                .push(format!("{task}: the {to} was refused ({})", loss.as_str()));
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

fn roster(core: &Arc<DelegationCore>, parent: &TaskId) -> Vec<TaskId> {
    core.join_of(parent, |join| {
        join.map(|join| {
            join.spec()
                .children
                .iter()
                .map(|child| child.task_id.clone())
                .collect()
        })
    })
    .unwrap_or_default()
}

fn verifier_of(core: &Arc<DelegationCore>, parent: &TaskId) -> Option<TaskId> {
    core.plans
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .values()
        .find(|plan| plan.verifier && plan.parent.as_ref() == Some(parent))
        .map(|plan| plan.task_id.clone())
}

/// The child's own durable result at the generation it is currently assigned
/// under, or `None` when there is nothing to reconcile.
///
/// `None` for a fenced row on purpose: `record_result` keeps a refused result
/// with `fenced = 1` so a zombie stays visible, and a zombie is not a claim the
/// parent may aggregate.
fn recorded_result(core: &Arc<DelegationCore>, child: &TaskId) -> Option<WorkerResult> {
    let assignment_id = core
        .issued_ids
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(child)
        .cloned()?;
    let assignment = core.with_scheduler(|scheduler| scheduler.assignment_of(child).cloned())?;
    let lookup = assignment_id.clone();
    let row = core
        .storage
        .read(move |conn| WorkerResultRepository.get(conn, &lookup, assignment.generation))
        .ok()
        .flatten()?;
    if row.fenced {
        return None;
    }
    let status = WorkerStatus::parse(&row.status.to_ascii_uppercase())?;
    Some(WorkerResult {
        assignment_id: row.assignment_id,
        task_id: row.task_id,
        attempt_id: assignment.attempt_id.clone(),
        generation: row.generation,
        status,
        artifacts: decode(&row.artifacts)?,
        evidence: decode(&row.evidence)?,
    })
}

fn decode<T: serde::de::DeserializeOwned>(raw: &str) -> Option<Vec<T>> {
    serde_json::from_str(raw).ok()
}

/// The verdict, read out of the verifier's own durable result.
///
/// Fail-closed at every step: no verifier, no result, or no readable verdict all
/// come back as an `Err`, and `ParentJoin::finish` escalates on an `Err`. There is
/// no path from "we could not read the answer" to a pass.
///
/// The text is searched across the evidence entries, first match wins, and a
/// parse *failure* is returned rather than skipped so a verifier that answered in
/// the wrong shape escalates instead of being read as silence.
fn verdict(
    core: &Arc<DelegationCore>,
    parent: &TaskId,
    out: &mut JoinAdvance,
) -> Option<Result<Verdict, VerdictParseError>> {
    let verifier = verifier_of(core, parent)?;
    let result = recorded_result(core, &verifier)?;
    let mut failure = VerdictParseError::Empty;
    for item in &result.evidence {
        match parse_verdict(&item.reference) {
            Ok(verdict) => return Some(Ok(verdict)),
            Err(error) => failure = error,
        }
    }
    out.notes.push(format!(
        "{parent}: the verifier {verifier} reported {} and carried no readable verdict \
         ({failure}); it escalates",
        result.status
    ));
    Some(Err(failure))
}

/// The instruction a verifier task carries, so the answer has a shape the join
/// can read without guessing.
///
/// Public because a composition root that builds its own verifier task needs to
/// put the same words in its goal, and two spellings of this contract is one too
/// many.
pub fn verdict_contract(verifier: &TaskId, parent: &TaskId) -> String {
    format!(
        "You are the verifier for {parent}. Read what its children actually produced \
         (their artifacts and evidence, not a summary of them) and answer with exactly \
         one line and nothing else:\n\
         answer=<PASSED|FAILED|INCONCLUSIVE>; reason=<the sentence that justifies it>\n\
         FAILED means the work is wrong and will be re-queued with your sentence in \
         front of it. INCONCLUSIVE means you could not decide, which stops the run and \
         asks a human. A PASSED you cannot justify is worse than an INCONCLUSIVE.\n\
         You are {verifier}; you may not spawn, and nothing you write is accepted as \
         proof on its own."
    )
}
