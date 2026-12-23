//! Cuộc gọi thoại (`voice.call.*`): một micrô, một cuộc gọi đang nói và
//! nhiều nhất một cuộc gọi chờ. Máy trạng thái nằm ở `windagent-voice-call`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::json;
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::ns::vm::StreamTicket;
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_rpc::Router;
use windagent_voice_call::{Action, Call, CallMachine, Outcome, State, Target};

use super::super::{Bridge, Result, convert, error};
use crate::rpc::HostEvent;

/// Trạng thái các cuộc gọi thoại trong một tiến trình host.
pub struct Voice {
    machine: Mutex<CallMachine>,
    tickets: Mutex<HashMap<String, String>>,
    next_ticket: AtomicU64,
}

impl Default for Voice {
    fn default() -> Self {
        Self::new()
    }
}

impl Voice {
    pub fn new() -> Self {
        Self {
            machine: Mutex::new(CallMachine::new()),
            tickets: Mutex::new(HashMap::new()),
            next_ticket: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, CallMachine> {
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ticket(&self, call_id: &str, fresh: bool) -> String {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        if !fresh && let Some(url) = tickets.get(call_id) {
            return url.clone();
        }
        let n = self.next_ticket.fetch_add(1, Ordering::Relaxed) + 1;
        let url = format!("ws://127.0.0.1:0/?token=voice-{n}-{call_id}");
        tickets.insert(call_id.to_owned(), url.clone());
        url
    }

    fn ticket_result(&self, call_id: &str, fresh: bool) -> StreamTicket {
        let url = self.ticket(call_id, fresh);
        let now = u64::try_from(convert::now_ms()).unwrap_or(0);
        StreamTicket {
            url,
            expires_ms: SafeU64::new(now.saturating_add(30_000)),
        }
    }

    fn forget_ticket(&self, call_id: &str) {
        self.tickets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(call_id);
    }
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VoiceCallStart, _, _>(|bridge, params| async move {
        start(&bridge, params).await
    });
    router.handle::<q::VoiceCallStop, _, _>(
        |bridge, params| async move { stop(&bridge, params).await },
    );
    router.handle::<q::VoiceCallGet, _, _>(|bridge, _| async move { Ok(get(&bridge)) });
}

fn target_of(value: q::VoiceTarget) -> Target {
    match value {
        q::VoiceTarget::Session { session_id } => Target::Session {
            session_id: session_id.0,
        },
        q::VoiceTarget::Assistant => Target::Assistant,
    }
}

fn voice_target(target: &Target) -> q::VoiceTarget {
    match target {
        Target::Session { session_id } => q::VoiceTarget::Session {
            session_id: session_id.clone().into(),
        },
        Target::Assistant => q::VoiceTarget::Assistant,
    }
}

fn voice_state(state: State) -> q::VoiceCallState {
    match state {
        State::Connecting => q::VoiceCallState::Connecting,
        State::Listening => q::VoiceCallState::Listening,
        State::Speaking => q::VoiceCallState::Speaking,
        State::Paused => q::VoiceCallState::Paused,
        State::Ended => q::VoiceCallState::Ended,
    }
}

fn voice_call(call: Call) -> q::VoiceCall {
    q::VoiceCall {
        call_id: call.call_id.into(),
        target: voice_target(&call.target),
        state: voice_state(call.state),
        started_ms: SafeU64::new(call.started_ms),
        reason: call.reason,
    }
}

fn publish(bridge: &Bridge, call: Call) {
    bridge
        .hub
        .publish::<q::VoiceTopic>(None, &q::VoiceEvent::CallUpdated(voice_call(call)));
}

fn targets_in(outcome: &Outcome, call: &Call) -> HashMap<String, Target> {
    let mut map = HashMap::new();
    map.insert(call.call_id.clone(), call.target.clone());
    for call in &outcome.calls {
        map.insert(call.call_id.clone(), call.target.clone());
    }
    map
}

/// Áp các `Action` của máy trạng thái lên dịch vụ trợ lý (nếu có) và vé âm thanh.
async fn apply(
    bridge: &Bridge,
    outcome: &Outcome,
    targets: &HashMap<String, Target>,
    reconnect_resume: bool,
) -> Result<()> {
    for action in &outcome.actions {
        match action {
            Action::Start { call_id } => {
                bridge.voice.ticket(call_id, true);
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    start_assistant(bridge).await?;
                }
            }
            Action::Resume { call_id } => {
                // Cuộc gọi chờ được gọi lại: mở vé mới như tài liệu; tự động
                // tiếp tục sau khi cuộc gọi kia dừng thì giữ vé cũ.
                added_ticket(bridge, call_id, reconnect_resume);
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    start_assistant(bridge).await?;
                }
            }
            Action::Pause { call_id } | Action::End { call_id } => {
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    stop_assistant(bridge).await;
                }
                if matches!(action, Action::End { .. }) {
                    bridge.voice.forget_ticket(call_id);
                }
            }
        }
    }
    Ok(())
}

