//! G5.1/G5.2: the deadline probe — a turn that runs out of wall clock gets one
//! bounded verification probe before it is failed.
//!
//! Before this, `execution_loop.rs` reached `self.fail` the moment the wall
//! clock ran out, so a turn that was one tool call short of a green check
//! reported FAILED and its evidence went with it. The bench saw exactly that:
//! a trial that had done the work and had time only to be judged, thrown away.
//!
//! Every test here drives the real `CodingLoop` over in-memory ports, the same
//! way `request_liveness.rs` does, so the arm that fires is the arm production
//! takes. The claims pinned are:
//!
//! * a passing probe completes the turn and is counted in `verification_runs`;
//! * every other arm keeps the wall-clock reason the operator has always seen;
//! * the probe is bounded, and a cancellation underneath it ends it early;
//! * the probe runs at most once, and runs the *same* plan the completion path
//!   would have run.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wind_agent::ports::model_port::{
    AttemptSummary, ModelError, ModelOutcome, ModelPort, ModelStreamConsumer, PricingInfo,
    ResolvedModelInfo,
};
use wind_agent::ports::turn_repository::{
    ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
    DispatchModelStepRequest, DispatchModelStepResult, FailOutcome, FailResponseRequest,
    FinalizeTurnRequest, FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult,
    ModelRequestInfo, ModelToolCall, SetPhaseRequest, SetPhaseResult, StartModelStepRequest,
    StartModelStepResult, TurnMessage, TurnRepository, VerificationRun,
};
use wind_agent::{
    AgentConfig, AgentRuntime, BuiltContextView, CodingBudget, CodingLoop, CodingOutcome,
    CodingReport, ContextPort, ContextRequest, EventPointer, EventPublisher, NullConsumer,
    SessionReader, SessionRunState, SessionSnapshot, ToolDispatch, ToolDispatchOutcome,
    TransitionIntent, TransitionResult, TurnMessage as AgentTurnMessage, TurnOutcome, TurnPhase,
    TurnSnapshot, TurnState, TurnStateMachine, VerificationCheckResult, VerificationCriterion,
    VerificationMode, VerificationRequest, VerificationResult, VerificationState,
    VerificationTarget, VerificationTargetPort, VerifierPort, WorkspaceContext,
};
use wind_kernel::{
    Clock, CorrelationId, ErrorCode, EventId, IdKind, IdSource, OperationId, RuntimeError,
    SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderMetadata, ToolSchema,
};
use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, SideEffectClass, ToolOutput, ToolResult,
};

const CORRELATION: &str = "corr_probe";

fn session() -> SessionId {
    SessionId::new("ses_probe").expect("session id")
}

fn turn() -> TurnId {
    TurnId::new("trn_probe").expect("turn id")
}

fn correlation() -> CorrelationId {
    CorrelationId::new(CORRELATION).expect("correlation id")
}

fn now() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).expect("timestamp")
}

fn err(message: &str) -> RuntimeError {
    RuntimeError::new(ErrorCode::Internal, message, CORRELATION)
}

/// The wall clock the loop stops with. Pinned rather than imported so a change
/// to that message breaks these tests loudly — the operator-visible reason is
/// the thing every non-passing arm has to preserve.
const WALL_CLOCK_REASON: &str = "wall-clock budget exhausted";

// ---------------------------------------------------------------- fake model

/// The one answer this fixture gives. What decides a step is not the *content*
/// of the response but how long it occupies: a turn that spends wall clock in
/// the model is a turn that can be out of time, and that is the condition every
/// test here is about. The tool call the loop dispatches comes from the
/// repository, not from here.
struct FakeModel {
    /// Wall clock one step occupies, so the next iteration is genuinely out.
    delay_ms: u64,
    calls: AtomicU32,
}

impl FakeModel {
    fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms,
            calls: AtomicU32::new(0),
        }
    }

    fn call_count(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ModelPort for FakeModel {
    fn resolve(&self, model_id: &str) -> Result<ResolvedModelInfo, RuntimeError> {
        Ok(ResolvedModelInfo {
            model_id: model_id.to_string(),
            provider_id: "fake".to_string(),
            provider_model_id: "fake/v1".to_string(),
            context_limit: Some(128_000),
        })
    }

    fn instance_id_for_model(&self, _model_id: &str) -> Option<String> {
        Some("fake-1".to_string())
    }

    fn pricing(&self, _model_id: &str) -> Option<PricingInfo> {
        None
    }

    fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn ModelStreamConsumer,
        _cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.delay_ms));
        }
        let attempt = AttemptSummary {
            instance_id: "fake-1".to_string(),
            model_id: request.model.clone(),
            provider_id: "fake".to_string(),
            attempt: 1,
            committed: false,
            error: None,
            elapsed_ms: 1,
            fallback: false,
        };
        consumer
            .on_event(&ModelStreamEvent::TextDelta {
                text: "working".to_string(),
            })
            .map_err(|error| ModelError {
                error,
                committed: false,
                commitment_reason: None,
                attempts: Vec::new(),
            })?;
        Ok(ModelOutcome {
            response: ModelResponse {
                request_id: request.request_id.clone(),
                text: "working".to_string(),
                reasoning: String::new(),
                tool_calls: Vec::new(),
                structured_output: None,
                usage: Default::default(),
                finish_reason: FinishReason::Stop,
                provider: ProviderMetadata {
                    provider: "fake".to_string(),
                    model_id: request.model.clone(),
                    provider_model_id: "fake/v1".to_string(),
                    provider_request_id: None,
                    raw_finish_reason: None,
                    extra: Default::default(),
                },
                commitment: CommitmentState::Committed {
                    reason: CommitmentReason::UserVisibleContent,
                    at: now(),
                },
                started_at: now(),
                finished_at: now(),
            },
            instance_id: "fake-1".to_string(),
            attempts: vec![attempt],
            committed: true,
        })
    }
}

