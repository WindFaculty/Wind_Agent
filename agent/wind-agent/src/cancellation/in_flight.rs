//! P2.1b: a durable `turn.cancel` must stop a model stream that is **already
//! in flight**, not only the step that follows it.
//!
//! P2.1a made the flag durable, and `AgentRuntime::run_turn_step_with_context`
//! (`agent/wind-agent/src/execution/execute_turn.rs:165-167`) reads it once
//! before dispatch. That is the whole of what it built: a turn sitting in the
//! middle of `ModelPort::stream` runs that request to completion, and only
//! then notices on the next step. `wind cancel` from a second terminal
//! therefore looked like it did nothing until the model happened to stop
//! talking.
//!
//! This is the other half. While a stream is in flight, a watcher re-reads the
//! turn row and fires the *same* `CancelToken` the in-process Ctrl-C path fires.
//! Nothing downstream is new: the router's cancel bridge
//! (`wind-model/src/application/attempt.rs:165-188`) is already forwarding that
//! token to the live provider, so setting it is the whole lever. There is still
//! exactly one cancellation path, which is the property P2.1a was careful to
//! keep.
//!
//! ## Why the poll interval is what it is
//!
//! The plan requires this frequency to be measured rather than guessed
//! (`docs/codex-adoption-plan.md:436-439`). Two measurements, one on each side
//! of the decision, and they point in opposite directions:
//!
//! * **The read is free enough not to constrain anything.** The poller issues
//!   exactly the query `TurnRepository::get` issues
//!   (`wind-adapters/src/persistence/agent/turn.rs:35-41`): a keyed point
//!   lookup on `turns`. Measured on the real corpus — 220 samples over 223
//!   databases, `benchmark_runs/harness/measure_turn_lookup.py` — p50 ≈ 4.5 µs
//!   and a p99 in the 9–16 µs band across runs, max 19.6 µs. At that scale
//!   run-to-run noise is the larger term, which is itself the point: the p99 is
//!   under 0.04% of a 50 ms interval, so read cost does not set this number at
//!   any interval anyone would consider.
//! * **Nothing downstream sets a floor either.** An earlier draft of this
//!   comment argued the interval had to match the transport's `recv_timeout`
//!   ceiling, because a faster poll would "detect a flag the transport cannot
//!   notice any sooner". That stopped being true when P2.1c gave the bridge its
//!   own condvar wakeup: `attempt.rs:30-35` records the bridge returning the
//!   moment the caller's token fires, and `attempt.rs:126-134` measures the
//!   result — `cross_thread` p50 67.25 ms → 10.87 ms, with the poll "no longer
//!   on the cancel path at all". The transport is faster than any poll interval
//!   worth choosing.
//!
//! So 50 ms is a *choice*, and the honest reason is the shape of the flag: it is
//! written at most once per human action, so the loop is detecting an event
//! that arrives in bursts of one, and the only cost of a shorter interval is
//! steady read traffic on a shared database for latency no operator is asking
//! for. 50 ms keeps a `wind cancel` feeling immediate without turning a turn
//! into a polling client. It is a tunable constant, not a derived floor, and a
//! future change to the bridge does not automatically change it.
//!
//! Worst-case detection for a cross-process cancel is therefore one poll
//! (50 ms), plus the bridge's condvar wakeup (microseconds, not a slice), plus
//! the provider's own 20 ms poll (`providers/openrouter.rs:422-426`): **~70 ms**,
//! against a measured 11.22 ms p50 for an in-process cancel. That gap is the
//! price of the flag crossing a process boundary through SQLite, and it is
//! stated rather than hidden.
//!
//! ## The limit this does not remove
//!
//! A cancel that commits inside the *last* poll window of a stream which then
//! returns `Ok` is still lost: the watch drops at the end of `stream_model_step`
//! and `commit_successful_response` carries `Finish(TurnState::Completed)`
//! without consulting either the token or the flag. P2.1a had the same hole over
//! a strictly wider window; this narrows it to one interval. Closing it means
//! teaching the transition to refuse `Finish(Completed)` while a cancel is
//! pending, which is state-machine scope, not watch scope.

