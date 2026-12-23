//! The one-voice-call rule of the whole app (`voice.call.*`), as a pure state
//! machine.
//!
//! The app has one microphone: [`CallMachine`] keeps the call that holds it
//! (`active`) and at most one call waiting (`paused`). [`start`](CallMachine::start)
//! a call while another runs and the running one pauses; [`stop`](CallMachine::stop)
//! the call that took over and the paused one goes on; calling the waiting
//! target again takes that same call up; a third call ends the older waiting
//! one. Each change returns the calls whose state changed (to publish as
//! `voice` events), the [`Action`]s for the host to apply to audio, in order,
//! and, for `start`, the call that now holds the microphone.
//!
//! Time comes in as `now_ms`, and nothing here does I/O.

/// Who a voice call talks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The agent of a session.
    Session {
        session_id: String,
    },
    Assistant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Listening,
    Speaking,
    /// Another voice conversation took over.
    Paused,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub call_id: String,
    pub target: Target,
    pub state: State,
    pub started_ms: u64,
    /// Why it is paused or ended, in Vietnamese.
    pub reason: Option<String>,
}

/// What the host should do with the audio of one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Open the audio stream of a new call.
    Start { call_id: String },
    /// Stop sending and receiving audio for this call, keeping it.
    Pause { call_id: String },
    /// Open the audio stream of a paused call again.
    Resume { call_id: String },
    /// Close the audio stream of this call.
    End { call_id: String },
}

/// Calls whose state changed, and what audio to start, pause, resume or end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// In the order to publish as `voice` events.
    pub calls: Vec<Call>,
    /// In the order to apply; pause or end comes before starting or resuming.
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    /// The call that holds the microphone now.
    pub call: Call,
    pub outcome: Outcome,
}

/// Reason of a call that another call pushed aside.
pub const PAUSED_REASON: &str = "Bạn đang nói chuyện ở cuộc gọi khác.";
/// Reason of an older waiting call ended for a newer one.
pub const REPLACED_REASON: &str = "Đã có cuộc gọi khác chờ.";

#[derive(Debug, Default)]
pub struct CallMachine {
    active: Option<Call>,
    paused: Option<Call>,
    next_id: u64,
}

impl CallMachine {
    pub fn new() -> Self {
        Self::default()
    }

    /// The call that holds the microphone.
    pub fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    /// The call that waits to hold the microphone again.
    pub fn paused(&self) -> Option<&Call> {
        self.paused.as_ref()
    }

    /// Starts a call, or returns the running one when it already talks to this
    /// target. A waiting call of the same target is taken up again; otherwise
    /// the running call pauses and an older waiting call ends.
    pub fn start(&mut self, target: Target, now_ms: u64) -> Started {
        if let Some(active) = &self.active
            && active.target == target
        {
            return Started {
                call: active.clone(),
                outcome: Outcome::default(),
            };
        }
        let mut outcome = Outcome::default();
        let resumed = match &self.paused {
            Some(paused) if paused.target == target => self.paused.take(),
            _ => None,
        };
        if let Some(mut running) = self.active.take() {
            if let Some(mut older) = self.paused.take() {
                older.state = State::Ended;
                older.reason = Some(REPLACED_REASON.to_owned());
                outcome.actions.push(Action::End {
                    call_id: older.call_id.clone(),
                });
                outcome.calls.push(older);
            }
            running.state = State::Paused;
            running.reason = Some(PAUSED_REASON.to_owned());
            outcome.actions.push(Action::Pause {
                call_id: running.call_id.clone(),
            });
            outcome.calls.push(running.clone());
            self.paused = Some(running);
        }
        let call = match resumed {
            Some(mut call) => {
                call.state = State::Listening;
                call.reason = None;
                outcome.actions.push(Action::Resume {
                    call_id: call.call_id.clone(),
                });
                outcome.calls.push(call.clone());
                self.active = Some(call.clone());
                call
            }
            None => {
                self.next_id += 1;
                let call = Call {
                    call_id: format!("vc_{:06}", self.next_id),
                    target,
                    state: State::Connecting,
                    started_ms: now_ms,
                    reason: None,
                };
                outcome.actions.push(Action::Start {
                    call_id: call.call_id.clone(),
                });
                outcome.calls.push(call.clone());
                self.active = Some(call.clone());
                call
            }
        };
        Started { call, outcome }
    }