// ------------------------------------------------------------- in-memory repo

struct Memory {
    turn: Mutex<TurnSnapshot>,
    messages: Mutex<Vec<TurnMessage>>,
    turn_history: Mutex<Vec<TurnState>>,
    events: Mutex<Vec<String>>,
    /// The tool call the model proposed, so the loop can dispatch it.
    tool_calls: Mutex<Vec<ModelToolCall>>,
    sequence: AtomicU32,
    /// P2.3: make the completion's compare-and-set lose, as it does when a
    /// concurrent writer made the turn terminal between the step starting and
    /// the answer being committed.
    commit_refused: AtomicBool,
}

impl Memory {
    fn new() -> Self {
        Self {
            turn: Mutex::new(TurnSnapshot {
                session_id: session(),
                state: TurnState::Running,
                execution_phase: Some(TurnPhase::WaitingModel),
                cancel_requested: false,
            }),
            messages: Mutex::new(Vec::new()),
            turn_history: Mutex::new(vec![TurnState::Running]),
            events: Mutex::new(Vec::new()),
            tool_calls: Mutex::new(Vec::new()),
            sequence: AtomicU32::new(0),
            commit_refused: AtomicBool::new(false),
        }
    }

    fn push_event(&self, kind: &str) -> EventPointer {
        self.events.lock().expect("events").push(kind.to_string());
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst) as u64 + 1;
        EventPointer {
            event_id: EventId::new(format!("evt_{sequence}")).expect("event id"),
            session_id: session(),
            sequence,
        }
    }

    fn kinds(&self) -> Vec<String> {
        self.events.lock().expect("events").clone()
    }

    fn states(&self) -> Vec<TurnState> {
        self.turn_history.lock().expect("history").clone()
    }

    /// The one tool call this fixture ever proposes: a `write_file`, which is
    /// effectful and lands in the working set's `changed_files` so the P20.4
    /// derivation has something to derive from.
    fn seed_write(&self) {
        self.tool_calls
            .lock()
            .expect("tool calls")
            .push(ModelToolCall {
                call_id: "tl_write".to_string(),
                request_id: "mreq_probe".to_string(),
                turn_id: turn(),
                provider_call_id: Some("call_write".to_string()),
                tool_name: "write_file".to_string(),
                arguments_json: serde_json::json!({
                    "path": "src/main.rs",
                    "content": "fn main() {}",
                })
                .to_string(),
                status: "validated".to_string(),
                created_at: now(),
            });
    }
}

struct MemoryRepository {
    memory: Arc<Memory>,
}

fn apply(memory: &Memory, intent: TransitionIntent) -> TransitionResult {
    let previous = memory.turn.lock().expect("turn").clone();
    let result = TurnStateMachine::transition(Some(&previous), intent);
    if result.changed {
        if let Some(current) = result.current {
            memory.turn.lock().expect("turn").state = current;
            memory.turn_history.lock().expect("history").push(current);
        }
    }
    result
}

impl TurnRepository for MemoryRepository {
    fn turn(&self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
        Ok(Some(self.memory.turn.lock().expect("turn").clone())
            .filter(|row| row.session_id == session() && turn() == *turn_id))
    }

    fn max_turn_ordinal(&self, _session_id: &SessionId) -> Result<u64, RuntimeError> {
        Ok(1)
    }

    fn turn_messages(&self, turn_id: &TurnId) -> Result<Vec<TurnMessage>, RuntimeError> {
        Ok(self
            .memory
            .messages
            .lock()
            .expect("messages")
            .iter()
            .filter(|row| &row.turn_id == turn_id)
            .cloned()
            .collect())
    }

    fn session_messages(
        &self,
        _session_id: &SessionId,
        _limit: u64,
    ) -> Result<Vec<TurnMessage>, RuntimeError> {
        Ok(Vec::new())
    }

    fn max_message_ordinal(&self, _turn_id: &TurnId) -> Result<Option<u64>, RuntimeError> {
        Ok(None)
    }