use crate::ports::turn_repository::TurnRepository;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wind_kernel::TurnId;
use wind_model::domain::CancelToken;

/// How often the watcher re-reads the turn row while a stream is in flight.
///
/// A chosen constant, not a derived floor — see the module docs for what it
/// trades and what it deliberately does not.
pub(crate) const DURABLE_CANCEL_POLL: Duration = Duration::from_millis(50);

/// How long `Drop` waits for the poller before giving up on it.
///
/// The poller is parked in `recv_timeout` and exits immediately, so this is
/// never reached in the normal case. It exists for the one that is not: the
/// poller can be inside `repository.turn()`, and that read is bounded by
/// SQLite's `busy_timeout` (5 s by default, `configuration/model.rs:20`) rather
/// than by anything here. Without this the model step's return path — and with
/// it the whole turn — would stall for that read. Matches the grace window the
/// provider worker gets one layer down (`wind-model/src/application/
/// attempt.rs:294-312`), which detaches rather than blocks for the same reason.
const POLLER_JOIN_GRACE: Duration = Duration::from_millis(500);

/// Fires the caller's [`CancelToken`] when another process has asked for this
/// turn to stop.
///
/// Dropping the watch ends it: the sender is dropped first, which makes the
/// poller's `recv_timeout` return `Disconnected` at once, so the join does not
/// put a poll interval on the return path of every model step.
pub(crate) struct InFlightCancelWatch {
    turn_id: TurnId,
    stop: Option<Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl InFlightCancelWatch {
    /// Start watching `turn_id` for a durable cancel request.
    ///
    /// Returns `None` when the watcher thread could not be spawned, which
    /// degrades to P2.1a's behaviour (the flag is seen at the next step) rather
    /// than failing the turn: a thread the platform will not give us is not a
    /// reason to refuse a request the agent can otherwise serve. The failure is
    /// logged, because a silent degradation here is indistinguishable from
    /// "the mechanism works and the flag was late" — the one thing an operator
    /// debugging `wind cancel` cannot afford to be unable to tell.
    pub(crate) fn start(
        repository: Arc<dyn TurnRepository>,
        turn_id: &TurnId,
        token: &CancelToken,
    ) -> Option<Self> {
        let (stop, stop_rx) = mpsc::channel::<()>();
        let watched = turn_id.clone();
        let token = token.clone();
        let join = match std::thread::Builder::new()
            .name("wind-durable-cancel".to_string())
            .spawn(move || poll_until_cancelled(repository, watched, token, stop_rx))
        {
            Ok(join) => join,
            Err(error) => {
                tracing::warn!(
                    turn_id = %turn_id,
                    event = "durable_cancel.watch_not_started",
                    %error,
                    "could not spawn the durable cancel watcher; a `wind cancel` from \
                     another process will only be seen at the next model step"
                );
                return None;
            }
        };
        tracing::debug!(
            turn_id = %turn_id,
            poll_ms = DURABLE_CANCEL_POLL.as_millis() as u64,
            "watching for a durable cancel while the model stream is in flight"
        );
        Some(Self {
            turn_id: turn_id.clone(),
            stop: Some(stop),
            join: Some(join),
        })
    }
}

impl Drop for InFlightCancelWatch {
    fn drop(&mut self) {
        // Dropping the sender is the stop signal, and it is immediate: the
        // poller is parked in `recv_timeout`, not sleeping a fixed interval.
        drop(self.stop.take());
        let Some(join) = self.join.take() else {
            return;
        };
        let deadline = Instant::now() + POLLER_JOIN_GRACE;
        while !join.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if join.is_finished() {
            // A panic inside the poller must not take the model step down with
            // it, so the result is dropped rather than unwrapped — but it is
            // not dropped silently. The realistic source is the storage layer
            // (`database/reader.rs:57` expects on a pool mutex), and a poisoned
            // pool would otherwise turn into "durable cancel was off this step",
            // which looks exactly like P2.1a running as designed.
            if let Err(_panic) = join.join() {
                tracing::warn!(
                    turn_id = %self.turn_id,
                    event = "durable_cancel.poller_panicked",
                    "the durable cancel poller panicked; a durable cancel will only \
                     be seen at the next model step"
                );
            }
        } else {
            tracing::warn!(
                turn_id = %self.turn_id,
                event = "durable_cancel.poller_detached",
                grace_ms = POLLER_JOIN_GRACE.as_millis() as u64,
                "the durable cancel poller is stuck in a storage read and did not \
                 stop within the grace window; it will exit once that read returns"
            );
            // Detach rather than block. The poller holds no concurrency permit
            // and it re-checks the stop channel as soon as the read returns, so
            // it cannot outlive the read.
        }
    }
}

/// Re-read the turn row until it says a cancel was requested.
///
/// An unreadable turn is not a "no": it is an unknown, and the loop retries
/// rather than concluding anything. The only conclusion this loop can reach is
/// the one the row states.
fn poll_until_cancelled(
    repository: Arc<dyn TurnRepository>,
    turn_id: TurnId,
    token: CancelToken,
    stop_rx: mpsc::Receiver<()>,
) {
    loop {
        match stop_rx.recv_timeout(DURABLE_CANCEL_POLL) {
            // Either an explicit stop, or the watch was dropped.
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        match repository.turn(&turn_id) {
            Ok(Some(snapshot)) if snapshot.cancel_requested => {
                token.cancel();
                return;
            }
            // A turn that is not there has nothing to cancel, and a turn that
            // is there and did not ask is the answer we expected. Both keep
            // polling: the row can legitimately be absent for a turn the
            // repository has not materialised yet, and this loop's lifetime is
            // the stream's either way.
            Ok(Some(_)) | Ok(None) => {}
            Err(error) => {
                tracing::debug!(
                    turn_id = %turn_id,
                    %error,
                    "durable cancel poll could not read the turn; retrying"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::state::TurnState;
    use crate::domain::turn_state::TurnSnapshot;
    use crate::ports::turn_repository::{
        ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
        DispatchModelStepRequest, DispatchModelStepResult, FailResponseRequest,
        FinalizeTurnRequest, FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult,
        ModelRequestInfo, ModelToolCall, SetPhaseRequest, SetPhaseResult, StartModelStepRequest,
        StartModelStepResult, TurnMessage, VerificationRun,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use wind_kernel::{RuntimeError, SessionId};

    /// A repository that answers `turn` from a flag a test can flip, and counts
    /// the reads so a test can assert the poll happened — and that it stopped.
    #[derive(Default)]
    struct FlagRepository {
        cancel: AtomicBool,
        reads: AtomicU64,
    }

    impl FlagRepository {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn request_cancel(&self) {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }

    impl TurnRepository for FlagRepository {
        fn turn(&self, _turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(Some(TurnSnapshot {
                session_id: SessionId::new("ses_cancel").expect("a fixed session id"),
                state: TurnState::Running,
                execution_phase: None,
                cancel_requested: self.cancel.load(Ordering::SeqCst),
            }))
        }

        fn max_turn_ordinal(&self, _session_id: &SessionId) -> Result<u64, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn turn_messages(&self, _turn_id: &TurnId) -> Result<Vec<TurnMessage>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn session_messages(
            &self,
            _session_id: &SessionId,
            _limit: u64,
        ) -> Result<Vec<TurnMessage>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn max_message_ordinal(&self, _turn_id: &TurnId) -> Result<Option<u64>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn tool_calls_for_turn(
            &self,
            _turn_id: &TurnId,
        ) -> Result<Vec<ModelToolCall>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn tool_calls_for_request(
            &self,
            _request_id: &str,
        ) -> Result<Vec<ModelToolCall>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn nonterminal_requests(&self) -> Result<Vec<ModelRequestInfo>, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn verification_run_count(&self, _turn_id: &TurnId) -> Result<u32, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn insert_message(&self, _message: TurnMessage) -> Result<(), RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn start_model_step(
            &self,
            _request: StartModelStepRequest,
        ) -> Result<StartModelStepResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn dispatch_model_step(
            &self,
            _request: DispatchModelStepRequest,
        ) -> Result<DispatchModelStepResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn complete_response(
            &self,
            _request: CompleteResponseRequest,
        ) -> Result<CommitResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn fail_response(
            &self,
            _request: FailResponseRequest,
        ) -> Result<CommitResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn finalize_turn(
            &self,
            _request: FinalizeTurnRequest,
        ) -> Result<FinalizeTurnResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn set_turn_phase(
            &self,
            _request: SetPhaseRequest,
        ) -> Result<SetPhaseResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn clear_turn_hold(
            &self,
            _request: ClearHoldRequest,
        ) -> Result<ClearHoldResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn interrupt_request(
            &self,
            _request: InterruptRequestRequest,
        ) -> Result<InterruptRequestResult, RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn start_verification_run(&self, _run: VerificationRun) -> Result<(), RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
        fn finish_verification_run(
            &self,
            _verification_id: &str,
            _state: crate::domain::state::VerificationState,
            _result_json: &str,
            _finished_at: wind_kernel::Timestamp,
        ) -> Result<(), RuntimeError> {
            unimplemented!("the watcher only reads the turn")
        }
    }

    /// The falsifier for P2.1b: a cancel requested by *another* process while
    /// the stream is running must reach the token, instead of waiting for the
    /// step after this one.
    #[test]
    fn a_cancel_requested_while_the_stream_runs_fires_the_token() {
        let repository = FlagRepository::new();
        let token = CancelToken::new();
        let watch = InFlightCancelWatch::start(repository.clone(), &turn_id("trn_cancel"), &token)
            .expect("the watcher thread starts");

        assert!(!token.is_cancelled(), "nothing has asked yet");
        repository.request_cancel();

        assert!(
            wait_for(|| token.is_cancelled(), Duration::from_secs(5)),
            "a durable cancel request never reached the token while the stream was in flight"
        );
        drop(watch);
    }

    /// The watcher must not fire a token nobody asked about — otherwise the
    /// test above would also pass if the poller cancelled unconditionally.
    #[test]
    fn an_uncancelled_turn_is_never_cancelled() {
        let repository = FlagRepository::new();
        let token = CancelToken::new();
        let watch = InFlightCancelWatch::start(repository.clone(), &turn_id("trn_quiet"), &token)
            .expect("the watcher thread starts");

        std::thread::sleep(DURABLE_CANCEL_POLL * 8);
        assert!(
            !token.is_cancelled(),
            "the watcher fired without a cancel request"
        );
        assert!(
            repository.reads.load(Ordering::SeqCst) >= 3,
            "the watcher never polled, so the test above would prove nothing"
        );
        drop(watch);
    }

    /// Dropping the watch must stop the polling, or every model step would
    /// leave a thread reading the turn row for the rest of the process's life.
    #[test]
    fn dropping_the_watch_stops_the_polling() {
        let repository = FlagRepository::new();
        let token = CancelToken::new();
        let watch = InFlightCancelWatch::start(repository.clone(), &turn_id("trn_drop"), &token)
            .expect("the watcher thread starts");

        std::thread::sleep(DURABLE_CANCEL_POLL * 4);
        drop(watch);
        let after_drop = repository.reads.load(Ordering::SeqCst);
        assert!(
            after_drop > 0,
            "the watcher never polled, so this test would prove nothing"
        );
        std::thread::sleep(DURABLE_CANCEL_POLL * 8);

        assert_eq!(
            repository.reads.load(Ordering::SeqCst),
            after_drop,
            "the poller kept reading the turn row after the watch was dropped"
        );
    }

    /// A turn row that cannot be read is an unknown, not a "no". The watcher
    /// must keep polling rather than conclude the turn was never cancelled.
    #[test]
    fn an_unreadable_turn_is_retried_not_treated_as_not_cancelled() {
        struct FlakyRepository {
            reads: AtomicU64,
        }
        impl TurnRepository for FlakyRepository {
            fn turn(&self, _turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
                let seen = self.reads.fetch_add(1, Ordering::SeqCst);
                if seen < 3 {
                    return Err(RuntimeError::new(
                        wind_kernel::ErrorCode::Internal,
                        "the turn row could not be read",
                        "test",
                    ));
                }
                Ok(Some(TurnSnapshot {
                    session_id: SessionId::new("ses_flaky").expect("a fixed session id"),
                    state: TurnState::Running,
                    execution_phase: None,
                    cancel_requested: true,
                }))
            }
            fn max_turn_ordinal(&self, _s: &SessionId) -> Result<u64, RuntimeError> {
                unimplemented!()
            }
            fn turn_messages(&self, _t: &TurnId) -> Result<Vec<TurnMessage>, RuntimeError> {
                unimplemented!()
            }
            fn session_messages(
                &self,
                _s: &SessionId,
                _l: u64,
            ) -> Result<Vec<TurnMessage>, RuntimeError> {
                unimplemented!()
            }
            fn max_message_ordinal(&self, _t: &TurnId) -> Result<Option<u64>, RuntimeError> {
                unimplemented!()
            }
            fn tool_calls_for_turn(&self, _t: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError> {
                unimplemented!()
            }
            fn tool_calls_for_request(&self, _r: &str) -> Result<Vec<ModelToolCall>, RuntimeError> {
                unimplemented!()
            }
            fn nonterminal_requests(&self) -> Result<Vec<ModelRequestInfo>, RuntimeError> {
                unimplemented!()
            }
            fn verification_run_count(&self, _t: &TurnId) -> Result<u32, RuntimeError> {
                unimplemented!()
            }
            fn insert_message(&self, _m: TurnMessage) -> Result<(), RuntimeError> {
                unimplemented!()
            }
            fn start_model_step(
                &self,
                _r: StartModelStepRequest,
            ) -> Result<StartModelStepResult, RuntimeError> {
                unimplemented!()
            }
            fn dispatch_model_step(
                &self,
                _r: DispatchModelStepRequest,
            ) -> Result<DispatchModelStepResult, RuntimeError> {
                unimplemented!()
            }
            fn complete_response(
                &self,
                _r: CompleteResponseRequest,
            ) -> Result<CommitResult, RuntimeError> {
                unimplemented!()
            }
            fn fail_response(&self, _r: FailResponseRequest) -> Result<CommitResult, RuntimeError> {
                unimplemented!()
            }
            fn finalize_turn(
                &self,
                _r: FinalizeTurnRequest,
            ) -> Result<FinalizeTurnResult, RuntimeError> {
                unimplemented!()
            }
            fn set_turn_phase(&self, _r: SetPhaseRequest) -> Result<SetPhaseResult, RuntimeError> {
                unimplemented!()
            }
            fn clear_turn_hold(
                &self,
                _r: ClearHoldRequest,
            ) -> Result<ClearHoldResult, RuntimeError> {
                unimplemented!()
            }
            fn interrupt_request(
                &self,
                _r: InterruptRequestRequest,
            ) -> Result<InterruptRequestResult, RuntimeError> {
                unimplemented!()
            }
            fn start_verification_run(&self, _r: VerificationRun) -> Result<(), RuntimeError> {
                unimplemented!()
            }
            fn finish_verification_run(
                &self,
                _v: &str,
                _s: crate::domain::state::VerificationState,
                _j: &str,
                _f: wind_kernel::Timestamp,
            ) -> Result<(), RuntimeError> {
                unimplemented!()
            }
        }

        let repository = Arc::new(FlakyRepository {
            reads: AtomicU64::new(0),
        });
        let token = CancelToken::new();
        let watch = InFlightCancelWatch::start(repository, &turn_id("trn_flaky"), &token)
            .expect("the watcher thread starts");

        assert!(
            wait_for(|| token.is_cancelled(), Duration::from_secs(5)),
            "three unreadable polls made the watcher give up, so a cancel that \
             arrived during a storage blip would never stop the stream"
        );
        drop(watch);
    }

    fn turn_id(value: &str) -> TurnId {
        TurnId::new(value).expect("a fixed turn id")
    }

    fn wait_for(mut predicate: impl FnMut() -> bool, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        while std::time::Instant::now() < deadline {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        predicate()
    }
}