fn added_ticket(bridge: &Bridge, call_id: &str, fresh: bool) {
    bridge.voice.ticket(call_id, fresh);
}

async fn start_assistant(bridge: &Bridge) -> Result<()> {
    bridge
        .v3::<_, serde_json::Value>("assistant/start", &json!({}))
        .await
        .map(|_| ())
}

async fn stop_assistant(bridge: &Bridge) {
    let _ = bridge
        .v3::<_, serde_json::Value>("assistant/stop", &json!({}))
        .await;
}

fn publish_calls(bridge: &Bridge, outcome: &Outcome) {
    for call in &outcome.calls {
        publish(bridge, call.clone());
    }
}

async fn start(
    bridge: &Bridge,
    params: q::VoiceCallStartParams,
) -> Result<q::VoiceCallStartResult> {
    let target = target_of(params.target);
    if let Target::Session { session_id } = &target {
        crate::rpc::handlers::require_session(&bridge.state, &session_id.clone().into())
            .await
            .map_err(error::from_code)?;
    }
    let now_ms = u64::try_from(convert::now_ms()).unwrap_or(0);
    let (started, reconnect_resume) = {
        let mut machine = bridge.voice.lock();
        let reconnect = machine
            .paused()
            .is_some_and(|paused| paused.target == target);
        let started = machine.start(target, now_ms);
        (started, reconnect)
    };
    let targets = targets_in(&started.outcome, &started.call);
    if let Err(cause) = apply(bridge, &started.outcome, &targets, reconnect_resume).await {
        // Không mở được dịch vụ: đóng cuộc gọi vừa tạo và báo lại trạng thái.
        let outcome = bridge.voice.lock().stop(&started.call.call_id);
        publish_calls(bridge, &outcome);
        return Err(cause);
    }
    publish_calls(bridge, &started.outcome);
    let ticket = bridge.voice.ticket_result(&started.call.call_id, false);
    Ok(q::VoiceCallStartResult {
        call: voice_call(started.call),
        audio: ticket,
    })
}

async fn stop(bridge: &Bridge, params: q::VoiceCallStopParams) -> Result<Empty> {
    let outcome = bridge.voice.lock().stop(params.call_id.as_str());
    let targets: HashMap<String, Target> = outcome
        .calls
        .iter()
        .map(|call| (call.call_id.clone(), call.target.clone()))
        .collect();
    apply(bridge, &outcome, &targets, false).await?;
    publish_calls(bridge, &outcome);
    Ok(Empty {})
}

fn get(bridge: &Bridge) -> q::VoiceCallGetResult {
    let watermark = bridge.hub.watermark::<q::VoiceTopic>(None);
    let (active, paused) = {
        let machine = bridge.voice.lock();
        (machine.active().cloned(), machine.paused().cloned())
    };
    q::VoiceCallGetResult {
        active: active.map(voice_call),
        paused: paused.map(voice_call),
        watermark,
    }
}

/// Theo dõi trạng thái kết nối của trợ lý để đổi pha cuộc gọi đang nói.
pub fn project(bridge: &Bridge, event: &HostEvent) {
    let HostEvent::Assistant(update) = event else {
        return;
    };
    let phase = match update {
        windagent_protocol::v3::AssistantUpdate::StateChanged {
            state: windagent_protocol::v3::AssistantState::Connected,
            ..
        } => Some(State::Listening),
        windagent_protocol::v3::AssistantUpdate::InputTranscript {
            finished: false, ..
        } => Some(State::Listening),
        windagent_protocol::v3::AssistantUpdate::OutputTranscript {
            finished: false, ..
        } => Some(State::Speaking),
        windagent_protocol::v3::AssistantUpdate::TurnComplete => Some(State::Listening),
        _ => None,
    };
    let Some(phase) = phase else {
        return;
    };
    let changed = {
        let mut machine = bridge.voice.lock();
        let Some(active) = machine.active().cloned() else {
            return;
        };
        if !matches!(active.target, Target::Assistant) {
            return;
        }
        machine.set_phase(&active.call_id, phase)
    };
    if let Some(call) = changed {
        publish(bridge, call);
    }
}
