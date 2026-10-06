//! Latency probe for the tool batch: is the batch cost linear in the number of
//! calls?
//!
//! This module exists to make one claim falsifiable instead of assumed: that
//! `execute_tool_batch` charges a model turn `N x per-call latency` for a batch
//! of `N` calls, because it dispatches them one at a time. The claim is easy to
//! believe and easy to get wrong, so it is measured here against a
//! [`ToolDispatch`] that sleeps a fixed time per call and records the order it
//! was called in.
//!
//! ## What this probe does and does not license
//!
//! It reports a *lower bound* on wall time (`N x sleep`), not a model of real
//! tool latency. It exists to answer two narrow questions:
//!
//! 1. Does the batch serialize dispatch, or does it already overlap calls?
//! 2. If it serializes, is the order the order the model asked for?
//!
//! Answer (2) matters more than it looks. [`super::execute_tool_batch`] makes
//! three decisions that are only correct if a call can observe what the calls
//! before it did: the duplicate window is invalidated by the first effectful
//! call, the P21.2 mutation gate reads the hash an earlier `read_file`
//! published into the working set, and the budget verdict is recomputed against
//! a revision counter that only advances in call order. Overlapping dispatch
//! would break all three at once. [`batch_dispatch_order_is_the_model_order`]
//! pins the order down so a future parallelization has to answer for it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use wind_kernel::{
    Clock, IdKind, IdSource, OperationId, RuntimeError, SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_model::domain::CancelToken;
use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, SideEffectClass, ToolOutput, ToolResult,
};

use super::*;
use crate::domain::agent::AgentConfig;
use crate::domain::turn_state::TurnSnapshot;
use crate::execution::duplicate_calls::DuplicatePolicy;
use crate::execution::working_set_tracker::WorkingSetTracker;
use crate::facade::AgentRuntime;
use crate::ports::context_port::ContextAgentState;
use crate::ports::turn_repository::ModelToolCall;

/// A dispatch that costs `sleep` per call and remembers the order it saw.
struct SleepingDispatch {
    sleep: Duration,
    /// Tool call ids in the order `dispatch_call` was entered.
    order: Mutex<Vec<String>>,
    /// Tool names in dispatch order, so the probe can prove a mutation and the
    /// read that fed it did not swap.
    names: Mutex<Vec<String>>,
    entered: AtomicUsize,
}

impl SleepingDispatch {
    fn new(sleep: Duration) -> Self {
        Self {
            sleep,
            order: Mutex::new(Vec::new()),
            names: Mutex::new(Vec::new()),
            entered: AtomicUsize::new(0),
        }
    }

    fn order(&self) -> Vec<String> {
        self.order.lock().expect("dispatch order").clone()
    }

    fn names(&self) -> Vec<String> {
        self.names.lock().expect("dispatch names").clone()
    }

    fn entered(&self) -> usize {
        self.entered.load(Ordering::SeqCst)
    }
}

impl ToolDispatch for SleepingDispatch {
    fn tool_schemas(&self) -> Vec<wind_model::domain::ToolSchema> {
        Vec::new()
    }

    fn tool_effect_class(&self, tool_name: &str) -> Option<(SideEffectClass, bool)> {
        // The classification the production registry reports: reads are
        // read-only in-process, mutations write the workspace, and `exec`
        // spawns a process. Getting this wrong would make the probe measure a
        // different batch shape than the loop really sees.
        match tool_name {
            "read_file" | "read_files" | "search_files" | "read_symbol" => {
                Some((SideEffectClass::ReadOnly, false))
            }
            "write_file" | "edit_file" | "apply_patch" => {
                Some((SideEffectClass::WorkspaceMutation, false))
            }
            "exec" => Some((SideEffectClass::Process, true)),
            _ => None,
        }
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        _session_id: &SessionId,
        _workspace: &dyn WorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        self.order
            .lock()
            .expect("dispatch order")
            .push(call.tool_call_id.as_str().to_string());
        self.names
            .lock()
            .expect("dispatch names")
            .push(call.tool_name.clone());
        // The cost the probe is measuring: one tool's latency.
        std::thread::sleep(self.sleep);
        if call
            .normalized_arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
            == Some("missing.rs")
        {
            return Err(RuntimeError::new(
                ErrorCode::Internal,
                "read failed",
                "corr_probe",
            ));
        }
        Ok(ToolDispatchOutcome::Completed(ToolResult {
            tool_call_id: call.tool_call_id.clone(),
            attempt_id: "att_probe".to_string(),
            execution_outcome: ExecutionOutcome::Succeeded,
            effect_status: if matches!(
                call.tool_name.as_str(),
                "write_file" | "edit_file" | "apply_patch" | "exec"
            ) {
                EffectStatus::Committed
            } else {
                EffectStatus::NotApplied
            },
            output: ToolOutput {
                summary: format!("{} ok", call.tool_name),
                artifact_refs: Vec::new(),
                data: Some(json!({"content_hash": "hash_probe"})),
            },
            evidence: Vec::new(),
            error: None,
        }))
    }