    fn tool_calls_for_turn(&self, _turn_id: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError> {
        Ok(self.memory.tool_calls.lock().expect("tool calls").clone())
    }

    fn tool_calls_for_request(
        &self,
        _request_id: &str,
    ) -> Result<Vec<ModelToolCall>, RuntimeError> {
        Ok(self.memory.tool_calls.lock().expect("tool calls").clone())
    }

    fn nonterminal_requests(&self) -> Result<Vec<ModelRequestInfo>, RuntimeError> {
        Ok(Vec::new())
    }

    fn verification_run_count(&self, _turn_id: &TurnId) -> Result<u32, RuntimeError> {
        Ok(0)
    }

    fn insert_message(&self, message: TurnMessage) -> Result<(), RuntimeError> {
        self.memory.messages.lock().expect("messages").push(message);
        Ok(())
    }

    fn start_model_step(
        &self,
        request: StartModelStepRequest,
    ) -> Result<StartModelStepResult, RuntimeError> {
        let event = self.memory.push_event(&request.event.kind);
        let transition = apply(
            &self.memory,
            TransitionIntent::StartRunning(Some(TurnPhase::WaitingModel)),
        );
        Ok(StartModelStepResult {
            started: transition.changed,
            leased_by: None,
            events: vec![event],
        })
    }

    fn dispatch_model_step(
        &self,
        request: DispatchModelStepRequest,
    ) -> Result<DispatchModelStepResult, RuntimeError> {
        Ok(DispatchModelStepResult {
            dispatched: true,
            event: Some(self.memory.push_event(&request.event.kind)),
        })
    }

    fn complete_response(
        &self,
        request: CompleteResponseRequest,
    ) -> Result<CommitResult, RuntimeError> {
        // P2.3: this now mirrors the real adapter's order of operations, and the
        // order is the whole point.
        //
        // `infrastructure/adapters/wind-adapters/src/agent/repository.rs:308-343`
        // compares-and-sets the turn
        // *first* and returns an empty event list on both refusal paths
        // (`:322-323` the state machine refuses, `:342-343` the SQL lost the
        // race), so a refused commit writes no message, no usage and no tool
        // call. This fake used to push the assistant message before it even
        // looked at the transition, which is the opposite of what production
        // does — and it is why the phantom-`message_id` bug below was invisible
        // to every test in this file.
        let transition = if self.memory.commit_refused.load(Ordering::SeqCst) {
            // A concurrent writer already moved the turn terminal; this
            // compare-and-set is refused and must not write. The turn snapshot
            // in `Memory` deliberately still reads RUNNING: in production the
            // turn is terminal by the time the answer is committed, but
            // `prepare_turn_step` already passed `ensure_runnable` before the
            // window opened.
            TransitionResult::no_change(Some(TurnState::Cancelled))
        } else {
            apply(&self.memory, request.transition)
        };
        if !transition.changed {
            return Ok(CommitResult {
                transition,
                events: Vec::new(),
            });
        }
        let mut events = Vec::new();
        for event in request.tool_call_events {
            events.push(self.memory.push_event(&event.kind));
        }
        self.memory
            .messages
            .lock()
            .expect("messages")
            .push(request.assistant_message);
        events.push(self.memory.push_event(&request.response_event.kind));
        if let Some(terminal) = &request.terminal_event {
            events.push(self.memory.push_event(&terminal.kind));
        }
        Ok(CommitResult { transition, events })
    }

    fn fail_response(&self, request: FailResponseRequest) -> Result<CommitResult, RuntimeError> {
        let transition = match request.outcome {
            FailOutcome::KeepRunning => TransitionResult::no_change(Some(TurnState::Running)),
            FailOutcome::Finish(state) => {
                let transition = apply(&self.memory, TransitionIntent::Finish(state));
                if !transition.changed {
                    return Ok(CommitResult {
                        transition,
                        events: Vec::new(),
                    });
                }
                transition
            }
        };
        let mut events = vec![self.memory.push_event(&request.request_event.kind)];
        if let Some(turn_event) = &request.turn_event {
            events.push(self.memory.push_event(&turn_event.kind));
        }
        Ok(CommitResult { transition, events })
    }

    fn finalize_turn(
        &self,
        request: FinalizeTurnRequest,
    ) -> Result<FinalizeTurnResult, RuntimeError> {
        let transition = apply(&self.memory, TransitionIntent::Finish(request.state));
        let event = transition
            .changed
            .then(|| self.memory.push_event(&request.event.kind));
        Ok(FinalizeTurnResult {
            changed: event.is_some(),
            event,
        })
    }

    fn set_turn_phase(&self, request: SetPhaseRequest) -> Result<SetPhaseResult, RuntimeError> {
        let already = self.memory.turn.lock().expect("turn").execution_phase == Some(request.phase);
        let event = (!already).then(|| self.memory.push_event(&request.event.kind));
        Ok(SetPhaseResult {
            changed: event.is_some(),
            event,
        })
    }

    fn clear_turn_hold(&self, _request: ClearHoldRequest) -> Result<ClearHoldResult, RuntimeError> {
        Ok(ClearHoldResult {
            cleared: false,
            event: None,
        })
    }

    fn interrupt_request(
        &self,
        _request: InterruptRequestRequest,
    ) -> Result<InterruptRequestResult, RuntimeError> {
        Ok(InterruptRequestResult {
            changed: false,
            event: None,
        })
    }

    fn start_verification_run(&self, _run: VerificationRun) -> Result<(), RuntimeError> {
        Ok(())
    }

    fn finish_verification_run(
        &self,
        _verification_id: &str,
        _state: VerificationState,
        _result_json: &str,
        _finished_at: Timestamp,
    ) -> Result<(), RuntimeError> {
        Ok(())
    }
}

// ------------------------------------------------------------- trivial ports

struct MemorySessions;

impl SessionReader for MemorySessions {
    fn session(&self, _session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError> {
        Ok(Some(SessionSnapshot {
            session_id: session(),
            state: SessionRunState::Active,
        }))
    }
}

struct MemoryEvents;

impl EventPublisher for MemoryEvents {
    fn publish(&self, _pointers: &[EventPointer]) {}
}

struct EchoContext;

impl ContextPort for EchoContext {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError> {
        let mut messages: Vec<ChatMessage> = Vec::new();
        for row in request.history {
            messages.push(ChatMessage {
                role: row.role,
                blocks: row.blocks,
            });
        }
        messages.push(ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: request.current_input.clone(),
            }],
        });
        Ok(BuiltContextView {
            estimated_input_tokens: messages.len() as u64,
            messages,
            dropped_history: 0,
        })
    }
}

