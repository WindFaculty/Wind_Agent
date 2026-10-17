//! P2.1b, end to end: a durable `turn.cancel` raised by *another process* must
//! stop a model stream that is **already in flight**.
//!
//! The four unit tests in `src/cancellation/in_flight.rs` prove the poller
//! reads a turn row and fires a token. None of them prove the *wiring*: that
//! the watch is actually held across `self.model.stream(..)` in
//! `src/execution/model_step.rs:242-244`, that the token it fires is the very
//! token the provider is holding, and that a stream cut this way ends the turn
//! as CANCELLED rather than as some other failure. Delete the wiring — leave
//! `in_flight.rs` exactly as it is — and every unit test in that file still
//! passes. These are the tests that notice.
//!
//! ## The fake model has to honour its token
//!
//! `deadline_probe.rs`'s `FakeModel` sleeps through its delay and returns a
//! completed outcome, ignoring the `CancelToken` it is handed. That is the
//! right shape for a wall-clock test and the wrong shape for this one: a fake
//! that ignores the token cannot distinguish "P2.1b works" from "P2.1b does
//! nothing", because both leave it returning a completed outcome after the
//! full delay. So [`CancellingModel`] polls the token in slices and returns a
//! `ProviderErrorKind::Cancelled` error the moment it fires — which is what a
//! real provider does through the router's cancel bridge
//! (`wind-model/src/application/attempt.rs:165-188`).
//!
//! ## What each test can and cannot fail on
//!
//! * `a_durable_cancel_raised_while_the_stream_runs_stops_the_turn` — the claim.
//! * `a_turn_whose_flag_is_never_raised_runs_the_whole_stream` — **the
//!   falsifier.** Without it the first test would also pass for a fake that
//!   returns instantly, and "the turn returned Cancelled" would carry no
//!   information about how long it took.
//! * `the_watch_stops_reading_the_turn_when_the_stream_ends` — the leak. This
//!   one is deterministic rather than timing-based, and the reason is in
//!   `in_flight.rs`: the poller parks in `recv_timeout` (`:209`) and `Drop`
//!   joins it (`:155-195`), so by the time `stream_model_step` returns the
//!   thread is already gone. The sleep that test performs is belt-and-braces
//!   for any path this file has not read — it is not what the assertion rests
//!   on.
//!
//! None of this touches storage, a network, or another OS process. The
//! cross-process hop is modelled the way the durable path models it: a writer
//! flips `TurnSnapshot::cancel_requested` and nothing else — the turn row is
//! *not* made terminal, because only the runner may write that state
//! (`src/domain/turn_state.rs:21-27`).

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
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
    AgentConfig, AgentRuntime, BuiltContextView, ContextPort, ContextRequest, EventPointer,
    EventPublisher, NullConsumer, SessionReader, SessionRunState, SessionSnapshot,
    TransitionIntent, TransitionResult, TurnMessage as AgentTurnMessage, TurnOutcome, TurnPhase,
    TurnSnapshot, TurnState, TurnStateMachine, VerificationState,
};
use wind_kernel::{
    Clock, CorrelationId, EventId, IdKind, IdSource, RuntimeError, SessionId, Timestamp, TurnId,
};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, CommitmentState, ContentBlock,
    FinishReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError, ProviderErrorKind,
    ProviderMetadata,
};

const CORRELATION: &str = "corr_in_flight";

/// How long one model call occupies the thread when nothing stops it.
const STREAM_DELAY_MS: u64 = 4_000;

/// How long after the stream is demonstrably in flight the second "process"
/// writes the durable flag. Long enough that P2.1a's pre-dispatch read has
/// provably already returned, short enough to be a mid-stream event.
const CANCEL_AFTER: Duration = Duration::from_millis(200);

/// The ceiling a cut stream must come back under — and deliberately *half* the
/// full delay, so a stream that ran to completion cannot satisfy it by
/// accident.
///
/// The detection chain is one 50 ms watcher poll (`in_flight.rs`, module docs)
/// plus one slice of the provider's own poll, so ~270 ms is the expectation
/// once the fixture's own 200 ms hold is counted. 2 s leaves an order of
/// magnitude for a loaded machine while staying well under the 4 s a complete
/// run occupies.
const CUT_BUDGET: Duration = Duration::from_millis(STREAM_DELAY_MS / 2);

/// The provider's poll granularity. `providers/scripted.rs` uses 10 ms a slice;
/// this fake borrows the same figure so the measured detection time means
/// something.
const PROVIDER_POLL_MS: u64 = 10;
const PROVIDER_POLL: Duration = Duration::from_millis(PROVIDER_POLL_MS);