    fn resume_operation(
        &self,
        _operation_id: &OperationId,
        _workspace: &dyn WorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        unreachable!("the probe never suspends a batch")
    }
}

// ------------------------------------------------------------------ fixtures

struct ProbeWorkspace;

impl WorkspaceContext for ProbeWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        Box::leak(Box::new(
            WorkspaceId::new("wsp_probe").expect("probe workspace id"),
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct FixedIds;

impl IdSource for FixedIds {
    fn next_id(&self, _kind: IdKind) -> String {
        "id_probe".to_string()
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_seconds(1_800_000_000).expect("probe timestamp")
    }
}

fn call(id: &str, tool_name: &str, arguments: serde_json::Value) -> ModelToolCall {
    ModelToolCall {
        call_id: id.to_string(),
        request_id: "mreq_probe".to_string(),
        turn_id: TurnId::new("trn_probe").expect("probe turn id"),
        provider_call_id: Some(id.to_string()),
        tool_name: tool_name.to_string(),
        arguments_json: arguments.to_string(),
        status: "validated".to_string(),
        created_at: Timestamp::from_unix_seconds(1_800_000_000).expect("probe timestamp"),
    }
}

/// `n` distinct read-only calls, so duplicate suppression never fires and every
/// call really reaches dispatch.
fn read_batch(n: usize) -> Vec<ModelToolCall> {
    (0..n)
        .map(|index| {
            call(
                &format!("tl_read_{index}"),
                "read_file",
                json!({"path": format!("src/file_{index}.rs")}),
            )
        })
        .collect()
}

/// Runs one batch to completion and reports how long it took.
fn measure(dispatch: &SleepingDispatch, calls: &[ModelToolCall]) -> (Duration, ToolBatchState) {
    let (elapsed, state) = measure_with_gate(dispatch, calls, None);
    (elapsed, state)
}

/// The same batch, with the P21.2 gate wired in so a mutation can be
/// adjudicated against what earlier calls in the batch observed.
fn measure_with_gate(
    dispatch: &SleepingDispatch,
    calls: &[ModelToolCall],
    gate: Option<&dyn crate::ports::mutation_gate::MutationGatePort>,
) -> (Duration, ToolBatchState) {
    let runtime = probe_runtime();
    let request = ToolBatchRequest {
        turn_id: &TurnId::new("trn_probe").expect("probe turn id"),
        session_id: &SessionId::new("ses_probe").expect("probe session id"),
        workspace: &ProbeWorkspace,
        cancel: &CancelToken::new(),
        calls,
        budget: &CodingBudget::default(),
        task: "probe",
        phase: ContextAgentState::Implement,
        failure: false,
        mutation_gate: gate,
    };
    let mut state = ToolBatchState {
        tool_calls_used: 0,
        last_progress_tool_call: 0,
        tool_budget_progress_mark: 0,
        effects_observed: false,
        duplicate_calls: 0,
        effect_revision: 0,
        mutations: 0,
        blocked_mutations: 0,
        stale_evidence_blocks: 0,
    };
    let mut duplicates = DuplicatePolicy::new(true, 16);
    let mut tracker = WorkingSetTracker::new(true, 32);
    let started = Instant::now();
    let exit = execute_tool_batch(
        runtime.as_ref(),
        dispatch,
        &request,
        &mut state,
        &mut duplicates,
        &mut tracker,
    )
    .expect("the probe batch runs");
    let elapsed = started.elapsed();
    assert!(
        exit.is_none(),
        "the probe batch must run every call, got an early exit"
    );
    (elapsed, state)
}

#[test]
fn successful_distinct_reads_cross_the_soft_limit() {
    let dispatch = SleepingDispatch::new(Duration::ZERO);
    let (_, state) = measure(&dispatch, &read_batch(25));
    assert_eq!(dispatch.entered(), 25);
    assert_eq!(state.last_progress_tool_call, 25);
    assert!(!state.effects_observed);
}

#[test]
fn one_failed_or_duplicate_read_does_not_erase_a_productive_batch() {
    for duplicate in [false, true] {
        let dispatch = SleepingDispatch::new(Duration::ZERO);
        let mut calls = read_batch(19);
        calls.push(if duplicate {
            calls[18].clone()
        } else {
            call("tl_missing", "read_file", json!({"path": "missing.rs"}))
        });
        calls.push(call(
            "tl_recovery",
            "read_file",
            json!({"path": "recovery.rs"}),
        ));
        let (_, state) = measure(&dispatch, &calls);
        assert_eq!(state.tool_calls_used, 21);
        assert_eq!(state.last_progress_tool_call, 21);
        assert_eq!(state.duplicate_calls, u32::from(duplicate));
        assert_eq!(dispatch.entered(), if duplicate { 20 } else { 21 });
    }
}

#[test]
fn read_progress_survives_batch_boundaries_but_duplicates_and_ceiling_stop() {
    let runtime = probe_runtime();
    let dispatch = SleepingDispatch::new(Duration::ZERO);
    let budget = CodingBudget {
        max_tool_calls: 2,
        ..CodingBudget::default()
    };
    let turn = TurnId::new("trn_probe").unwrap();
    let session = SessionId::new("ses_probe").unwrap();
    let cancel = CancelToken::new();
    let mut state = ToolBatchState {
        tool_calls_used: 0,
        last_progress_tool_call: 0,
        tool_budget_progress_mark: 0,
        effects_observed: false,
        duplicate_calls: 0,
        effect_revision: 0,
        mutations: 0,
        blocked_mutations: 0,
        stale_evidence_blocks: 0,
    };
    let mut duplicates = DuplicatePolicy::new(true, 16);
    let mut tracker = WorkingSetTracker::new(true, 32);
    let batches = read_batch(8);
    for (index, row) in batches.iter().enumerate() {
        let request = ToolBatchRequest {
            turn_id: &turn,
            session_id: &session,
            workspace: &ProbeWorkspace,
            cancel: &cancel,
            calls: std::slice::from_ref(row),
            budget: &budget,
            task: "inspect source",
            phase: ContextAgentState::Implement,
            failure: false,
            mutation_gate: None,
        };
        let exit = execute_tool_batch(
            runtime.as_ref(),
            &dispatch,
            &request,
            &mut state,
            &mut duplicates,
            &mut tracker,
        )
        .unwrap();
        assert_eq!(exit.is_some(), index == 7);
    }
    assert_eq!(dispatch.entered(), 7, "the hard ceiling remains finite");

    state.tool_calls_used = 1;
    state.last_progress_tool_call = 1;
    state.tool_budget_progress_mark = 0;
    let repeated = [batches[0].clone(), batches[0].clone()];
    let request = ToolBatchRequest {
        turn_id: &turn,
        session_id: &session,
        workspace: &ProbeWorkspace,
        cancel: &cancel,
        calls: &repeated,
        budget: &budget,
        task: "inspect source",
        phase: ContextAgentState::Implement,
        failure: false,
        mutation_gate: None,
    };
    let exit = execute_tool_batch(
        runtime.as_ref(),
        &dispatch,
        &request,
        &mut state,
        &mut duplicates,
        &mut tracker,
    )
    .unwrap();
    assert!(
        exit.is_none(),
        "the previous successful batch grants one batch of credit"
    );
    assert_eq!(state.duplicate_calls, 2);
    let exit = execute_tool_batch(
        runtime.as_ref(),
        &dispatch,
        &request,
        &mut state,
        &mut duplicates,
        &mut tracker,
    )
    .unwrap();
    assert!(matches!(exit, Some(ToolBatchExit::BudgetExhausted { .. })));
    assert_eq!(
        dispatch.entered(),
        7,
        "duplicate reads never buy more calls"
    );
}

/// The minimum an `AgentRuntime` the tool step can run against: the batch only
/// ever calls `append_tool_result_message`, so the repository answers `turn`,
/// `max_message_ordinal` and `insert_message`, and the rest of the port is
/// unreachable from this path.
fn probe_runtime() -> Arc<AgentRuntime> {
    Arc::new(AgentRuntime::new(
        Arc::new(ProbeRepository::default()),
        Arc::new(ProbeSessions),
        Arc::new(ProbeEvents),
        Arc::new(ProbeModel),
        Arc::new(ProbeContext),
        Arc::new(FixedIds),
        Arc::new(FixedClock),
        AgentConfig {
            model_id: "probe/model".to_string(),
            ..AgentConfig::default()
        },
    ))
}

#[derive(Default)]
struct ProbeRepository {
    ordinal: AtomicUsize,
}

impl crate::ports::turn_repository::TurnRepository for ProbeRepository {
    fn turn(&self, _turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
        Ok(Some(TurnSnapshot {
            session_id: SessionId::new("ses_probe").expect("probe session id"),
            state: crate::domain::state::TurnState::Running,
            execution_phase: None,
            cancel_requested: false,
        }))
    }

    fn max_message_ordinal(&self, _turn_id: &TurnId) -> Result<Option<u64>, RuntimeError> {
        Ok(None)
    }

    fn insert_message(
        &self,
        _message: crate::ports::turn_repository::TurnMessage,
    ) -> Result<(), RuntimeError> {
        self.ordinal.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn max_turn_ordinal(&self, _session_id: &SessionId) -> Result<u64, RuntimeError> {
        unimplemented!("the probe never opens a turn")
    }
    fn turn_messages(
        &self,
        _turn_id: &TurnId,
    ) -> Result<Vec<crate::ports::turn_repository::TurnMessage>, RuntimeError> {
        unimplemented!("the probe never reads history")
    }
    fn session_messages(
        &self,
        _session_id: &SessionId,
        _limit: u64,
    ) -> Result<Vec<crate::ports::turn_repository::TurnMessage>, RuntimeError> {
        unimplemented!("the probe never reads history")
    }
    fn tool_calls_for_turn(&self, _turn_id: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError> {
        unimplemented!("the probe never re-reads tool calls")
    }
    fn tool_calls_for_request(
        &self,
        _request_id: &str,
    ) -> Result<Vec<ModelToolCall>, RuntimeError> {
        unimplemented!("the probe never re-reads tool calls")
    }
    fn nonterminal_requests(
        &self,
    ) -> Result<Vec<crate::ports::turn_repository::ModelRequestInfo>, RuntimeError> {
        unimplemented!("the probe has no requests")
    }
    fn verification_run_count(&self, _turn_id: &TurnId) -> Result<u32, RuntimeError> {
        unimplemented!("the probe runs no verification")
    }
    fn start_model_step(
        &self,
        _request: crate::ports::turn_repository::StartModelStepRequest,
    ) -> Result<crate::ports::turn_repository::StartModelStepResult, RuntimeError> {
        unimplemented!("the probe makes no model step")
    }
    fn dispatch_model_step(
        &self,
        _request: crate::ports::turn_repository::DispatchModelStepRequest,
    ) -> Result<crate::ports::turn_repository::DispatchModelStepResult, RuntimeError> {
        unimplemented!("the probe makes no model step")
    }
    fn complete_response(
        &self,
        _request: crate::ports::turn_repository::CompleteResponseRequest,
    ) -> Result<crate::ports::turn_repository::CommitResult, RuntimeError> {
        unimplemented!("the probe commits no response")
    }
    fn fail_response(
        &self,
        _request: crate::ports::turn_repository::FailResponseRequest,
    ) -> Result<crate::ports::turn_repository::CommitResult, RuntimeError> {
        unimplemented!("the probe fails no response")
    }
    fn finalize_turn(
        &self,
        _request: crate::ports::turn_repository::FinalizeTurnRequest,
    ) -> Result<crate::ports::turn_repository::FinalizeTurnResult, RuntimeError> {
        unimplemented!("the probe finalizes nothing")
    }
    fn set_turn_phase(
        &self,
        _request: crate::ports::turn_repository::SetPhaseRequest,
    ) -> Result<crate::ports::turn_repository::SetPhaseResult, RuntimeError> {
        unimplemented!("the probe sets no phase")
    }
    fn clear_turn_hold(
        &self,
        _request: crate::ports::turn_repository::ClearHoldRequest,
    ) -> Result<crate::ports::turn_repository::ClearHoldResult, RuntimeError> {
        unimplemented!("the probe clears no hold")
    }
    fn interrupt_request(
        &self,
        _request: crate::ports::turn_repository::InterruptRequestRequest,
    ) -> Result<crate::ports::turn_repository::InterruptRequestResult, RuntimeError> {
        unimplemented!("the probe interrupts nothing")
    }
    fn start_verification_run(
        &self,
        _run: crate::ports::turn_repository::VerificationRun,
    ) -> Result<(), RuntimeError> {
        unimplemented!("the probe runs no verification")
    }
    fn finish_verification_run(
        &self,
        _verification_id: &str,
        _state: crate::domain::state::VerificationState,
        _result_json: &str,
        _finished_at: Timestamp,
    ) -> Result<(), RuntimeError> {
        unimplemented!("the probe runs no verification")
    }
}

struct ProbeSessions;

impl crate::ports::session_reader::SessionReader for ProbeSessions {
    fn session(
        &self,
        _session_id: &SessionId,
    ) -> Result<Option<crate::ports::session_reader::SessionSnapshot>, RuntimeError> {
        unimplemented!("the probe never reads a session")
    }
}

struct ProbeEvents;

impl crate::ports::event_publisher::EventPublisher for ProbeEvents {
    fn publish(&self, _pointers: &[crate::events::EventPointer]) {}
}

struct ProbeModel;

impl crate::ports::model_port::ModelPort for ProbeModel {
    fn resolve(
        &self,
        _model_id: &str,
    ) -> Result<crate::ports::model_port::ResolvedModelInfo, RuntimeError> {
        unimplemented!("the probe never calls a model")
    }
    fn instance_id_for_model(&self, _model_id: &str) -> Option<String> {
        None
    }
    fn pricing(&self, _model_id: &str) -> Option<crate::ports::model_port::PricingInfo> {
        None
    }
    fn stream(
        &self,
        _request: &wind_model::domain::ModelRequest,
        _consumer: &mut dyn crate::ports::model_port::ModelStreamConsumer,
        _cancel: &CancelToken,
    ) -> Result<crate::ports::model_port::ModelOutcome, crate::ports::model_port::ModelError> {
        unimplemented!("the probe never calls a model")
    }
}

struct ProbeContext;

impl crate::ports::context_port::ContextPort for ProbeContext {
    fn build(
        &self,
        _request: crate::ports::context_port::ContextRequest,
    ) -> Result<crate::ports::context_port::BuiltContextView, RuntimeError> {
        unimplemented!("the probe never builds context")
    }
}

// -------------------------------------------------------------------- tests

/// The falsifier for the premise this task started from. A dispatch that
/// overlaps its calls would finish a batch of `N` sleeps in about one sleep;
/// a serial one needs `N`. Measuring beats reading the `for` loop, because the
/// loop is what a parallelization would change.
#[test]
fn a_batch_of_tool_calls_costs_the_sum_of_their_latencies() {
    let sleep = Duration::from_millis(40);
    let mut samples = Vec::new();
    for count in [1usize, 2, 4, 8] {
        let dispatch = SleepingDispatch::new(sleep);
        let calls = read_batch(count);
        let (elapsed, state) = measure(&dispatch, &calls);
        assert_eq!(
            state.tool_calls_used, count as u32,
            "every call counts against the budget, dispatched or not"
        );
        assert_eq!(
            dispatch.entered(),
            count,
            "distinct reads must all reach dispatch"
        );
        let floor = sleep * count as u32;
        assert!(
            elapsed >= floor,
            "batch of {count} x {sleep:?} finished in {elapsed:?}, \
             which is under the {floor:?} a serial loop cannot beat"
        );
        samples.push((count, elapsed));
    }
    // Printed so the baseline is a number in the log, not a claim in a comment.
    for (count, elapsed) in &samples {
        println!(
            "[tool-batch-latency] {count} calls x {sleep:?} -> {elapsed:?} \
             (per-call {:?}/call)",
            *elapsed / *count as u32
        );
    }
    // Doubling the batch must not be free. If this ever holds, dispatch already
    // overlaps and the whole premise of a parallelization is void.
    let (small, small_elapsed) = samples[samples.len() - 2];
    let (large, large_elapsed) = samples[samples.len() - 1];
    assert!(
        large_elapsed > small_elapsed,
        "a batch of {large} calls ({large_elapsed:?}) did not cost more than a \
         batch of {small} ({small_elapsed:?}); the batch is not linear in N"
    );
}

/// Dispatch order is the model's order, and that is load-bearing rather than
/// incidental: the mutation gate reads a hash an earlier `read_file` published
/// into the working set, and the duplicate window is invalidated by the first
/// effectful call. A batch whose order is scrambled would let a mutation be
/// adjudicated against a workspace state that had not been read yet.
#[test]
fn batch_dispatch_order_is_the_model_order() {
    let dispatch = SleepingDispatch::new(Duration::from_millis(1));
    let calls = vec![
        call("tl_a", "read_file", json!({"path": "src/a.rs"})),
        call("tl_b", "edit_file", json!({"path": "src/a.rs"})),
        call("tl_c", "read_file", json!({"path": "src/b.rs"})),
        call("tl_d", "write_file", json!({"path": "src/b.rs"})),
    ];
    let expected: Vec<String> = calls.iter().map(|row| row.call_id.clone()).collect();
    let (_, state) = measure(&dispatch, &calls);
    assert_eq!(
        dispatch.order(),
        expected,
        "the batch must dispatch in the order the model asked for"
    );
    assert_eq!(
        dispatch.names(),
        vec!["read_file", "edit_file", "read_file", "write_file"],
        "a read and the mutation it feeds must not swap"
    );
    // The two mutation calls advanced the revision twice, in order.
    assert_eq!(
        state.effect_revision, 2,
        "one revision per effectful call, so a cached verification stays valid \
         only while the revision holds"
    );
    assert!(state.effects_observed);
}

/// The read cache is invalidated by the first effectful call, which is why two
/// identical reads either side of a write are not duplicates of each other.
/// This is the invariant that makes read-only grouping safe and global
/// parallelization unsafe, so it is pinned here rather than left as a comment.
#[test]
fn an_effectful_call_invalidates_the_read_cache_in_order() {
    let dispatch = SleepingDispatch::new(Duration::from_millis(1));
    let calls = vec![
        call("tl_first", "read_file", json!({"path": "src/a.rs"})),
        call(
            "tl_write",
            "write_file",
            json!({"path": "src/a.rs", "content": "x"}),
        ),
        // Identical to the first call. The write between them makes this a
        // fresh read, not a duplicate.
        call("tl_again", "read_file", json!({"path": "src/a.rs"})),
    ];
    let (_, state) = measure(&dispatch, &calls);
    assert_eq!(
        state.duplicate_calls, 0,
        "a read after a write must not be suppressed as a duplicate"
    );
    assert_eq!(dispatch.entered(), 3, "all three calls dispatch");
}

/// A gate that behaves like the real one on the one question this probe asks:
/// may a mutation dispatch, given what the working set knows about its target?
/// It allows only a target an earlier call in this batch actually observed, and
/// records the requests so the test can read what it was told.
struct ObserveBeforeMutateGate {
    seen: Mutex<Vec<MutationGateRequest>>,
}

impl ObserveBeforeMutateGate {
    fn new() -> Self {
        Self {
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<MutationGateRequest> {
        self.seen.lock().expect("gate requests").clone()
    }
}

impl crate::ports::mutation_gate::MutationGatePort for ObserveBeforeMutateGate {
    fn gate(&self, request: &MutationGateRequest) -> Result<MutationVerdict, RuntimeError> {
        self.seen
            .lock()
            .expect("gate requests")
            .push(request.clone());
        // The real gate's FreshHash requirement: the runtime must know the
        // target's current content, which only a prior read can supply.
        if request.observed && request.observed_hash.is_some() {
            return Ok(MutationVerdict::Allow {
                impact: vec!["probe: target hash known".to_string()],
            });
        }
        Ok(MutationVerdict::Block {
            reason: "probe: target was never read in this batch".to_string(),
            missing: vec![crate::ports::mutation_gate::GateRequirement::FreshHash],
        })
    }
}

/// The load-bearing reason a batch cannot be reordered, stated as a test rather
/// than a comment. A `read_file` and the `edit_file` that depends on it sit in
/// the *same* batch, and the gate verdict for the edit is only `Allow` because
/// the read already published the path's hash into the working set
/// (`tracker.observed_file` at the call site). Dispatch the two concurrently
/// and the edit can be adjudicated against a target nobody has read yet — the
/// model is then told to "read the target first" for a read it already asked
/// for and that already ran.
#[test]
fn a_mutation_is_adjudicated_against_a_read_from_the_same_batch() {
    let dispatch = SleepingDispatch::new(Duration::from_millis(1));
    let gate = ObserveBeforeMutateGate::new();
    let calls = vec![
        call("tl_read", "read_file", json!({"path": "src/a.rs"})),
        call(
            "tl_edit",
            "edit_file",
            json!({"path": "src/a.rs", "symbol": "main"}),
        ),
    ];
    let (_, state) = measure_with_gate(&dispatch, &calls, Some(&gate));

    let requests = gate.seen();
    assert_eq!(requests.len(), 1, "only the mutation is adjudicated");
    assert!(
        requests[0].observed && requests[0].observed_hash.is_some(),
        "the gate was asked about a target it had never seen read, so the \
         ordering dependency is not the one this test claims: {:?}",
        requests[0]
    );
    assert_eq!(
        state.mutations, 1,
        "the edit was allowed because the read in the same batch ran first"
    );
    assert_eq!(
        state.blocked_mutations, 0,
        "a mutation fed by an earlier read in the same batch must not be blocked"
    );
    assert_eq!(
        dispatch.order(),
        vec!["tl_read".to_string(), "tl_edit".to_string()],
        "the read must reach dispatch before the edit that consumes its hash"
    );
}

/// The same batch with the read *after* the mutation. The gate now blocks,
/// because nothing observed the target yet. Two batches that differ only in
/// call order land on opposite verdicts, which is what makes order part of the
/// contract rather than an implementation detail.
#[test]
fn reversing_the_read_and_the_mutation_changes_the_gate_verdict() {
    let dispatch = SleepingDispatch::new(Duration::from_millis(1));
    let gate = ObserveBeforeMutateGate::new();
    let calls = vec![
        call(
            "tl_edit",
            "edit_file",
            json!({"path": "src/a.rs", "symbol": "main"}),
        ),
        call("tl_read", "read_file", json!({"path": "src/a.rs"})),
    ];
    let (_, state) = measure_with_gate(&dispatch, &calls, Some(&gate));

    assert_eq!(
        state.blocked_mutations, 1,
        "with no prior read the gate must block, so the verdict really does \
         depend on intra-batch order"
    );
    assert_eq!(
        state.mutations, 0,
        "a blocked mutation never reaches the tool runtime"
    );
    assert_eq!(
        dispatch.order(),
        vec!["tl_read".to_string()],
        "only the read dispatched; the mutation was gated before dispatch"
    );
}