/// Dispatches `write_file` as a workspace mutation and nothing else. The probe
/// never reaches this port: the fake verifier answers from memory.
struct WriteTool;

impl ToolDispatch for WriteTool {
    fn tool_schemas(&self) -> Vec<ToolSchema> {
        Vec::new()
    }

    fn tool_effect_class(&self, tool_name: &str) -> Option<(SideEffectClass, bool)> {
        match tool_name {
            "write_file" => Some((SideEffectClass::WorkspaceMutation, false)),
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
        Ok(ToolDispatchOutcome::Completed(ToolResult {
            tool_call_id: call.tool_call_id.clone(),
            attempt_id: "attempt_1".to_string(),
            execution_outcome: ExecutionOutcome::Succeeded,
            effect_status: EffectStatus::Committed,
            output: ToolOutput {
                summary: "wrote src/main.rs".to_string(),
                artifact_refs: Vec::new(),
                data: None,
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
        Err(err("the probe fixture resumes nothing"))
    }
}

struct TestWorkspace;

impl WorkspaceContext for TestWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        static ID: std::sync::OnceLock<WorkspaceId> = std::sync::OnceLock::new();
        ID.get_or_init(|| WorkspaceId::new("wsp_probe").expect("workspace id"))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        now()
    }
}

struct FixedIds;

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        match kind {
            IdKind::Turn => turn().into_string(),
            IdKind::Session => session().into_string(),
            _ => "id_probe".to_string(),
        }
    }
}

// ------------------------------------------------------------ fake verifier

/// What the probe's verifier does, so each arm of the decision can be driven.
enum Probe {
    Pass,
    Fail,
    Error,
    /// Never returns on its own: only the probe's own cancellation ends it,
    /// which is what makes "the probe is bounded" observable.
    Hang,
    /// Passes, but only after the turn has been cancelled underneath it, and
    /// without honouring the token it was handed — the shape of a verifier that
    /// answers with a verdict for a turn nobody is waiting for any more.
    PassAfterIgnoringCancel(u64),
}

struct FakeVerifier {
    probe: Probe,
    calls: AtomicU32,
    /// The plans the loop actually asked to run, in order.
    plans: Mutex<Vec<String>>,
    /// Whether the verifier observed the probe token being cancelled.
    saw_cancel: Arc<AtomicBool>,
}

impl FakeVerifier {
    fn new(probe: Probe) -> (Arc<Self>, Arc<AtomicBool>) {
        let saw_cancel = Arc::new(AtomicBool::new(false));
        (
            Arc::new(Self {
                probe,
                calls: AtomicU32::new(0),
                plans: Mutex::new(Vec::new()),
                saw_cancel: Arc::clone(&saw_cancel),
            }),
            saw_cancel,
        )
    }

    fn call_count(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }

    fn plans(&self) -> Vec<String> {
        self.plans.lock().expect("plans").clone()
    }
}

fn result(passed: bool) -> VerificationResult {
    let state = if passed {
        VerificationState::Passed
    } else {
        VerificationState::Failed
    };
    VerificationResult {
        verification_id: "ver_probe-r1".to_string(),
        state,
        results: vec![VerificationCheckResult {
            criterion_id: "targeted_0".to_string(),
            required: true,
            passed,
            executed: true,
            detail: "probe fixture".to_string(),
            evidence: Vec::new(),
            artifact_refs: Vec::new(),
        }],
        started_at: now(),
        finished_at: now(),
    }
}

impl VerifierPort for FakeVerifier {
    fn run(
        &self,
        request: &VerificationRequest,
        _workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<VerificationResult, RuntimeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.plans
            .lock()
            .expect("plans")
            .push(request.verification_id.clone());
        match self.probe {
            Probe::Pass => Ok(result(true)),
            Probe::Fail => Ok(result(false)),
            Probe::Error => Err(err("the probe fixture cannot run a check")),
            Probe::Hang => {
                // Only the probe's own token can end this. Whatever it is
                // handed, the observable fact is that the loop got its answer
                // without waiting forever. The wait is long enough that only a
                // missing bound reaches it, and short enough that a missing
                // bound fails the suite in half a minute rather than ten.
                cancel.wait_timeout(Duration::from_secs(30));
                self.saw_cancel
                    .store(cancel.is_cancelled(), Ordering::SeqCst);
                Ok(result(false))
            }
            Probe::PassAfterIgnoringCancel(ms) => {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(result(true))
            }
        }
    }
}

/// A planner that always derives one criterion, so the P20.4 path is
/// reachable without a code-intelligence index.
struct FixedTargets;

impl VerificationTargetPort for FixedTargets {
    fn targets_for_changed(&self, changed_paths: &[String]) -> Vec<VerificationTarget> {
        if changed_paths.is_empty() {
            return Vec::new();
        }
        vec![VerificationTarget {
            reason: "tested_by".to_string(),
            paths: changed_paths.to_vec(),
            criterion: VerificationCriterion {
                criterion_id: "placeholder".to_string(),
                kind: "command_exit_zero".to_string(),
                required: false,
                params: serde_json::json!({"executable": "cargo", "args": ["test"]}),
            },
        }]
    }
}

// ------------------------------------------------------------------- fixture

struct Fixture {
    runtime: Arc<AgentRuntime>,
    memory: Arc<Memory>,
    model: Arc<FakeModel>,
}

fn fixture(delay_ms: u64) -> Fixture {
    let memory = Arc::new(Memory::new());
    memory
        .messages
        .lock()
        .expect("messages")
        .push(AgentTurnMessage {
            message_id: "msg_0".to_string(),
            session_id: session(),
            turn_id: turn(),
            ordinal: 0,
            role: "user".to_string(),
            blocks_json: serde_json::to_string(&vec![ContentBlock::Text {
                text: "make it better".to_string(),
            }])
            .expect("blocks"),
            partial: false,
            created_at: now(),
        });
    let model = Arc::new(FakeModel::new(delay_ms));
    let runtime = Arc::new(AgentRuntime::new(
        Arc::new(MemoryRepository {
            memory: Arc::clone(&memory),
        }),
        Arc::new(MemorySessions),
        Arc::new(MemoryEvents),
        Arc::clone(&model) as Arc<dyn ModelPort>,
        Arc::new(EchoContext),
        Arc::new(FixedIds),
        Arc::new(FixedClock),
        AgentConfig {
            model_id: "fake/model".to_string(),
            ..AgentConfig::default()
        },
    ));
    Fixture {
        runtime,
        memory,
        model,
    }
}

fn explicit_plan() -> VerificationRequest {
    VerificationRequest {
        verification_id: "ver_explicit".to_string(),
        session_id: session(),
        turn_id: turn(),
        task_id: None,
        plan_version: 1,
        criteria: vec![VerificationCriterion {
            criterion_id: "tests".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: serde_json::json!({"executable": "cargo", "args": ["test"]}),
        }],
    }
}

struct Harness {
    fixture: Fixture,
    verifier: Arc<FakeVerifier>,
    saw_cancel: Arc<AtomicBool>,
}

impl Harness {
    fn new(fixture: Fixture, probe: Probe) -> Self {
        let (verifier, saw_cancel) = FakeVerifier::new(probe);
        Self {
            fixture,
            verifier,
            saw_cancel,
        }
    }

    fn verifier(&self) -> &Arc<FakeVerifier> {
        &self.verifier
    }

    /// The loop under test, with the harness's verifier wired in.
    fn coding(&self, budget: CodingBudget, probe_budget: Duration, targets: bool) -> CodingLoop {
        let mut coding = CodingLoop::new(
            Arc::clone(&self.fixture.runtime),
            Arc::new(WriteTool),
            Some(Arc::clone(&self.verifier) as Arc<dyn VerifierPort>),
            budget,
        )
        .with_deadline_probe_budget(probe_budget);
        if targets {
            coding = coding
                .with_verification_targets(Arc::new(FixedTargets))
                .with_verification_mode(VerificationMode::Auto);
        }
        coding
    }