    /// Ends the call with this id. Stopping the active call resumes the
    /// paused one; stopping the paused call leaves the active one alone. An
    /// unknown or already ended call changes nothing and is not an error.
    pub fn stop(&mut self, call_id: &str) -> Outcome {
        let mut outcome = Outcome::default();
        if self
            .paused
            .as_ref()
            .is_some_and(|paused| paused.call_id == call_id)
        {
            if let Some(mut ended) = self.paused.take() {
                ended.state = State::Ended;
                ended.reason = None;
                outcome.actions.push(Action::End {
                    call_id: ended.call_id.clone(),
                });
                outcome.calls.push(ended);
            }
            return outcome;
        }
        if self
            .active
            .as_ref()
            .is_none_or(|active| active.call_id != call_id)
        {
            return outcome;
        }
        if let Some(mut ended) = self.active.take() {
            ended.state = State::Ended;
            ended.reason = None;
            outcome.actions.push(Action::End {
                call_id: ended.call_id.clone(),
            });
            outcome.calls.push(ended);
        }
        if let Some(mut waiting) = self.paused.take() {
            waiting.state = State::Listening;
            waiting.reason = None;
            outcome.actions.push(Action::Resume {
                call_id: waiting.call_id.clone(),
            });
            outcome.calls.push(waiting.clone());
            self.active = Some(waiting);
        }
        outcome
    }