/// How long a canceller waits for the stream to actually start before giving
/// up and failing the test loudly rather than writing the flag into the void.
const STREAM_ENTRY_WAIT: Duration = Duration::from_secs(10);

/// How long the leak test watches a finished turn for a poller that should no
/// longer exist. Ten watcher intervals.
const LEAK_WATCH: Duration = Duration::from_millis(500);

fn session() -> SessionId {
    SessionId::new("ses_in_flight").expect("session id")
}

fn turn() -> TurnId {
    TurnId::new("trn_in_flight").expect("turn id")
}

fn correlation() -> CorrelationId {
    CorrelationId::new(CORRELATION).expect("correlation id")
}

fn now() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).expect("timestamp")
}

// ----------------------------------------------------------------- the gate

/// One-shot "the model stream is now in flight".
///
/// This exists to make an ordering an ordering. Without it the canceller thread
/// would sleep 200 ms and hope the stream had started, and on a slow machine it
/// might not have — the flag would then land *before* `prepare_turn_step` read
/// the row, and `execute_turn.rs:165-167` (P2.1a) would cancel the turn on its
/// own. The test would go green and prove nothing about P2.1b.
struct Gate {
    open: Mutex<bool>,
    signal: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self {
            open: Mutex::new(false),
            signal: Condvar::new(),
        }
    }

    fn open(&self) {
        *self.open.lock().expect("gate") = true;
        self.signal.notify_all();
    }

    /// Returns `false` if the stream never started within `within`, so the
    /// caller fails on a fact rather than hanging a thread.
    fn wait_open(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut open = self.open.lock().expect("gate");
        while !*open {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, timeout) = self.signal.wait_timeout(open, remaining).expect("gate");
            open = guard;
            if timeout.timed_out() && !*open {
                return false;
            }
        }
        true
    }
}

// -------------------------------------------------------------- fake model

/// A model that behaves like a real one about cancellation.
///
/// The difference from `deadline_probe.rs`'s fixture is the whole point of this
/// file, so it is stated rather than left for a reader to infer: the token is
/// polled in slices, and a fired token becomes a `Cancelled` provider error.
/// The router already does this for every real provider
/// (`attempt.rs:165-188`); without it here, "the turn was cancelled" and "the
/// turn ran to completion and then noticed" are the same observation.
struct CancellingModel {
    delay_ms: u64,
    /// Stream invocations.
    calls: AtomicU32,
    /// Invocations that ended because the token fired. This is the fact that
    /// the cancellation reached the *provider* rather than only the loop around
    /// it — the loop could have cut the turn short some other way.
    cut: AtomicU32,
    entered: Arc<Gate>,
}

impl CancellingModel {
    fn new(delay_ms: u64, entered: Arc<Gate>) -> Self {
        Self {
            delay_ms,
            calls: AtomicU32::new(0),
            cut: AtomicU32::new(0),
            entered,
        }
    }

    fn call_count(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }

    fn cut_count(&self) -> u32 {
        self.cut.load(Ordering::SeqCst)
    }
}

impl ModelPort for CancellingModel {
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
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // From here the request is in flight. Announcing it is what lets the
        // canceller below be certain it is cancelling a *running* stream rather
        // than a turn that has not started yet.
        self.entered.open();

        let slices = self.delay_ms.div_ceil(PROVIDER_POLL_MS);
        for _ in 0..slices {
            if cancel.wait_timeout(PROVIDER_POLL) {
                self.cut.fetch_add(1, Ordering::SeqCst);
                return Err(ModelError {
                    error: ProviderError::new(
                        ProviderErrorKind::Cancelled,
                        "the request was cancelled while the stream was in flight",
                    ),
                    // The *kind* is what forces the terminal outcome:
                    // `failure_outcome` refuses to recover a cancellation
                    // whatever `committed` says
                    // (`execution/transition.rs:61-68`). `committed: false` is
                    // the honest report here — nothing was streamed, so
                    // nothing was stored.
                    committed: false,
                    commitment_reason: None,
                    attempts: Vec::new(),
                });
            }
        }