    /// The same loop with no verifier at all, so "there is nothing to ask" is
    /// a configuration rather than an accident of the fixture.
    fn coding_without_verifier(&self, budget: CodingBudget) -> CodingLoop {
        CodingLoop::new(
            Arc::clone(&self.fixture.runtime),
            Arc::new(WriteTool),
            None,
            budget,
        )
    }
}

/// A budget that is out of wall clock from the first iteration, so the loop
/// reaches the deadline stop without dispatching a model call.
fn spent() -> CodingBudget {
    CodingBudget {
        max_model_calls: 8,
        max_wall_ms: 0,
        ..CodingBudget::default()
    }
}

fn reason_of(report: &CodingReport) -> String {
    match &report.outcome {
        CodingOutcome::Failed { reason } => reason.clone(),
        other => panic!("the turn must fail with the wall-clock reason: {other:?}"),
    }
}

// ----------------------------------------------------------------- the tests

/// The claim G5.1 exists for: a turn that ran out of clock but whose workspace
/// holds a result the check confirms is COMPLETED, not FAILED. Before the
/// probe this turn failed on the clock alone and the evidence went with it.
#[test]
fn a_turn_out_of_wall_clock_completes_when_the_probe_passes() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let report = harness
        .coding(spent(), Duration::from_secs(5), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    match &report.outcome {
        CodingOutcome::Completed { verification, .. } => {
            let verification = verification.as_ref().expect("the probe's verdict");
            assert_eq!(verification.state, VerificationState::Passed);
            assert!(verification.is_pass(), "the probe must actually pass");
        }
        other => panic!("a passing probe must complete the turn: {other:?}"),
    }
    assert_eq!(harness.verifier().call_count(), 1, "exactly one probe");
    assert_eq!(
        report.verification_runs, 1,
        "the report must be able to prove the probe happened"
    );
    assert!(
        !harness.fixture.memory.states().contains(&TurnState::Failed),
        "a turn the probe cleared must never have been failed: {:?}",
        harness.fixture.memory.states()
    );
    assert!(
        !harness
            .fixture
            .memory
            .kinds()
            .contains(&"turn.failed".to_string()),
        "no turn.failed may be emitted: {:?}",
        harness.fixture.memory.kinds()
    );
    assert_eq!(
        harness.fixture.model.call_count(),
        0,
        "an already-spent clock must not buy another model call"
    );
}

/// A failing probe is evidence the work in the workspace is not right. The
/// turn still fails, and it still fails *for the reason the operator has always
/// seen* — a probe must not become a new, vaguer failure reason.
#[test]
fn a_failing_probe_keeps_the_wall_clock_reason() {
    let harness = Harness::new(fixture(0), Probe::Fail);
    let report = harness
        .coding(spent(), Duration::from_secs(5), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(harness.verifier().call_count(), 1, "exactly one probe");
    assert_eq!(report.verification_runs, 1, "the probe ran and was counted");
    assert!(harness.fixture.memory.states().contains(&TurnState::Failed));
}

/// A verifier that cannot run is not a pass, and its error is not swallowed
/// into a vague one. The turn fails for the clock and the probe was attempted,
/// so a report can tell "nothing to check" from "the check did not run".
#[test]
fn a_probe_that_cannot_run_keeps_the_wall_clock_reason_and_is_not_swallowed() {
    let harness = Harness::new(fixture(0), Probe::Error);
    let report = harness
        .coding(spent(), Duration::from_secs(5), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(
        harness.verifier().call_count(),
        1,
        "a verifier that errors was still asked"
    );
    assert_eq!(
        report.verification_runs, 0,
        "a probe that produced no verdict is not a verification run"
    );
}

/// The arm with no plan at all. There is nothing to ask, so the loop must not
/// invent one and must not reach for the verifier at all.
#[test]
fn a_turn_with_no_verification_plan_fails_without_asking_the_verifier() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let report = harness
        .coding(spent(), Duration::from_secs(5), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            None,
        )
        .expect("the coding loop runs");

    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(
        harness.verifier().call_count(),
        0,
        "with no plan there is nothing to probe"
    );
    assert_eq!(report.verification_runs, 0);
}

/// A planner that *could* derive a plan must still not be asked to, until the
/// run has observed effects. The probe runs at a moment of maximum pressure to
/// declare something complete, and a plan derived from an empty changed set
/// would be exactly the silent pass G04-12 forbids — so the
/// `effects_observed` guard has to hold here too, not only on the completion
/// path.
#[test]
fn a_turn_that_observed_no_effects_does_not_get_a_derived_probe() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let report = harness
        // A planner *is* configured, and it would derive a criterion for any
        // path at all. Nothing changed, so it must never be consulted.
        .coding(spent(), Duration::from_secs(5), true)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            None,
        )
        .expect("the coding loop runs");

    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(
        harness.verifier().call_count(),
        0,
        "a run with no changed files has nothing to derive a plan from"
    );
    assert_eq!(report.verification_runs, 0);
}

/// A plan with no verifier behind it. The completion path has its own reason
/// for this configuration ("verification plan provided but no verifier is
/// configured"); the deadline stop must not borrow it, because the thing that
/// stopped *this* turn is the clock.
#[test]
fn a_turn_with_no_verifier_configured_fails_with_the_wall_clock_reason() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let report = harness
        .coding_without_verifier(spent())
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(harness.verifier().call_count(), 0);
    assert_eq!(report.verification_runs, 0);
}

/// The probe must run the plan the *completion* path would have run, or it
/// answers a question nobody asked. The turn writes a file, effects are
/// observed, and the P20.4 derivation is the only plan available — so the
/// probe's plan id has to be the derived one, not nothing and not something
/// invented for the deadline.
#[test]
fn the_probe_runs_the_plan_the_completion_path_would_have_run() {
    let harness = Harness::new(fixture(30), Probe::Pass);
    harness.fixture.memory.seed_write();
    let report = harness
        .coding(
            // Out of clock by the time the tool batch is done, but not before
            // the first model step, so the run reaches "effects observed".
            CodingBudget {
                max_model_calls: 8,
                max_wall_ms: 1,
                ..CodingBudget::default()
            },
            Duration::from_secs(5),
            true,
        )
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            None,
        )
        .expect("the coding loop runs");

    assert_eq!(
        harness.verifier().plans(),
        vec![format!("ver_auto_{}", turn().as_str())],
        "the probe must derive the same targeted plan the completion path derives"
    );
    assert_eq!(harness.verifier().call_count(), 1, "exactly one probe");
    assert_eq!(harness.fixture.model.call_count(), 1, "one model step");
    assert!(
        matches!(report.outcome, CodingOutcome::Completed { .. }),
        "the derived plan passed, so the turn is complete: {:?}",
        report.outcome
    );
}

