//! The parent side of a fan-out: spawn, wait, aggregate, verify (milestone M5).
//!
//! ```text
//! RUNNING ──spawn children (bounded width)──▶ WAITING_CHILDREN
//! WAITING_CHILDREN ──drain, cap width, apply each result as it lands──▶
//!   ├─ required dep, producer terminal-failed  → cascade FAIL
//!   ├─ optional dep, producer absent            → tolerated, mark absent
//!   ├─ run_timeout OR idle_timeout exceeded     → kill child, status Unknown,
//!   │                                            VOID its contributions
//!   └─ all children terminal AND every required contract satisfied
//!        └─ VERIFYING → verify() → Completed | Reject{feedback} | Fatal | Escalate
//! ```
//!
//! # The one thing this type may not do
//!
//! Move the parent to `Completed` by any route but the scheduler's `verify`.
//! No method here writes a terminal state: `Completed` is reached by
//! [`ParentJoin::finish`], which does nothing but hand `Scheduler::verify` a
//! boolean the join did not choose — the verifier's — and then report what the
//! scheduler decided. The scheduler refuses the call unless the parent is in
//! `Verifying`, so even a caller that reaches for it early is turned away.
//!
//! # What it drives
//!
//! A real [`Scheduler`] and nothing else. Children are spawned with the
//! scheduler's own `dispatch_batch`, results are admitted with `complete` (which
//! is where generation fencing happens), and completion goes through `verify`.
//! There is no shadow copy of task state here to drift from the real machine.
//!
//! The join **borrows** that scheduler, one call at a time, rather than owning
//! it — a consequence of the signatures below, and what lets a driver thread
//! keep polling the same graph while a join is in flight. It is not a property
//! the type enforces: nothing stops a caller from holding the join and never
//! handing the machine back, and nothing needs to, because every call is a
//! borrow that ends before the next one.
//!
//! What the join does **not** do is write the parent's own task state. It moves
//! its private [`JoinPhase`] to `Verifying` and hands the scheduler nothing;
//! the parent's `RUNNING -> VERIFYING` move belongs to the parent's own worker
//! result through `scheduler/lifecycle.rs`, and a join that fabricated a second
//! one would be a second state machine over the same row.
//!
//! One consequence is worth stating: a fan-out child's edge from its parent must
//! be **optional** in the DAG. A required edge means "this task cannot start
//! until its producer has `Completed`", so a required parent -> child edge would
//! make every child wait for a parent that is itself waiting for them.
use super::aggregate::{Aggregation, Claim};
use super::arbitration::{arbitrate, Arbitration, FailureRecord};
use super::clock::{InFlight, JoinClock};
use super::error::JoinError;
use super::record::{ChildRecord, KillReason};
use super::requeue::ChildPrompt;
use super::spec::{ChildSlot, JoinSpec};
use super::stall::{StallCounter, StallSignal, StallTurn};
use super::step::{JoinPhase, JoinStep};
use super::verdict::{Verdict, VerdictParseError, VerifyOutcome};
use super::verifier::VerifierInput;
use crate::domain::state::TaskState;
use crate::scheduler::{Scheduler, SchedulerError};
use crate::tasks::contract::{Assignment, RecoveryAction, WorkerResult};
use wind_kernel::TaskId;

/// A child roster entry reduced to what the aggregation needs:
/// `(task, required, declared_absent, contract names)`.
type RosterEntry = (TaskId, bool, bool, Vec<String>);

/// A parent waiting on its children. The scheduler is not a field: it is
/// borrowed, per call, by every method that touches task state — see the module
/// doc for why, and for what the join may therefore not do to the parent's row.
#[derive(Debug)]
pub struct ParentJoin {
    spec: JoinSpec,
    phase: JoinPhase,
    records: Vec<ChildRecord>,
    prompts: Vec<ChildPrompt>,
    in_flight: Vec<InFlight>,
    clock: JoinClock,
    stall: StallCounter,
    claims: Vec<Claim>,
    arbitration: Arbitration,
}