    /// Records that the active call is now `Listening` or `Speaking`. Returns
    /// the call when its state changed; `None` for another state, a call that
    /// is not active, or the state it already has.
    pub fn set_phase(&mut self, call_id: &str, state: State) -> Option<Call> {
        if !matches!(state, State::Listening | State::Speaking) {
            return None;
        }
        let active = self.active.as_mut()?;
        if active.call_id != call_id || active.state == state {
            return None;
        }
        active.state = state;
        active.reason = None;
        Some(active.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn session(id: &str) -> Target {
        Target::Session {
            session_id: id.into(),
        }
    }

    fn start(machine: &mut CallMachine, target: Target, now_ms: u64) -> Started {
        machine.start(target, now_ms)
    }

    fn ids(calls: &[Call]) -> Vec<(&str, State)> {
        calls
            .iter()
            .map(|call| (call.call_id.as_str(), call.state))
            .collect()
    }

    fn action_ids(actions: &[Action]) -> Vec<(&str, &str)> {
        actions
            .iter()
            .map(|action| match action {
                Action::Start { call_id } => ("start", call_id.as_str()),
                Action::Pause { call_id } => ("pause", call_id.as_str()),
                Action::Resume { call_id } => ("resume", call_id.as_str()),
                Action::End { call_id } => ("end", call_id.as_str()),
            })
            .collect()
    }

    #[test]
    fn a_new_call_holds_the_microphone() {
        let mut machine = CallMachine::new();
        let started = start(&mut machine, Target::Assistant, 100);
        assert_eq!(
            started.call,
            Call {
                call_id: "vc_000001".into(),
                target: Target::Assistant,
                state: State::Connecting,
                started_ms: 100,
                reason: None,
            }
        );
        assert_eq!(
            started.outcome.calls.as_slice(),
            std::slice::from_ref(&started.call)
        );
        assert_eq!(
            action_ids(&started.outcome.actions),
            [("start", "vc_000001")]
        );
        assert_eq!(machine.active(), Some(&started.call));
        assert_eq!(machine.paused(), None);
    }

    #[test]
    fn starting_the_running_target_keeps_it() {
        let mut machine = CallMachine::new();
        let first = start(&mut machine, session("s1"), 100);
        let listening = machine
            .set_phase(&first.call.call_id, State::Listening)
            .unwrap();
        let again = start(&mut machine, session("s1"), 200);
        assert_eq!(again.call, listening);
        assert_eq!(again.outcome, Outcome::default());
        assert_eq!(machine.active().map(|call| call.started_ms), Some(100));
    }

    #[test]
    fn another_target_pauses_the_running_call() {
        let mut machine = CallMachine::new();
        let first = start(&mut machine, session("s1"), 100);
        machine.set_phase(&first.call.call_id, State::Listening);
        let second = start(&mut machine, Target::Assistant, 200);
        assert_eq!(
            ids(&second.outcome.calls),
            [
                ("vc_000001", State::Paused),
                ("vc_000002", State::Connecting)
            ]
        );
        assert_eq!(
            second.outcome.calls[0].reason.as_deref(),
            Some(PAUSED_REASON)
        );
        assert_eq!(
            action_ids(&second.outcome.actions),
            [("pause", "vc_000001"), ("start", "vc_000002")]
        );
        assert_eq!(machine.active().unwrap().call_id, "vc_000002");
        assert_eq!(machine.paused().unwrap().call_id, "vc_000001");
    }

    #[test]
    fn stopping_the_new_call_resumes_the_paused_one() {
        let mut machine = CallMachine::new();
        start(&mut machine, session("s1"), 100);
        let second = start(&mut machine, Target::Assistant, 200);
        let stopped = machine.stop(&second.call.call_id);
        assert_eq!(
            ids(&stopped.calls),
            [("vc_000002", State::Ended), ("vc_000001", State::Listening)]
        );
        assert_eq!(stopped.calls[0].reason, None);
        assert_eq!(stopped.calls[1].reason, None);
        assert_eq!(
            action_ids(&stopped.actions),
            [("end", "vc_000002"), ("resume", "vc_000001")]
        );
        let active = machine.active().unwrap();
        assert_eq!(
            (active.call_id.as_str(), active.started_ms),
            ("vc_000001", 100)
        );
        assert_eq!(machine.paused(), None);
    }

    #[test]
    fn only_one_call_waits_and_the_older_one_ends() {
        let mut machine = CallMachine::new();
        start(&mut machine, session("s1"), 100);
        let second = start(&mut machine, session("s2"), 200);
        let third = start(&mut machine, Target::Assistant, 300);
        assert_eq!(
            ids(&third.outcome.calls),
            [
                ("vc_000001", State::Ended),
                ("vc_000002", State::Paused),
                ("vc_000003", State::Connecting)
            ]
        );
        assert_eq!(
            third.outcome.calls[0].reason.as_deref(),
            Some(REPLACED_REASON)
        );
        assert_eq!(
            third.outcome.calls[1].reason.as_deref(),
            Some(PAUSED_REASON)
        );
        assert_eq!(
            action_ids(&third.outcome.actions),
            [
                ("end", "vc_000001"),
                ("pause", "vc_000002"),
                ("start", "vc_000003")
            ]
        );
        assert_eq!(machine.paused().unwrap().call_id, "vc_000002");
        let stopped = machine.stop(&third.call.call_id);
        assert_eq!(
            ids(&stopped.calls),
            [("vc_000003", State::Ended), ("vc_000002", State::Listening)]
        );
        assert_ne!(second.call.call_id, "vc_000003");
    }

    #[test]
    fn calling_the_waiting_target_takes_it_up_again() {
        let mut machine = CallMachine::new();
        let first = start(&mut machine, session("s1"), 100);
        let second = start(&mut machine, session("s2"), 200);
        let resumed = start(&mut machine, session("s1"), 300);
        assert_eq!(resumed.call.call_id, first.call.call_id);
        assert_eq!(resumed.call.started_ms, 100);
        assert_eq!(resumed.call.state, State::Listening);
        assert_eq!(resumed.call.reason, None);
        assert_eq!(
            ids(&resumed.outcome.calls),
            [
                ("vc_000002", State::Paused),
                ("vc_000001", State::Listening)
            ]
        );
        assert_eq!(
            action_ids(&resumed.outcome.actions),
            [("pause", "vc_000002"), ("resume", "vc_000001")]
        );
        assert_eq!(machine.paused().unwrap().call_id, second.call.call_id);
        let third = start(&mut machine, session("s3"), 400);
        assert_eq!(third.call.call_id, "vc_000003");
    }

    #[test]
    fn stopping_the_paused_call_leaves_the_active_one() {
        let mut machine = CallMachine::new();
        let first = start(&mut machine, session("s1"), 100);
        let second = start(&mut machine, session("s2"), 200);
        let stopped = machine.stop(&first.call.call_id);
        assert_eq!(ids(&stopped.calls), [("vc_000001", State::Ended)]);
        assert_eq!(action_ids(&stopped.actions), [("end", "vc_000001")]);
        assert_eq!(machine.active().unwrap(), &second.call);
        assert_eq!(machine.paused(), None);
    }

    #[test]
    fn stopping_an_unknown_or_ended_call_changes_nothing() {
        let mut machine = CallMachine::new();
        let started = start(&mut machine, Target::Assistant, 100);
        assert_eq!(machine.stop("vc_999999"), Outcome::default());
        machine.stop(&started.call.call_id);
        assert_eq!(machine.active(), None);
        assert_eq!(machine.stop(&started.call.call_id), Outcome::default());
    }

    #[test]
    fn phase_moves_only_the_active_call_between_listening_and_speaking() {
        let mut machine = CallMachine::new();
        let first = start(&mut machine, session("s1"), 100);
        let speaking = machine
            .set_phase(&first.call.call_id, State::Speaking)
            .unwrap();
        assert_eq!(speaking.state, State::Speaking);
        assert_eq!(
            machine.set_phase(&first.call.call_id, State::Speaking),
            None
        );
        assert_eq!(machine.active().unwrap().state, State::Speaking);
        assert_eq!(
            machine
                .set_phase(&first.call.call_id, State::Listening)
                .unwrap()
                .state,
            State::Listening
        );
        for state in [State::Connecting, State::Paused, State::Ended] {
            assert_eq!(machine.set_phase(&first.call.call_id, state), None);
        }
        assert_eq!(machine.set_phase("vc_000404", State::Speaking), None);
        start(&mut machine, session("s2"), 200);
        assert_eq!(
            machine.set_phase(&first.call.call_id, State::Speaking),
            None
        );
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value >> 12;
            value ^= value << 25;
            value ^= value >> 27;
            self.0 = value;
            value.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }
    }

    #[test]
    fn random_sequences_never_run_two_calls_at_once() {
        for seed in 1..=64u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut machine = CallMachine::new();
            let mut known: Vec<String> = Vec::new();
            let mut running: Option<String> = None;
            for step in 0..300u64 {
                let mut outcome = Outcome::default();
                match rng.below(100) {
                    0..=39 => {
                        let target = match rng.below(3) {
                            0 => Target::Assistant,
                            1 => session("s1"),
                            _ => session("s2"),
                        };
                        let started = machine.start(target, step * 10);
                        assert_eq!(
                            machine.active().map(|call| &call.call_id),
                            Some(&started.call.call_id)
                        );
                        if !known.contains(&started.call.call_id) {
                            known.push(started.call.call_id.clone());
                        }
                        outcome = started.outcome;
                    }
                    40..=69 => {
                        let call_id = if !known.is_empty() && rng.below(4) != 0 {
                            known[rng.below(known.len() as u64) as usize].clone()
                        } else {
                            format!("vc_missing_{}", rng.below(5))
                        };
                        outcome = machine.stop(&call_id);
                    }
                    70..=89 => {
                        let call_id = if known.is_empty() {
                            "vc_none".to_owned()
                        } else {
                            known[rng.below(known.len() as u64) as usize].clone()
                        };
                        let state = match rng.below(5) {
                            0 => State::Listening,
                            1 => State::Speaking,
                            2 => State::Connecting,
                            3 => State::Paused,
                            _ => State::Ended,
                        };
                        if let Some(call) = machine.set_phase(&call_id, state) {
                            assert!(matches!(state, State::Listening | State::Speaking));
                            assert_eq!(call.call_id, call_id);
                            assert_eq!(Some(&call), machine.active());
                        }
                    }
                    _ => {}
                }
                let mut seen = HashSet::new();
                for call in &outcome.calls {
                    assert!(seen.insert(call.call_id.clone()), "call reported twice");
                }
                for action in &outcome.actions {
                    let (call_id, state) = match action {
                        Action::Start { call_id } => (call_id, State::Connecting),
                        Action::Pause { call_id } => (call_id, State::Paused),
                        Action::Resume { call_id } => (call_id, State::Listening),
                        Action::End { call_id } => (call_id, State::Ended),
                    };
                    let reported = outcome
                        .calls
                        .iter()
                        .find(|call| &call.call_id == call_id)
                        .expect("every action names a reported call");
                    assert_eq!(reported.state, state);
                    match action {
                        Action::Start { call_id } | Action::Resume { call_id } => {
                            assert!(
                                running.is_none(),
                                "seed {seed} step {step}: {running:?} and {call_id} both run"
                            );
                            running = Some(call_id.clone());
                        }
                        Action::Pause { call_id } => {
                            assert_eq!(running.as_deref(), Some(call_id.as_str()));
                            running = None;
                        }
                        Action::End { call_id } => {
                            if running.as_deref() == Some(call_id.as_str()) {
                                running = None;
                            }
                        }
                    }
                }
                let active = machine.active();
                let paused = machine.paused();
                assert_eq!(
                    running.as_deref(),
                    active.map(|call| call.call_id.as_str()),
                    "seed {seed} step {step}: audio must follow the active call"
                );
                if let Some(call) = active {
                    assert!(matches!(
                        call.state,
                        State::Connecting | State::Listening | State::Speaking
                    ));
                }
                if let Some(call) = paused {
                    assert_eq!(call.state, State::Paused);
                    let running_call = active.expect("a paused call needs an active one");
                    assert_ne!(call.call_id, running_call.call_id);
                    assert_ne!(call.target, running_call.target);
                }
            }
        }
    }
}
