//! Phase A liveness: the request lifecycle and the turn lifecycle are separate.
//!
//! Before Phase A a provider error went straight to `turn.failed`, so one
//! request timeout killed a turn that had already done 27 model calls. These
//! tests drive the real `CodingLoop` over in-memory ports with a fake
//! `ModelPort`, so the request/turn split is exercised end to end without
//! SQLite or a provider.
//!
//! The durable-storage half of the same claim lives in
//! `runtime/wind-runtime/tests/g04_stabilization.rs` (real scripted provider,
//! real `StorageTurnRepository`).

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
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
    TransitionIntent, TransitionResult, TurnMessage as AgentTurnMessage, TurnPhase, TurnSnapshot,
    TurnState, TurnStateMachine, VerificationState, WorkspaceContext,
};
use wind_kernel::{
    Clock, CorrelationId, ErrorCode, EventId, IdKind, IdSource, OperationId, RuntimeError,
    SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError, ProviderErrorKind,
    ProviderMetadata, ToolSchema,
};
use wind_tooling::domain::CanonicalToolCall;

const CORRELATION: &str = "corr_liveness";

fn session() -> SessionId {
    SessionId::new("ses_liveness").expect("session id")
}

fn turn() -> TurnId {
    TurnId::new("trn_liveness").expect("turn id")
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

// ---------------------------------------------------------------- fake model

/// One scripted answer: either a provider error (with the commitment state that
/// decides the liveness gate) or a final text response. The last answer repeats
/// so a test never runs out of script.
#[derive(Clone)]
enum Answer {
    Fail {
        kind: ProviderErrorKind,
        committed: bool,
    },
    /// A failure that first *occupies* a deadline, the way a real timeout
    /// does. G3.3 charges the elapsed, so this is the only answer that can tell
    /// a turn that spent its budget apart from one that merely failed often.
    SlowFail {
        kind: ProviderErrorKind,
        delay_ms: u64,
    },
    Text(&'static str),
}

struct FakeModel {
    answers: Mutex<Vec<Answer>>,
    calls: AtomicU32,
    /// The overall deadline each dispatch was actually handed, in call order.
    /// G3.1 is about that number, so the test reads it rather than inferring
    /// it from a message.
    deadlines: Mutex<Vec<Option<u64>>>,
}

impl FakeModel {
    fn new(answers: Vec<Answer>) -> Self {
        Self {
            answers: Mutex::new(answers),
            calls: AtomicU32::new(0),
            deadlines: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }

    fn deadlines(&self) -> Vec<Option<u64>> {
        self.deadlines.lock().expect("deadlines").clone()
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
        let index = self.calls.fetch_add(1, Ordering::SeqCst) as usize;
        self.deadlines
            .lock()
            .expect("deadlines")
            .push(request.timeouts.overall_timeout_ms);
        let answer = {
            let answers = self.answers.lock().expect("fake model answers");
            answers
                .get(index)
                .or_else(|| answers.last())
                .cloned()
                .expect("at least one scripted answer")
        };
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
        match answer {
            Answer::Fail { kind, committed } => {
                if committed {
                    // Visible content reached the consumer before the failure,
                    // which is exactly what makes a retry dishonest.
                    consumer
                        .on_event(&ModelStreamEvent::TextDelta {
                            text: "partial answer".to_string(),
                        })
                        .map_err(|error| ModelError {
                            error,
                            committed: true,
                            commitment_reason: Some(CommitmentReason::UserVisibleContent),
                            attempts: Vec::new(),
                        })?;
                }
                Err(ModelError {
                    error: ProviderError::new(kind, "fake provider failure"),
                    committed,
                    commitment_reason: committed.then_some(CommitmentReason::UserVisibleContent),
                    attempts: vec![attempt],
                })
            }
            Answer::SlowFail { kind, delay_ms } => {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                Err(ModelError {
                    error: ProviderError::new(kind, "fake provider timeout"),
                    committed: false,
                    commitment_reason: None,
                    attempts: vec![attempt],
                })
            }
            Answer::Text(text) => {
                consumer
                    .on_event(&ModelStreamEvent::TextDelta {
                        text: text.to_string(),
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
                        text: text.to_string(),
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
    }
}

// ------------------------------------------------------------- in-memory repo

struct Memory {
    turn: Mutex<TurnSnapshot>,
    messages: Mutex<Vec<TurnMessage>>,
    /// Every state the turn ever reached, so a test can prove the turn was never
    /// finalized between steps and not merely that it ended up somewhere.
    turn_history: Mutex<Vec<TurnState>>,
    events: Mutex<Vec<String>>,
    /// `request_id -> first_token_at` as the commit transaction recorded it.
    /// This is the column P40's root-cause evidence leaned on and that nothing
    /// ever wrote, so the assertion belongs on the commit path, not on the
    /// stream loop.
    first_tokens: Mutex<Vec<(String, Option<Timestamp>)>>,
    sequence: AtomicU32,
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
            first_tokens: Mutex::new(Vec::new()),
            sequence: AtomicU32::new(0),
        }
    }

    fn record_first_token(&self, request_id: &str, at: Option<Timestamp>) {
        self.first_tokens
            .lock()
            .expect("first_tokens")
            .push((request_id.to_string(), at));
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

    fn transcript(&self) -> String {
        self.messages
            .lock()
            .expect("messages")
            .iter()
            .map(|message| message.blocks_json.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn kinds(&self) -> Vec<String> {
        self.events.lock().expect("events").clone()
    }

    fn states(&self) -> Vec<TurnState> {
        self.turn_history.lock().expect("history").clone()
    }
}

struct MemoryRepository {
    memory: Arc<Memory>,
}

/// Apply the agent's decision through the one state authority, recording every
/// state the turn reached.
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
        let mut rows: Vec<TurnMessage> = self
            .memory
            .messages
            .lock()
            .expect("messages")
            .iter()
            .filter(|row| &row.turn_id == turn_id)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.ordinal);
        Ok(rows)
    }

    fn session_messages(
        &self,
        session_id: &SessionId,
        _limit: u64,
    ) -> Result<Vec<TurnMessage>, RuntimeError> {
        Ok(self
            .memory
            .messages
            .lock()
            .expect("messages")
            .iter()
            .filter(|row| &row.session_id == session_id)
            .cloned()
            .collect())
    }

    fn max_message_ordinal(&self, _turn_id: &TurnId) -> Result<Option<u64>, RuntimeError> {
        Ok(self
            .memory
            .messages
            .lock()
            .expect("messages")
            .iter()
            .map(|row| row.ordinal)
            .max())
    }

    fn tool_calls_for_turn(&self, _turn_id: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError> {
        Ok(Vec::new())
    }

    fn tool_calls_for_request(
        &self,
        _request_id: &str,
    ) -> Result<Vec<ModelToolCall>, RuntimeError> {
        Ok(Vec::new())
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
        let mut events = Vec::new();
        self.memory
            .record_first_token(&request.request_id, request.first_token_at);
        for event in request.tool_call_events {
            events.push(self.memory.push_event(&event.kind));
        }
        self.memory
            .messages
            .lock()
            .expect("messages")
            .push(request.assistant_message);
        let transition = apply(&self.memory, request.transition);
        if transition.changed {
            events.push(self.memory.push_event(&request.response_event.kind));
            if let Some(terminal) = &request.terminal_event {
                events.push(self.memory.push_event(&terminal.kind));
            }
        }
        Ok(CommitResult { transition, events })
    }

    fn fail_response(&self, request: FailResponseRequest) -> Result<CommitResult, RuntimeError> {
        // A failed request records the stamp too: "died before any visible
        // token" is the case a first-token deadline has to recognize, and it
        // is only visible if the failure path writes the column.
        self.memory
            .record_first_token(&request.request_id, request.first_token_at);
        // Mirrors `StorageTurnRepository::fail_response`: `KeepRunning` records
        // the request failure and leaves the turn exactly where it was — the
        // request event is emitted either way.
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
    fn session(&self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError> {
        Ok(Some(SessionSnapshot {
            session_id: session_id.clone(),
            state: SessionRunState::Active,
        }))
    }
}

struct MemoryEvents;

impl EventPublisher for MemoryEvents {
    fn publish(&self, _pointers: &[EventPointer]) {}
}

/// The smallest context port that satisfies the loop: the model sees the turn's
/// own messages, which is all the transcript assertions need.
struct EchoContext;

impl ContextPort for EchoContext {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError> {
        let mut messages: Vec<ChatMessage> = Vec::new();
        if !request.product_instruction.is_empty() {
            messages.push(ChatMessage {
                role: ChatRole::System,
                blocks: vec![ContentBlock::Text {
                    text: request.product_instruction.clone(),
                }],
            });
        }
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
        let estimated_input_tokens = messages.len() as u64;
        Ok(BuiltContextView {
            messages,
            estimated_input_tokens,
            dropped_history: 0,
        })
    }
}

struct NoTools;

impl ToolDispatch for NoTools {
    fn tool_schemas(&self) -> Vec<ToolSchema> {
        Vec::new()
    }

    fn dispatch_call(
        &self,
        _call: &CanonicalToolCall,
        _session_id: &SessionId,
        _workspace: &dyn WorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        Err(err("the liveness fixture advertises no tools"))
    }

    fn resume_operation(
        &self,
        _operation_id: &OperationId,
        _workspace: &dyn WorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        Err(err("the liveness fixture advertises no tools"))
    }
}

struct TestWorkspace;

impl WorkspaceContext for TestWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        static ID: std::sync::OnceLock<WorkspaceId> = std::sync::OnceLock::new();
        ID.get_or_init(|| WorkspaceId::new("wsp_liveness").expect("workspace id"))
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
            _ => "id_1".to_string(),
        }
    }
}

// ------------------------------------------------------------------- fixture

struct Fixture {
    runtime: Arc<AgentRuntime>,
    memory: Arc<Memory>,
    model: Arc<FakeModel>,
    budget: CodingBudget,
}

fn fixture(answers: Vec<Answer>, budget: CodingBudget) -> Fixture {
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
    let model = Arc::new(FakeModel::new(answers));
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
        budget,
    }
}

fn run(fixture: &Fixture) -> CodingReport {
    CodingLoop::new(
        Arc::clone(&fixture.runtime),
        Arc::new(NoTools),
        None,
        fixture.budget.clone(),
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
    .expect("the coding loop runs")
}

// ----------------------------------------------------------------- the tests

/// The claim Phase A exists for: a request that died before committing does not
/// take the turn with it. The turn completes on the next request.
#[test]
fn an_uncommitted_request_failure_keeps_the_turn_alive_and_the_loop_retries() {
    let fixture = fixture(
        vec![
            Answer::Fail {
                kind: ProviderErrorKind::Timeout,
                committed: false,
            },
            Answer::Text("done"),
        ],
        CodingBudget::default(),
    );
    let report = run(&fixture);

    assert!(
        matches!(report.outcome, CodingOutcome::Completed { .. }),
        "the retry must complete the turn: {:?}",
        report.outcome
    );
    assert_eq!(report.model_calls, 2, "one failure plus one answer");
    assert_eq!(fixture.model.call_count(), 2);
    assert!(
        !fixture.memory.states().contains(&TurnState::Failed),
        "a surviving request must never finalize the turn: {:?}",
        fixture.memory.states()
    );
    let kinds = fixture.memory.kinds();
    assert!(
        !kinds.contains(&"turn.failed".to_string()),
        "no turn.failed may be emitted for a request that lived: {kinds:?}"
    );
    assert!(
        kinds.contains(&"model.request.failed".to_string()),
        "the request failure itself must still be recorded: {kinds:?}"
    );
}

/// The nudge is the recovery path the truncated-response path already uses: the
/// model has to be told why its next turn starts where it does.
#[test]
fn the_recovery_nudge_reaches_the_turn_transcript() {
    let fixture = fixture(
        vec![
            Answer::Fail {
                kind: ProviderErrorKind::Connection,
                committed: false,
            },
            Answer::Text("done"),
        ],
        CodingBudget::default(),
    );
    run(&fixture);

    let transcript = fixture.memory.transcript();
    assert!(
        transcript.contains("The previous request did not complete"),
        "the nudge must be appended to the transcript: {transcript}"
    );
    assert!(
        transcript.contains("fake provider failure"),
        "the nudge must name the provider error: {transcript}"
    );
}

/// The gate that must not move: content the user already saw cannot be hidden,
/// so a committed failure still ends the turn.
#[test]
fn a_committed_request_failure_still_ends_the_turn() {
    let fixture = fixture(
        vec![
            Answer::Fail {
                kind: ProviderErrorKind::StreamInterrupted,
                committed: true,
            },
            Answer::Text("unreachable"),
        ],
        CodingBudget::default(),
    );
    let report = run(&fixture);

    assert!(
        matches!(report.outcome, CodingOutcome::Failed { .. }),
        "a committed failure must fail the turn: {:?}",
        report.outcome
    );
    assert_eq!(report.model_calls, 1, "no retry after visible content");
    assert!(fixture.memory.states().contains(&TurnState::Failed));
    assert!(fixture.memory.kinds().contains(&"turn.failed".to_string()));
}

/// The recovery is bounded by its own counter, not by `max_model_calls`: 27
/// calls before a request died was exactly the failure mode. The reason an
/// operator reads has to name the bound.
#[test]
fn the_request_failure_bound_stops_the_turn_and_names_itself() {
    let fixture = fixture(
        vec![Answer::Fail {
            kind: ProviderErrorKind::Timeout,
            committed: false,
        }],
        CodingBudget {
            max_model_calls: 200,
            max_request_timeouts: 2,
            ..CodingBudget::default()
        },
    );
    let report = run(&fixture);

    let reason = match &report.outcome {
        CodingOutcome::Failed { reason } => reason.clone(),
        other => panic!("the bound must stop the turn: {other:?}"),
    };
    assert!(
        reason.contains("max_request_timeouts = 2"),
        "the reason must name the bound: {reason}"
    );
    assert_eq!(
        report.model_calls, 3,
        "two survivable failures plus the one that exceeded the bound"
    );
    assert!(
        report.model_calls < 200,
        "the request bound must be independent of max_model_calls"
    );
}

/// G3.3: a turn that keeps *timing out* is stopped by the seconds it burned,
/// not by how many times it failed.
///
/// This is the test that would have caught G3 shipping unwired. The count-only
/// bound cannot see the difference between two instant failures and two 200 s
/// ones — it allows `max_request_timeouts` of each. The ledger sees the seconds,
/// and the seconds are what a turn actually has.
///
/// The budget is chosen so the two bounds disagree: a 1 s wall clock gives the
/// ledger an allowance of 300 ms (`DEAD_TIME_SHARE` 3/10), so the second timeout
/// exhausts it, while the failure *count* is still one short of the streak
/// bound of 3. Only the dead-time verdict can end this turn.
#[test]
fn the_dead_time_budget_stops_a_turn_before_the_failure_count_is_spent() {
    let fixture = fixture(
        vec![Answer::SlowFail {
            kind: ProviderErrorKind::Timeout,
            delay_ms: 200,
        }],
        CodingBudget {
            max_model_calls: 200,
            max_request_timeouts: 3,
            max_wall_ms: 1_000,
            ..CodingBudget::default()
        },
    );
    let report = run(&fixture);

    let reason = match &report.outcome {
        CodingOutcome::Failed { reason } => reason.clone(),
        other => panic!("a turn that keeps timing out must fail: {other:?}"),
    };
    assert!(
        reason.contains("dead time") && reason.contains("was not reached first"),
        "the dead-time budget must be the bound that fired, and the reason must \
         say so against the streak bound: {reason}"
    );
    assert!(
        reason.contains("300 ms allowance"),
        "the reason must carry the numbers an operator needs: {reason}"
    );
    assert_eq!(
        fixture.model.call_count(),
        2,
        "the second timeout exhausts the allowance; a third must never be dispatched"
    );
}

/// G3.1, end to end: the retry's deadline decays from what the last request
/// actually burned.
///
/// Ignored on purpose. A decay is only evidence once the failure has passed
/// `RETRY_ALLOWANCE_MS` (60 s), and that figure comes from a real `Instant`, so
/// proving this link honestly costs a real 61-second failure. It is opt-in
/// rather than deleted, because it is the only test that covers the two lines
/// carrying `decay_from_ms` from the decision into the next iteration — and a
/// capability that ships unwired is exactly what the other 9 tests in this file
/// failed to catch.
///
/// Run it deliberately:
/// ```text
/// cargo test -p wind-agent --locked --test request_liveness \
///   -- --ignored --test-threads=1 a_retry_decays
/// ```
#[test]
#[ignore = "costs a real 61 s provider failure; run deliberately"]
fn a_retry_decays_its_deadline_from_what_the_last_request_burned() {
    let fixture = fixture(
        vec![Answer::SlowFail {
            kind: ProviderErrorKind::Timeout,
            // Past the 60 s allowance, so it is evidence about latency.
            delay_ms: 61_000,
        }],
        CodingBudget {
            max_model_calls: 200,
            max_request_timeouts: 3,
            // Far longer than the failure, so the turn never runs out of clock
            // and the decay is the only thing that can shorten the retry.
            max_wall_ms: 3_600_000,
            ..CodingBudget::default()
        },
    );
    run(&fixture);

    let deadlines = fixture.model.deadlines();
    assert!(
        deadlines.len() >= 2,
        "the turn must have retried: {deadlines:?}"
    );
    // Halved from ~61 s and floored at the allowance: 60 s, not another 61 s
    // and not the full configured deadline again.
    assert_eq!(
        deadlines[1],
        Some(60_000),
        "a 61 s failure decays to the allowance floor: {deadlines:?}"
    );
}

#[test]
fn a_run_with_no_work_is_stopped_by_the_two_tier_model_budget() {
    let fixture = fixture(
        vec![Answer::Text("never reached")],
        CodingBudget {
            max_model_calls: 0,
            ..CodingBudget::default()
        },
    );
    let report = run(&fixture);

    let reason = match &report.outcome {
        CodingOutcome::Failed { reason } => reason.clone(),
        other => panic!("an out-of-budget run must fail: {other:?}"),
    };
    assert_eq!(
        reason, "model call budget exhausted without progress at 0/0 (ceiling 1)",
        "the two-tier reason must name the numbers, not a flat 'budget exhausted'"
    );
    assert_eq!(
        fixture.model.call_count(),
        0,
        "the budget is checked before the next model call, never after"
    );
}

/// G0: `first_token_at` finally has a writer.
///
/// P40's root-cause evidence read `first_token_at=None` as "no visible token
/// yet, stream alive", and that line could never be wrong because **nothing
/// ever wrote the column** — `mark_streaming` had no caller. So a dead
/// measurement shaped a live conclusion.
///
/// The agent cannot write it mid-stream: the column needs a transaction and
/// G03 §49 keeps the network call outside one. The stamp is taken in memory by
/// the consumer and persisted by the commit transaction, which is why these
/// tests assert on `MemoryRepository` — the value that reaches storage.
#[test]
fn a_visible_token_is_stamped_on_the_commit_that_stores_the_request() {
    let fixture = fixture(
        vec![Answer::Text("hello")],
        CodingBudget {
            max_model_calls: 4,
            ..CodingBudget::default()
        },
    );
    run(&fixture);

    let stamps = fixture
        .memory
        .first_tokens
        .lock()
        .expect("first_tokens")
        .clone();
    assert_eq!(stamps.len(), 1, "one request, one recorded stamp");
    assert_eq!(
        stamps[0].1,
        Some(now()),
        "a text delta must produce a first_token_at on the completed request"
    );
}

/// The informative case: a request that died before any visible token records
/// `None`, and a request that streamed then died records the stamp. This is the
/// distinction a first-token deadline exists to make, and it only exists if the
/// failure path writes the column too — a stamp written solely on success could
/// never distinguish "slow" from "never started".
#[test]
fn a_failed_request_records_whether_it_ever_produced_a_visible_token() {
    let fixture = fixture(
        vec![
            // Visible content first, then the provider dies.
            Answer::Fail {
                kind: ProviderErrorKind::Timeout,
                committed: true,
            },
        ],
        CodingBudget {
            max_model_calls: 4,
            ..CodingBudget::default()
        },
    );
    run(&fixture);

    let stamps = fixture
        .memory
        .first_tokens
        .lock()
        .expect("first_tokens")
        .clone();
    assert!(
        !stamps.is_empty(),
        "the failed request must still record a stamp"
    );
    assert_eq!(
        stamps[0].1,
        Some(now()),
        "a request that streamed before failing keeps its first-token stamp"
    );
}

/// The other half of the same distinction, and the one P40 actually needed: a
/// request that dies before any visible token must record `None`, not inherit
/// the previous request's stamp or a placeholder.
///
/// This is the case a first-token deadline has to recognize. It is also the
/// case that Phase A made common — 16 of 130 requests in `a-mimo-10` — and the
/// reason the column has to be written by the failure path.
#[test]
fn a_request_that_dies_before_any_visible_token_records_no_stamp() {
    let fixture = fixture(
        // `committed: false` emits no TextDelta, so the request never produces
        // a user-facing token before dying.
        vec![Answer::Fail {
            kind: ProviderErrorKind::Timeout,
            committed: false,
        }],
        CodingBudget {
            max_model_calls: 8,
            ..CodingBudget::default()
        },
    );
    run(&fixture);

    let stamps = fixture
        .memory
        .first_tokens
        .lock()
        .expect("first_tokens")
        .clone();
    assert!(
        !stamps.is_empty(),
        "the failed request must still record a stamp"
    );
    assert!(
        stamps.iter().all(|(_, at)| at.is_none()),
        "a request that never streamed a visible token records None, not a stamp: {stamps:?}"
    );
}