impl ParentJoin {
    /// Attach to a parent that a scheduler is already running.
    ///
    /// The parent must be in `RUNNING`: it got there by being dispatched, and a
    /// join is what it does once it is running. Refusing any other state keeps
    /// the join from being used to walk a task around the scheduler's lifecycle.
    /// The scheduler is borrowed, not stored, so a driver thread may keep
    /// polling the same graph between calls.
    pub fn new(scheduler: &Scheduler, spec: JoinSpec, now_ms: u64) -> Result<Self, JoinError> {
        spec.validate()?;
        if scheduler.state_of(&spec.parent) != Some(TaskState::Running) {
            return Err(JoinError::NotInPhase {
                want: JoinPhase::Spawning,
                got: match scheduler.state_of(&spec.parent) {
                    Some(TaskState::Verifying) => JoinPhase::Verifying,
                    Some(TaskState::WaitingChildren) => JoinPhase::WaitingChildren,
                    _ => JoinPhase::Finished,
                },
            });
        }
        let stall = StallCounter::new(spec.stall_limit);
        let spec_timeouts = spec.timeouts;
        let prompts = spec
            .children
            .iter()
            .map(|child| ChildPrompt::first_attempt(child.task_id.clone()))
            .collect();
        let mut join = Self {
            spec,
            phase: JoinPhase::Spawning,
            records: Vec::new(),
            prompts,
            // Nothing is dispatched yet. A child the parent declared absent
            // never enters this list, so an optional producer that does not
            // exist is never a timeout and never a gap.
            in_flight: Vec::new(),
            clock: JoinClock::new(now_ms, spec_timeouts),
            stall,
            claims: Vec::new(),
            arbitration: Arbitration::default(),
        };
        join.arbitration = join.arbitrate_now();
        Ok(join)
    }

    /// The join's wall clocks, for the two-timeout assertions a caller wants to
    /// make about its own run.
    pub fn clock(&self) -> &JoinClock {
        &self.clock
    }

    pub fn phase(&self) -> JoinPhase {
        self.phase
    }

    pub fn spec(&self) -> &JoinSpec {
        &self.spec
    }

    pub fn records(&self) -> &[ChildRecord] {
        &self.records
    }

    pub fn prompts(&self) -> &[ChildPrompt] {
        &self.prompts
    }

    pub fn arbitration(&self) -> &Arbitration {
        &self.arbitration
    }

    /// Register children an EXECUTOR dispatched for this join.
    ///
    /// [`ParentJoin::spawn`] is this crate's vocabulary: it calls
    /// `dispatch_batch` and starts nothing, because the caller owns the worker
    /// pool and turns each assignment into a thread. An executor that dispatches
    /// through its own driver loop — `DelegationRuntime::pump`, which owns the
    /// `wind_agent::scheduler::Driver` and is the only thing that may start a
    /// worker — hands out the children itself, and the join has to be told or the
    /// two clocks never start for a child this join did not dispatch: a hang
    /// becomes "waited on forever" instead of a kill.
    ///
    /// Idempotent, and a task that is not in the roster is ignored rather than
    /// tracked: a join's clocks are about ITS children. The width cap is not
    /// applied, because by the time this is called the leases already exist and
    /// refusing to watch one would be bookkeeping, not a bound — the cap bounds
    /// `spawn`, which is what mints them.
    pub fn observe_dispatched(&mut self, tasks: &[TaskId], now_ms: u64) {
        let mut watched = false;
        for task in tasks {
            if !self
                .spec
                .children
                .iter()
                .any(|child| &child.task_id == task)
            {
                continue;
            }
            if self.in_flight.iter().any(|flight| &flight.task == task) {
                continue;
            }
            self.in_flight.push(InFlight::new(task.clone(), now_ms));
            watched = true;
        }
        if watched {
            self.touch(now_ms);
            if self.phase == JoinPhase::Spawning {
                // The parent has handed work out; from here only results and the
                // two clocks move it.
                self.phase = JoinPhase::WaitingChildren;
            }
        }
    }