/// The bound. A check that never returns must not be able to hang the turn —
/// which is the failure mode a probe *without* a bound would introduce, since
/// the turn's own clock has already stopped protecting it.
#[test]
fn a_probe_that_never_returns_is_cut_off_by_its_own_budget() {
    let harness = Harness::new(fixture(0), Probe::Hang);
    let started = Instant::now();
    let report = harness
        .coding(
            spent(),
            // Long enough that the test does not race the watchdog's first
            // tick, short enough that a missing bound hangs the suite.
            Duration::from_millis(300),
            false,
        )
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");
    let elapsed = started.elapsed();

    assert!(
        harness.saw_cancel.load(Ordering::SeqCst),
        "the probe's own token is what has to end a check that never returns"
    );
    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert_eq!(harness.verifier().call_count(), 1, "one probe, not a loop");
    assert!(
        elapsed < Duration::from_secs(20),
        "a 300 ms probe budget must not cost 20 minutes: {elapsed:?}"
    );
}

/// A cancellation that arrives while the probe is running must end it too. The
/// loop must not sit out the remaining slice of a probe whose turn the caller
/// has already given up on.
#[test]
fn a_cancellation_during_the_probe_ends_it_before_the_budget() {
    let harness = Harness::new(fixture(0), Probe::Hang);
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        canceller.cancel();
    });

    let started = Instant::now();
    let report = harness
        .coding(
            spent(),
            // Far longer than the test is willing to wait: only the
            // cancellation can end this probe, so if it ends at all, the
            // watchdog watched the caller's token.
            Duration::from_secs(45),
            false,
        )
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &cancel,
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(20),
        "a cancelled turn must not sit out a 45 s probe budget: {elapsed:?}"
    );
    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert!(
        harness.saw_cancel.load(Ordering::SeqCst),
        "the caller's cancellation has to reach the probe's own token"
    );
}

/// The same invariant, one step harder: the turn is cancelled *while the probe
/// is running*, and the verifier hands back a passing verdict anyway. The
/// probe token is not the caller's token, so a verifier is free to ignore the
/// cancellation — and a turn the caller has already given up on must not come
/// back COMPLETED.
#[test]
fn a_cancellation_during_the_probe_beats_a_passing_verdict() {
    let harness = Harness::new(fixture(0), Probe::PassAfterIgnoringCancel(300));
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        canceller.cancel();
    });

    let report = harness
        .coding(spent(), Duration::from_secs(30), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &cancel,
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    assert_eq!(
        harness.verifier().call_count(),
        1,
        "the probe did run and did pass"
    );
    assert!(
        !matches!(report.outcome, CodingOutcome::Completed { .. }),
        "a cancelled turn must not be completed by a late verdict: {:?}",
        report.outcome
    );
    assert_eq!(reason_of(&report), WALL_CLOCK_REASON);
    assert!(harness.fixture.memory.states().contains(&TurnState::Failed));
}

/// A turn cancelled before it ever reaches the budget stop is CANCELLED, and
/// the probe must not turn a cancelled turn into a completed one.
#[test]
fn a_turn_cancelled_before_the_deadline_is_never_completed_by_the_probe() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let cancel = CancelToken::new();
    cancel.cancel();
    let report = harness
        .coding(spent(), Duration::from_secs(5), false)
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &cancel,
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    assert!(
        matches!(report.outcome, CodingOutcome::Cancelled),
        "cancellation still ends the turn: {:?}",
        report.outcome
    );
    assert_eq!(
        harness.verifier().call_count(),
        0,
        "a cancelled turn must not spend a probe"
    );
}

/// The model-call budget is the *other* half of `budget_stop_reason`. It must
/// keep its own reason and must not buy a probe: a run that ran out of calls
/// has not run out of clock, so probing would be answering the wrong question.
#[test]
fn the_model_call_budget_still_fails_without_a_probe() {
    let harness = Harness::new(fixture(0), Probe::Pass);
    let report = harness
        .coding(
            CodingBudget {
                max_model_calls: 0,
                ..CodingBudget::default()
            },
            Duration::from_secs(5),
            false,
        )
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            Some(&explicit_plan()),
        )
        .expect("the coding loop runs");

    let reason = reason_of(&report);
    assert_ne!(
        reason, WALL_CLOCK_REASON,
        "a call-budget stop is not a clock stop"
    );
    assert!(
        reason.contains("model call budget exhausted"),
        "the model-call reason must survive: {reason}"
    );
    assert_eq!(
        harness.verifier().call_count(),
        0,
        "only the wall clock buys a probe"
    );
}