        let attempt = AttemptSummary {
            instance_id: "fake-1".to_string(),
            model_id: request.model.clone(),
            provider_id: "fake".to_string(),
            attempt: 1,
            committed: false,
            error: None,
            elapsed_ms: self.delay_ms,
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
    events: Mutex<Vec<String>>,
    sequence: AtomicU32,
    /// Every read of the turn row, whoever asked for it: the agent's own
    /// pre-step read and the watcher's polls both land here. The leak test
    /// needs both — the count to tell "the watch existed" from "the watch was
    /// never started", and its stability afterwards to tell "the watch ended".
    turn_reads: AtomicU64,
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
            events: Mutex::new(Vec::new()),
            sequence: AtomicU32::new(0),
            turn_reads: AtomicU64::new(0),
        }
    }

    /// What `wind cancel` in a second terminal does: write the durable flag and
    /// stop. Deliberately *not* a terminal state — only the runner may write
    /// one, which is exactly why a second process cannot cut a turn on its own
    /// and needs the watcher to carry the news in-process.
    fn request_cancel(&self) {
        self.turn.lock().expect("turn").cancel_requested = true;
    }

    fn cancel_requested(&self) -> bool {
        self.turn.lock().expect("turn").cancel_requested
    }

    fn turn_reads(&self) -> u64 {
        self.turn_reads.load(Ordering::SeqCst)
    }

    fn state(&self) -> TurnState {
        self.turn.lock().expect("turn").state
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

    fn messages(&self) -> Vec<TurnMessage> {
        self.messages.lock().expect("messages").clone()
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
        }
    }
    result
}

impl TurnRepository for MemoryRepository {
    fn turn(&self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
        self.memory.turn_reads.fetch_add(1, Ordering::SeqCst);
        let row = self.memory.turn.lock().expect("turn").clone();
        Ok((row.session_id == session() && *turn_id == turn()).then_some(row))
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
        let transition = apply(&self.memory, request.transition);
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

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        now()
    }
}

struct FixedIds;

impl IdSource for FixedIds {
    fn next_id(&self, _kind: IdKind) -> String {
        "id_in_flight".to_string()
    }
}

// ------------------------------------------------------------------- fixture

struct Fixture {
    runtime: Arc<AgentRuntime>,
    memory: Arc<Memory>,
    model: Arc<CancellingModel>,
    gate: Arc<Gate>,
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
    let gate = Arc::new(Gate::new());
    let model = Arc::new(CancellingModel::new(delay_ms, Arc::clone(&gate)));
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
        gate,
    }
}

/// Run one direct turn, timing it.
fn run(fixture: &Fixture, cancel: &CancelToken) -> (TurnOutcome, Duration) {
    let started = Instant::now();
    let report = fixture
        .runtime
        .run_turn(&turn(), &correlation(), &mut NullConsumer, cancel)
        .expect("the turn runs to a report");
    let elapsed = started.elapsed();
    (report.outcome, elapsed)
}

// ----------------------------------------------------------------- the tests

/// **The claim P2.1b exists for.** A `turn.cancel` written by another process
/// while the request is already streaming must stop that stream, and the turn
/// must end CANCELLED — instead of the model running its full course and the
/// flag being noticed at the next step, which is all P2.1a ever did.
///
/// The ordering the gate buys: the canceller cannot write the flag until
/// `stream_model_step` has entered `self.model.stream(..)`, so the one read of
/// `cancel_requested` that P2.1a performs (`execute_turn.rs:165-167`) has
/// already happened and returned `false`. Whatever cuts this turn, it is not
/// P2.1a.
#[test]
fn a_durable_cancel_raised_while_the_stream_runs_stops_the_turn() {
    let fixture = fixture(STREAM_DELAY_MS);
    let cancel = CancelToken::new();

    // The second "process": it waits for the stream to be genuinely in flight,
    // then writes the durable flag and does nothing else.
    let canceller = {
        let memory = Arc::clone(&fixture.memory);
        let gate = Arc::clone(&fixture.gate);
        std::thread::spawn(move || {
            assert!(
                gate.wait_open(STREAM_ENTRY_WAIT),
                "the model stream never started, so nothing was cancelled mid-flight"
            );
            std::thread::sleep(CANCEL_AFTER);
            memory.request_cancel();
        })
    };

    let (outcome, elapsed) = run(&fixture, &cancel);
    canceller.join().expect("the canceller thread");

    assert_eq!(
        fixture.model.call_count(),
        1,
        "one model request: the cut has to happen inside the stream, not by \
         skipping it"
    );
    assert_eq!(
        fixture.model.cut_count(),
        1,
        "the provider must be the thing that stopped: the token reached the \
         live stream, it did not merely end the turn from the outside"
    );
    assert!(
        cancel.is_cancelled(),
        "the token that fired must be the caller's own token — a private copy \
         inside the watch would cut the provider and leave the caller \
         believing the turn is still running"
    );
    assert!(
        elapsed < CUT_BUDGET,
        "a stream cut at ~{CANCEL_AFTER:?} must come back in well under its \
         full {STREAM_DELAY_MS} ms: took {elapsed:?}"
    );

    // The durable row and the report must agree, and both must say cancelled
    // rather than failed. A stream cut by a *timeout* would also end early and
    // would report FAILED; these two assertions are what separate "the cancel
    // landed" from "something else went wrong quickly".
    assert_eq!(
        fixture.memory.state(),
        TurnState::Cancelled,
        "a cancellation must finalise the turn as CANCELLED, not FAILED"
    );
    match &outcome {
        TurnOutcome::Cancelled { .. } => {}
        other => panic!("a cancel cut the stream in flight, so that is the report: {other:?}"),
    }
    let kinds = fixture.memory.kinds();
    assert!(
        kinds.contains(&"turn.cancelled".to_string()),
        "the operator has to see the cancellation: {kinds:?}"
    );
    assert!(
        !kinds.contains(&"turn.failed".to_string()),
        "a cancelled turn is not a failed turn: {kinds:?}"
    );
    assert!(
        !fixture
            .memory
            .messages()
            .iter()
            .any(|message| message.role == "assistant"),
        "a request cut before any token stored no answer to store"
    );
}