    /// Admit one child's result that the SCHEDULER has already completed.
    ///
    /// The other half of [`ParentJoin::submit`] for an executor whose worker
    /// thread calls [`Scheduler::complete`] and commits the durable row before
    /// anybody reconciles. Re-completing here would be refused — the lease was
    /// consumed by the first completion — and the refusal would take the record
    /// with it, so this entry point does not call `complete` at all.
    ///
    /// The recovery action is READ BACK from the machine rather than recomputed
    /// here, so a reconciler cannot disagree with the state machine that owns the
    /// row, and the note is the scheduler's own receipt for that attempt.
    pub fn submit_recorded(
        &mut self,
        scheduler: &mut Scheduler,
        result: &WorkerResult,
        now_ms: u64,
    ) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        self.require_in_flight(&result.task_id)?;
        let action = recorded_action(scheduler, &result.task_id);
        let note = scheduler
            .receipts()
            .iter()
            .rev()
            .find(|receipt| {
                receipt.task_id == result.task_id && receipt.generation == result.generation
            })
            .map(|receipt| receipt.reason.clone())
            .unwrap_or_else(|| {
                format!(
                    "recorded by an executor outside this join; the scheduler left it \
                     {action:?}"
                )
            });
        self.records
            .retain(|record| record.task_id() != &result.task_id);
        self.records.push(ChildRecord::from_result(
            self.index_of(&result.task_id),
            result,
            action,
            note,
            now_ms,
        ));
        self.in_flight
            .retain(|flight| flight.task != result.task_id);
        self.sort_records();
        self.touch(now_ms);
        self.arbitration = self.arbitrate_now();
        self.decide(scheduler, now_ms)
    }

    /// Spawn children up to the width cap, in roster order.
    ///
    /// Bounded on purpose: a parent with forty children and a four-slot pool
    /// that dispatches all forty asks the pool to hold forty leases and hands
    /// the operator a wall of timeouts. The cap is the same shape as the
    /// scheduler's own `max_dispatch_per_tick`.
    pub fn spawn(&mut self, scheduler: &mut Scheduler, now_ms: u64) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        if self.phase == JoinPhase::Verifying {
            return Ok(JoinStep::Waiting);
        }
        Ok(JoinStep::Spawn(self.try_spawn(scheduler, now_ms)?))
    }

    /// The assignment the join issued for a child, generation included. The
    /// executor needs it to build a result the scheduler will not fence, and a
    /// result is the only way a child reports anything.
    pub fn assignment_of<'a>(
        &self,
        scheduler: &'a Scheduler,
        task: &TaskId,
    ) -> Option<&'a Assignment> {
        scheduler.assignment_of(task)
    }

    /// Fill the fan-out up to the width cap. An empty batch is the answer, not
    /// an error: it means the scheduler had nothing left to give, which is the
    /// only authority on that question this type has.
    fn try_spawn(
        &mut self,
        scheduler: &mut Scheduler,
        now_ms: u64,
    ) -> Result<Vec<Assignment>, JoinError> {
        if self.in_flight.len() >= self.spec.max_in_flight {
            return Ok(Vec::new());
        }
        let batch =
            scheduler.dispatch_batch(now_ms, self.spec.max_in_flight - self.in_flight.len())?;
        for assignment in &batch {
            self.in_flight
                .push(InFlight::new(assignment.task_id.clone(), now_ms));
            if self.prompt_for(&assignment.task_id).is_none() {
                self.prompts
                    .push(ChildPrompt::first_attempt(assignment.task_id.clone()));
            }
        }
        if !batch.is_empty() {
            self.touch(now_ms);
            // The parent has handed work out; from here only results and the
            // two clocks move it.
            self.phase = JoinPhase::WaitingChildren;
        }
        Ok(batch)
    }

    /// Admit one child's result: fence it through the scheduler, record it
    /// raw, and re-arbitrate.
    ///
    /// The record is made from the worker's own [`WorkerResult`] before any
    /// parent opinion is applied, so nothing downstream can be the sole source
    /// of what the child said.
    pub fn submit(
        &mut self,
        scheduler: &mut Scheduler,
        result: &WorkerResult,
        now_ms: u64,
    ) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        self.require_in_flight(&result.task_id)?;
        let completion = scheduler
            .complete(result, now_ms)
            .map_err(|error| JoinError::Fenced {
                task_id: result.task_id.clone(),
                reason: error.to_string(),
            })?;
        self.in_flight
            .retain(|flight| flight.task != result.task_id);
        let index = self.index_of(&result.task_id);
        // A retried child keeps the index of its roster slot, so arbitration
        // ties still break on the declaration order and not on the attempt.
        self.records
            .retain(|record| record.task_id() != &result.task_id);
        self.records.push(ChildRecord::from_result(
            index,
            result,
            completion.action,
            completion.reason,
            now_ms,
        ));
        self.sort_records();
        self.touch(now_ms);
        self.arbitration = self.arbitrate_now();
        self.decide(scheduler, now_ms)
    }

    /// Fold work a running child produced without letting it claim anything.
    ///
    /// This is the write that a timeout has to be able to take back. It is also
    /// the one call that does **not** reset the idle clock: a stream frame that
    /// carries no result is not progress, and treating chatter as progress is
    /// exactly how a child that is stuck while talking keeps a fan-out waiting
    /// forever. The run clock and the idle clock both keep running across these,
    /// which is what makes the distinction testable.
    pub fn submit_partial(&mut self, result: &WorkerResult, now_ms: u64) -> Result<(), JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        self.require_in_flight(&result.task_id)?;
        let index = self.index_of(&result.task_id);
        self.records
            .retain(|record| record.task_id() != &result.task_id);
        self.records
            .push(ChildRecord::partial(index, result, now_ms));
        self.sort_records();
        self.arbitration = self.arbitrate_now();
        Ok(())
    }

    /// Fold one turn of the parent's own loop into the stall counter.
    ///
    /// Reaching the limit asks for a replan. It is deliberately **not** a
    /// failure: the parent has not learned the task is impossible, only that
    /// this plan is not working.
    pub fn observe_turn(&mut self, turn: StallTurn) -> StallSignal {
        self.stall.observe(turn)
    }

    pub fn stall(&self) -> &StallCounter {
        &self.stall
    }

    /// Advance the clocks and kill whatever has stopped making progress.
    ///
    /// Two independent deadlines, and the idle one resets on **any** child
    /// event — a result, a heartbeat, a kill. A child that streams while stuck
    /// is worse than a slow one, and only the idle clock catches it.
    pub fn tick(&mut self, scheduler: &mut Scheduler, now_ms: u64) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        let killed = self.due_timeouts(now_ms);
        let killed_any = !killed.is_empty();
        for (task_id, reason) in killed {
            self.kill(scheduler, &task_id, reason, now_ms);
        }
        if killed_any {
            self.touch(now_ms);
            self.arbitration = self.arbitrate_now();
        }
        self.decide(scheduler, now_ms)
    }

    /// Children whose deadline has passed, as `(task, reason)`. The clocks
    /// themselves live in [`JoinClock`]; this is the join's one-line adapter.
    fn due_timeouts(&self, now_ms: u64) -> Vec<(TaskId, KillReason)> {
        self.clock.due(&self.in_flight, now_ms)
    }

    /// Kill one child: void its contributions, tell the scheduler, and let the
    /// voided record stand as evidence of what was discarded.
    fn kill(&mut self, scheduler: &mut Scheduler, task: &TaskId, reason: KillReason, now_ms: u64) {
        if let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.task_id() == task && record.contributed())
        {
            record.kill(reason);
        } else if !self.records.iter().any(|record| record.task_id() == task) {
            let limit = match reason {
                KillReason::RunTimeout { limit_ms } | KillReason::IdleTimeout { limit_ms } => {
                    limit_ms
                }
            };
            self.records.push(ChildRecord::timed_out(
                self.index_of(task),
                task.clone(),
                reason,
                limit,
                now_ms,
            ));
        }
        self.in_flight.retain(|flight| &flight.task != task);
        // The scheduler's own cancellation is what stops the worker; the join
        // only records that it will not be counted.
        let _ = scheduler.cancel_tree(task, now_ms);
        self.sort_records();
    }

    /// The parent's synthesis, rebuilt from the raw records every time.
    pub fn aggregation(&self) -> Aggregation {
        Aggregation::fold(self.spec.parent.clone(), &self.roster(), &self.records)
            .with_claims(self.claims.clone())
    }

    /// What the verifier is handed. Raw records plus the synthesis, and the
    /// caller cannot omit the raw half.
    pub fn verifier_input(&self) -> VerifierInput {
        VerifierInput::build(self.spec.parent.clone(), &self.records, &self.aggregation())
    }

    fn roster(&self) -> Vec<RosterEntry> {
        self.spec
            .children
            .iter()
            .map(|child| {
                (
                    child.task_id.clone(),
                    child.required,
                    child.absent,
                    child
                        .contracts
                        .iter()
                        .map(|contract| contract.name.clone())
                        .collect(),
                )
            })
            .collect()
    }

    /// Route the join forward, once per call, by whichever gate it is at.
    fn decide(&mut self, scheduler: &mut Scheduler, now_ms: u64) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        if self.phase == JoinPhase::Verifying {
            return Ok(JoinStep::AwaitVerification(Box::new(self.verifier_input())));
        }
        // Top the fan-out up first: a child the scheduler re-queued after a
        // failed attempt is not settled, and it gets a new generation before
        // the join can judge the round.
        let batch = self.try_spawn(scheduler, now_ms)?;
        if !batch.is_empty() {
            return Ok(JoinStep::Spawn(batch));
        }
        // The parent has handed out everything it could; from here only results
        // and the two clocks move it.
        if self.phase == JoinPhase::Spawning {
            self.phase = JoinPhase::WaitingChildren;
        }
        if let Some(root) = self.arbitration.root_cause().cloned() {
            let reason = format!("required work failed: {root}");
            let cancelled = self.cancel_siblings(scheduler, &root, now_ms);
            // The scheduler decides the terminal state in memory, exactly as the
            // Accept path does; the executor's `translate` writes it durably. A
            // parent that has not reported its own result yet is still RUNNING
            // and this call is refused for it, which is the same refusal the
            // durable write would produce.
            let _ = scheduler.fail_verification(&self.spec.parent);
            self.phase = JoinPhase::Finished;
            return Ok(JoinStep::Failed {
                root: Some(root),
                cancelled,
                reason,
            });
        }
        // A fatal cascades immediately — the work it invalidates is not worth
        // waiting for. Everything below is a judgement about a *finished* round,
        // so it waits for the round to be finished. A child the policy is
        // retrying is not a failure to escalate over: it is coming back.
        if !self.all_terminal(scheduler) {
            return Ok(JoinStep::Waiting);
        }
        if self.arbitration.requires_escalation() {
            // Fail-closed, and the shape invariant 4 asks for: a required
            // producer that went `Unknown` has no `Fatal` to point at, so the
            // join refuses to name a cause and hands it to a human instead. The
            // join is over either way: re-deciding every tick would re-escalate
            // every tick, and the parent's row stays VERIFYING in both machines.
            self.phase = JoinPhase::Finished;
            return Ok(JoinStep::Escalate {
                reason: format!(
                    "no fatal failure explains this outcome, so no child may be named the \
                     root cause: {}",
                    self.arbitration.report()
                ),
            });
        }
        let aggregation = self.aggregation();
        if !aggregation.missing_required().is_empty() {
            let names: Vec<String> = aggregation
                .missing_required()
                .iter()
                .map(|gap| format!("{}:{}", gap.task_id, gap.reason))
                .collect();
            let _ = scheduler.fail_verification(&self.spec.parent);
            self.phase = JoinPhase::Finished;
            return Ok(JoinStep::Failed {
                root: self.arbitration.root_cause().cloned(),
                cancelled: Vec::new(),
                reason: format!("required outputs are missing: {}", names.join("; ")),
            });
        }
        // The parent's own attempt decides its own row. The join records that it
        // is asking, and stops: `RUNNING -> VERIFYING` belongs to the parent's
        // own worker result through `scheduler/lifecycle.rs`, so a parent that
        // has not reported yet is still `RUNNING` and `finish` will be refused
        // by the scheduler's own gate. That refusal is the honest answer — a
        // join that moved the parent itself would be a second write to one row.
        self.phase = JoinPhase::Verifying;
        Ok(JoinStep::AwaitVerification(Box::new(self.verifier_input())))
    }

    /// Every child has reported, been killed, or was declared absent.
    fn all_terminal(&self, scheduler: &Scheduler) -> bool {
        self.spec
            .children
            .iter()
            .all(|child| child.absent || self.settled(scheduler, child))
    }

    /// Whether a child is done with, for this round.
    ///
    /// "Has a record" is not enough: the scheduler re-queues a child whose
    /// attempt failed and whose policy allows a retry, so a child can have a
    /// record and still be about to run again. The scheduler's own state is the
    /// authority on that, and reading it is what keeps a retrying child from
    /// being mistaken for a settled one.
    ///
    /// `Verifying` counts as settled because a leaf child stops there: it
    /// reported, and the parent — not the child — is what gets verified. A
    /// child that is still `Queued`, `Claimed`, `Running` or `RetryPending` is
    /// not settled, whatever the join's own bookkeeping says.
    fn settled(&self, scheduler: &Scheduler, child: &ChildSlot) -> bool {
        if !self
            .records
            .iter()
            .any(|record| record.task_id() == &child.task_id && record.settled())
        {
            return false;
        }
        matches!(
            scheduler.state_of(&child.task_id),
            Some(TaskState::Verifying)
                | Some(TaskState::Completed)
                | Some(TaskState::Failed)
                | Some(TaskState::Cancelled)
        )
    }

    fn cancel_siblings(
        &mut self,
        scheduler: &mut Scheduler,
        root: &FailureRecord,
        now_ms: u64,
    ) -> Vec<TaskId> {
        let mut cancelled: Vec<TaskId> = Vec::new();
        let mut victims: Vec<TaskId> = self
            .records
            .iter()
            .map(|record| record.task_id().clone())
            .collect();
        victims.extend(self.in_flight.iter().map(|flight| flight.task.clone()));
        for task in victims {
            if task == root.task_id || cancelled.contains(&task) {
                continue;
            }
            let _ = scheduler.cancel_tree(&task, now_ms);
            cancelled.push(task);
        }
        self.in_flight.retain(|flight| flight.task == root.task_id);
        cancelled.sort();
        cancelled
    }

    /// Hand a verdict to the parent. The **only** way this join can end in
    /// `Completed`.
    ///
    /// `Err` here — an unparseable verdict — escalates. It is not a fail: a
    /// coerced fail destroys work and asserts the model said something it did
    /// not. It is not a pass either: that completes a task on a message nobody
    /// read.
    pub fn finish(
        &mut self,
        scheduler: &mut Scheduler,
        verdict: Result<Verdict, VerdictParseError>,
        now_ms: u64,
    ) -> Result<JoinStep, JoinError> {
        if self.phase == JoinPhase::Finished {
            return Err(JoinError::Finished);
        }
        if self.phase != JoinPhase::Verifying {
            return Err(JoinError::NotInPhase {
                want: JoinPhase::Verifying,
                got: self.phase,
            });
        }
        let outcome = match &verdict {
            Ok(verdict) => VerifyOutcome::from_verdict(verdict),
            Err(error) => {
                self.phase = JoinPhase::Finished;
                return Ok(JoinStep::Escalate {
                    reason: format!(
                        "the verdict could not be read ({error}); escalating instead of \
                         guessing a pass or a fail"
                    ),
                });
            }
        };
        match outcome {
            VerifyOutcome::Accept => {
                // The one path to `Completed`, and it is not ours: the boolean
                // is the verifier's and the decision is the scheduler's. A
                // parent that has not reported its own result is still
                // `RUNNING`, and this call is refused for it.
                let state = scheduler.verify(&self.spec.parent, true, now_ms)?;
                self.phase = JoinPhase::Finished;
                if state == TaskState::Completed {
                    Ok(JoinStep::Completed)
                } else {
                    Err(JoinError::Scheduler(SchedulerError::NotVerifying(
                        self.spec.parent.clone(),
                    )))
                }
            }
            VerifyOutcome::Reject { feedback } => Ok(JoinStep::Requeue {
                children: self.requeue(scheduler, &feedback, now_ms),
            }),
            VerifyOutcome::Fatal => {
                let _ = scheduler.verify(&self.spec.parent, false, now_ms)?;
                self.phase = JoinPhase::Finished;
                Ok(JoinStep::Escalate {
                    reason: "the verifier returned no usable answer; a human decides".to_string(),
                })
            }
        }
    }

    /// Re-queue every child with the verifier's message attached to its next
    /// prompt, and reopen the fan-out.
    fn requeue(
        &mut self,
        scheduler: &mut Scheduler,
        feedback: &str,
        now_ms: u64,
    ) -> Vec<ChildPrompt> {
        for prompt in self.prompts.iter_mut() {
            if feedback.trim().is_empty() {
                continue;
            }
            *prompt = prompt.retry_of(feedback);
        }
        // The rejected work is not evidence any more. Drop the records so the
        // next round's aggregation is built from the new attempts only.
        self.records.clear();
        self.arbitration = Arbitration::default();
        // A child that reported sits in `VERIFYING`, and the table has no edge
        // from there back to `QUEUED`. The retry therefore goes through the
        // scheduler's own `verify`: `VERIFYING -> RETRY_PENDING -> QUEUED`, which
        // is bounded by the child's own `max_attempts`. A child whose attempts
        // are spent lands in `FAILED` instead and is not re-queued, so the
        // caller sees in this list exactly which children are coming back.
        for child in self.spec.children.iter() {
            if child.absent {
                continue;
            }
            if scheduler.state_of(&child.task_id) == Some(TaskState::Verifying) {
                let _ = scheduler.verify(&child.task_id, false, now_ms);
            }
        }
        // The children are *queued* in the scheduler, not in flight. Leaving
        // them out of `in_flight` is what leaves room to re-dispatch them: they
        // get an `InFlight` entry — and a run clock — at the moment they are
        // actually dispatched, which is the only honest origin for that clock.
        self.in_flight.clear();
        self.phase = JoinPhase::WaitingChildren;
        self.clock.touch(now_ms);
        self.stall = StallCounter::new(self.spec.stall_limit);
        self.prompts
            .iter()
            .filter(|prompt| scheduler.state_of(&prompt.task_id) == Some(TaskState::Queued))
            .cloned()
            .collect()
    }

    /// Attach the parent's claims to the next verifier input.
    pub fn set_claims(&mut self, claims: Vec<Claim>) {
        self.claims = claims;
        self.arbitration = self.arbitrate_now();
    }

    fn arbitrate_now(&self) -> Arbitration {
        arbitrate(&self.records, &self.aggregation())
    }

    fn require_in_flight(&self, task: &TaskId) -> Result<(), JoinError> {
        if self
            .spec
            .children
            .iter()
            .any(|child| &child.task_id == task)
        {
            Ok(())
        } else {
            Err(JoinError::NotAChild(task.clone()))
        }
    }

    fn index_of(&self, task: &TaskId) -> usize {
        self.spec
            .children
            .iter()
            .position(|child| &child.task_id == task)
            .unwrap_or(usize::MAX)
    }

    fn prompt_for(&self, task: &TaskId) -> Option<&ChildPrompt> {
        self.prompts.iter().find(|prompt| &prompt.task_id == task)
    }

    /// Any child event resets the idle clock. A run that is only quiet because
    /// the executor is not ticking is a different problem from a run whose
    /// children have gone silent, and conflating them is what makes a single
    /// timeout useless.
    fn touch(&mut self, now_ms: u64) {
        self.clock.touch(now_ms);
    }

    fn sort_records(&mut self) {
        self.records
            .sort_by_key(|record| (record.index(), record.task_id().clone()));
    }
}

/// The recovery action the scheduler already decided, read back off the machine.
///
/// This is the whole difference between [`ParentJoin::submit`] and
/// [`ParentJoin::submit_recorded`], and it is a difference of authority rather
/// than of plumbing: the first call asks the scheduler and uses the answer, the
/// second reads the answer the scheduler has already written. Recomputing it
/// from the status and an attempt count would be a second lifecycle table.
fn recorded_action(scheduler: &Scheduler, task: &TaskId) -> RecoveryAction {
    match scheduler.state_of(task) {
        // A reported success sits in `Verifying` until somebody verifies it, and
        // a verified task stays there as a terminal-adjacent claim. Both mean the
        // same thing to arbitration: the outcome is understood and absorbed.
        Some(TaskState::Verifying) | Some(TaskState::Completed) => RecoveryAction::AcceptPartial,
        // Only a state the machine called terminal says the branch is dead. A
        // retry lands in `Queued` or `Running` again and is not one.
        Some(TaskState::Failed) => RecoveryAction::FailParent,
        Some(TaskState::Cancelled) => RecoveryAction::SkipOptional,
        _ => RecoveryAction::Retry,
    }
}

#[cfg(test)]
#[path = "parent_tests.rs"]
mod tests;