/// P2.3 + P2.4: a completion whose compare-and-set is refused must not report
/// success — and must not report *failure* either.
///
/// The window is real and narrow: `prepare_turn_step` checks
/// `TurnSnapshot::ensure_runnable` (`domain/turn_state.rs:33-47`) and *then* the
/// model runs, which can take seconds. Anything that makes the turn terminal
/// during that window — another process, a concurrent writer — leaves the
/// answer arriving for a turn that is already gone.
///
/// What used to happen: `commit_successful_response` never read
/// `commit.transition`, so it returned `TurnOutcome::Completed` carrying a
/// `message_id` it had formatted at `:46-50` and that the refused commit never
/// inserted. The CLI printed the answer and exited 0
/// (`print_run_footer` + `exit_for_turn` in `apps/cli/src/commands/chat.rs`)
/// while the transcript was empty.
///
/// `Aborted`, not `Failed`: this is the direct half of P2.4. The coding half —
/// where `Failed` is the loop's signal to charge dead time, nudge the model and
/// retry — is pinned in `agent/wind-agent/tests/aborted_coding_turn.rs`.
#[test]
fn a_superseded_completion_aborts_and_stores_nothing() {
    let fixture = fixture(0);
    fixture.memory.commit_refused.store(true, Ordering::SeqCst);

    let mut consumer = NullConsumer;
    let report = fixture
        .runtime
        .run_turn(&turn(), &correlation(), &mut consumer, &CancelToken::new())
        .expect("a refused commit is still a report, not an error");

    match &report.outcome {
        TurnOutcome::Aborted { terminal_state, .. } => {
            assert_eq!(
                *terminal_state,
                TurnState::Cancelled,
                "the operator has to be told which state the turn reached, not just that \
                 something went wrong"
            );
        }
        TurnOutcome::Failed { error_kind, .. } => panic!(
            "a turn that is already terminal is not a failed request — `Failed` is the \
             recovery machinery's retry signal and the turn cannot be retried: {error_kind}"
        ),
        other => panic!("a superseded commit must never report success, got {other:?}"),
    }

    let messages = fixture.memory.messages.lock().expect("messages");
    assert!(
        messages.iter().all(|message| message.role != "assistant"),
        "a refused commit must store nothing, but it stored {messages:?}"
    );
    assert!(
        !fixture
            .memory
            .kinds()
            .iter()
            .any(|kind| kind == "turn.completed"),
        "a refused commit must not emit turn.completed either"
    );
}

/// P2.4: the coding half — an abort must be reported as an abort.
///
/// **What this test found, which is not what it was written expecting.** The
/// draft of this test claimed the loop would *retry* a superseded request, and
/// that `Failed` would point the recovery machinery at a turn that had already
/// stopped answering. Measured with the temporary `Failed` in place, the model
/// was called exactly once and the transcript was not nudged — because a
/// response that reaches `commit_successful_response` with visible content is
/// always committed (the `TextDelta` arm of the stream assembler commits on the
/// first user-visible content, `CommitmentReason::UserVisibleContent`), and
/// `request_failure_with_cost` returns `EndTurn` immediately for a committed
/// response (`request_recovery.rs:366-371`).
///
/// So the harm was never a retry. It was the **report**: with `Failed`, the run
/// ended as `CodingOutcome::Failed { reason: "the turn reached CANCELLED…" }`,
/// which the CLI printed as `[failed]` and exited 70 (`INTERNAL`) for — a turn
/// that was cancelled. Reverting `Aborted` to `Failed` makes this test fail;
/// that is the load it actually carries.
///
/// The retry and nudge assertions below stay even though this fixture cannot
/// violate them. They are cheap, and they are the ones that would fire first if
/// a future response shape ever reached this path uncommitted.
#[test]
fn a_superseded_coding_turn_reports_an_abort() {
    let harness = Harness::new(fixture(30), Probe::Pass);
    harness.fixture.memory.seed_write();
    harness
        .fixture
        .memory
        .commit_refused
        .store(true, Ordering::SeqCst);

    let report = harness
        .coding(
            // Enough clock for exactly the one model step, so a retry would be
            // visible rather than prevented by the budget.
            CodingBudget {
                max_model_calls: 8,
                max_wall_ms: 1,
                ..CodingBudget::default()
            },
            Duration::from_secs(5),
            true,
        )
        .run(
            &turn(),
            &session(),
            &TestWorkspace,
            &correlation(),
            &mut NullConsumer,
            &CancelToken::new(),
            None,
        )
        .expect("the coding loop runs");

    assert_eq!(
        harness.fixture.model.call_count(),
        1,
        "the request was re-issued after the turn stopped existing"
    );
    assert_eq!(report.model_calls, 1, "one model step, reported as one");

    match &report.outcome {
        CodingOutcome::Aborted {
            terminal_state,
            reason,
        } => {
            assert_eq!(
                *terminal_state,
                TurnState::Cancelled,
                "the abort must name the state the turn actually reached"
            );
            assert!(
                reason.contains(TurnState::Cancelled.as_str()),
                "the reason is what a human reads: {reason}"
            );
        }
        // This is the arm that fires with the pre-P2.4 `Failed` in place, and it
        // is the whole reason this variant exists.
        other => panic!(
            "a turn cancelled out from under a healthy answer is not a failed turn: {other:?}"
        ),
    }

    let messages = harness.fixture.memory.messages.lock().expect("messages");
    let user_messages = messages
        .iter()
        .filter(|message| message.role == "user")
        .count();
    assert_eq!(
        user_messages, 1,
        "the loop nudged a transcript nobody will read: {messages:?}"
    );

    let states = harness.fixture.memory.states();
    assert!(
        !states.contains(&TurnState::Failed),
        "the loop wrote a second terminal state over one that already existed: {states:?}"
    );
    assert!(
        !harness
            .fixture
            .memory
            .kinds()
            .iter()
            .any(|kind| kind == "turn.failed"),
        "an abort is not a turn failure and must not emit turn.failed"
    );
}