/// **The falsifier.** With the flag never raised, the same fixture must run the
/// stream to its full length and complete the turn.
///
/// Without this test the one above proves nothing about elapsed time: a fake
/// that returned instantly, a watcher that fired the token unconditionally, or
/// a runtime that skipped the provider entirely would all go green. Here the
/// token must stay clear, the provider must not report a cut, and the wall clock
/// must show the delay actually happened.
#[test]
fn a_turn_whose_flag_is_never_raised_runs_the_whole_stream() {
    let fixture = fixture(STREAM_DELAY_MS);
    let cancel = CancelToken::new();

    let (outcome, elapsed) = run(&fixture, &cancel);

    // 90% of the delay, not 100%: this assertion's job is to tell "the thread
    // was occupied" (~4 s) from "the fake returned at once" (~0 ms), and the
    // 1.8 s of daylight above `CUT_BUDGET` is what actually does that. Pinning
    // the exact figure would buy nothing and add a knife-edge — the fake waits
    // on a condvar 400 times, and no platform promises each wait is not a
    // microsecond short.
    assert!(
        elapsed >= Duration::from_millis(STREAM_DELAY_MS * 9 / 10),
        "the stream must occupy the thread for its delay — otherwise the \
         cancellation test above would pass on a fake that returns at once: \
         {elapsed:?} of {STREAM_DELAY_MS} ms"
    );
    assert_eq!(fixture.model.call_count(), 1, "one model request");
    assert_eq!(
        fixture.model.cut_count(),
        0,
        "nobody asked for a cancellation, so the provider must not have seen one"
    );
    assert!(
        !cancel.is_cancelled(),
        "the watcher fired a token nobody asked about"
    );
    assert!(
        !fixture.memory.cancel_requested(),
        "this test never writes the flag, so the fixture itself is broken if it did"
    );
    match &outcome {
        TurnOutcome::Completed { .. } => {}
        other => panic!("an un-cancelled turn must complete: {other:?}"),
    }
    assert_eq!(
        fixture.memory.state(),
        TurnState::Completed,
        "the turn finished its request normally"
    );
}

/// **The leak.** The watch is a thread per model step. If dropping it did not
/// end the poller, every request would leave a thread reading the turn row for
/// the life of the process — and for a turn that completed normally, nothing
/// else would ever notice.
///
/// This is deterministic rather than a race: `Drop for InFlightCancelWatch`
/// joins the poller (`in_flight.rs:155-195`) and the poller is parked in
/// `recv_timeout` rather than sleeping a fixed interval (`:209`), so by the
/// time `stream_model_step` returns the thread is already gone. The sleep is
/// there so a regression fails as a visible surplus of reads rather than as
/// nothing at all.
///
/// The first assertion is the one that keeps the second honest: it proves the
/// watch really was polling during the step, so a fixture where the watch was
/// never started at all cannot pass by having nothing to leak.
#[test]
fn the_watch_stops_reading_the_turn_when_the_stream_ends() {
    // Long enough for the watcher to poll several times (50 ms a poll), short
    // enough that a missing drop does not sit out the full delay.
    let fixture = fixture(400);
    let cancel = CancelToken::new();

    let (outcome, _) = run(&fixture, &cancel);
    assert!(
        matches!(outcome, TurnOutcome::Completed { .. }),
        "the leak is only interesting on the path where the stream finishes on \
         its own — a cancelled stream ends the poller by definition: {outcome:?}"
    );

    let after_turn = fixture.memory.turn_reads();
    assert!(
        after_turn >= 3,
        "the watch polled {} time(s) across a 400 ms stream; with one read from \
         the agent's own pre-step load, anything under 3 means the watch never \
         ran and this test would pass by having nothing to leak",
        after_turn
    );

    std::thread::sleep(LEAK_WATCH);

    assert_eq!(
        fixture.memory.turn_reads(),
        after_turn,
        "the poller kept reading the turn row after the turn was over: the \
         watch outlived the model step"
    );
}
