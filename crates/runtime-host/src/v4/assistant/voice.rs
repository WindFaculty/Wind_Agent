//! Cuộc gọi thoại (`voice.call.*`): một micrô, một cuộc gọi đang nói và
//! nhiều nhất một cuộc gọi chờ. Máy trạng thái nằm ở `windagent-voice-call`;
//! âm thanh đi qua WebSocket loopback thật của [`AudioServer`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::json;
use tokio::sync::Mutex as AsyncMutex;
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::ns::vm::StreamTicket;
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_rpc::Router;
use windagent_voice_call::{Action, Call, CallMachine, Outcome, State, Target};

use super::super::convert;
use super::super::{Bridge, Result, error};
use crate::base::notify::HostEvent;
use crate::rpc::handlers::decode_base64;

use super::voice_audio::{AudioServer, TICKET_TTL};

struct CallAudio {
    server: Arc<AudioServer>,
}

struct Inner {
    machine: CallMachine,
    audio: HashMap<String, CallAudio>,
}

/// Trạng thái các cuộc gọi thoại trong một tiến trình host. Mọi lệnh
/// `start`/`stop` đi qua `ops` để không đổi trạng thái chồng nhau; sự kiện
/// được phát dưới khóa `inner` cùng lúc với ảnh chụp trạng thái.
pub struct Voice {
    ops: AsyncMutex<()>,
    inner: Mutex<Inner>,
}

impl Default for Voice {
    fn default() -> Self {
        Self::new()
    }
}

impl Voice {
    pub fn new() -> Self {
        Self {
            ops: AsyncMutex::new(()),
            inner: Mutex::new(Inner {
                machine: CallMachine::new(),
                audio: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Đẩy PCM 24 kHz của trợ lý ra kênh âm thanh của cuộc gọi đang nói.
    pub(super) fn output_audio(&self, pcm24k: Vec<u8>) {
        let inner = self.lock();
        let Some(active) = inner.machine.active() else {
            return;
        };
        if !matches!(active.target, Target::Assistant) {
            return;
        }
        if let Some(audio) = inner.audio.get(&active.call_id) {
            audio.server.push_output(pcm24k);
        }
    }

    /// Người dùng ngắt lời: bỏ mọi khung đang chờ phát.
    pub(super) fn clear_output(&self) {
        let inner = self.lock();
        for audio in inner.audio.values() {
            audio.server.clear_output();
        }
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

fn target_of(value: q::VoiceTarget) -> Result<Target> {
    match value {
        q::VoiceTarget::Assistant => Ok(Target::Assistant),
        q::VoiceTarget::Session { .. } => Err(error::unsupported(
            "target",
            "Host chưa hỗ trợ gọi thoại với phiên; hãy gọi trợ lý ảo.",
        )),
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

fn publish(bridge: &Bridge, call: &Call) {
    bridge
        .hub
        .publish::<q::VoiceTopic>(None, &q::VoiceEvent::CallUpdated(voice_call(call.clone())));
}

fn targets_in(outcome: &Outcome, call: &Call) -> HashMap<String, Target> {
    let mut map = HashMap::new();
    map.insert(call.call_id.clone(), call.target.clone());
    for call in &outcome.calls {
        map.insert(call.call_id.clone(), call.target.clone());
    }
    map
}

/// Áp các `Action` của máy trạng thái: kênh âm thanh (mở/đóng/tạm dừng/vé mới)
/// và dịch vụ trợ lý (bật/tắt Gemini Live).
async fn apply(
    bridge: &Bridge,
    outcome: &Outcome,
    targets: &HashMap<String, Target>,
    reconnect_resume: bool,
) -> Result<()> {
    for action in &outcome.actions {
        match action {
            Action::Start { call_id } => {
                let server = AudioServer::bind(Arc::clone(&bridge.state), bridge.stop.clone())
                    .await
                    .map_err(|cause| {
                        error::internal(format!("không mở được cổng âm thanh: {cause}"))
                    })?;
                bridge.voice.lock().audio.insert(
                    call_id.clone(),
                    CallAudio {
                        server: Arc::new(server),
                    },
                );
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    start_assistant(bridge).await?;
                }
            }
            Action::Resume { call_id } => {
                let server = {
                    let inner = bridge.voice.lock();
                    inner
                        .audio
                        .get(call_id)
                        .map(|audio| Arc::clone(&audio.server))
                };
                let server = match server {
                    Some(server) => server,
                    None => {
                        let server = Arc::new(
                            AudioServer::bind(Arc::clone(&bridge.state), bridge.stop.clone())
                                .await
                                .map_err(|cause| {
                                    error::internal(format!("không mở được cổng âm thanh: {cause}"))
                                })?,
                        );
                        bridge.voice.lock().audio.insert(
                            call_id.clone(),
                            CallAudio {
                                server: Arc::clone(&server),
                            },
                        );
                        server
                    }
                };
                if reconnect_resume {
                    server.reissue(TICKET_TTL).map_err(error::internal)?;
                }
                server.pause(false);
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    start_assistant(bridge).await?;
                }
            }
            Action::Pause { call_id } => {
                if let Some(audio) = bridge.voice.lock().audio.get(call_id) {
                    audio.server.pause(true);
                }
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    stop_assistant(bridge).await;
                }
            }
            Action::End { call_id } => {
                bridge.voice.lock().audio.remove(call_id);
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    stop_assistant(bridge).await;
                }
            }
        }
    }
    Ok(())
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

async fn start(
    bridge: &Bridge,
    params: q::VoiceCallStartParams,
) -> Result<q::VoiceCallStartResult> {
    let target = target_of(params.target)?;
    let _ops = bridge.voice.ops.lock().await;
    let now_ms = u64::try_from(convert::now_ms()).unwrap_or(0);
    let (started, reconnect_resume) = {
        let mut inner = bridge.voice.lock();
        let reconnect = inner
            .machine
            .paused()
            .is_some_and(|paused| paused.target == target);
        let started = inner.machine.start(target, now_ms);
        (started, reconnect)
    };
    let targets = targets_in(&started.outcome, &started.call);
    if let Err(cause) = apply(bridge, &started.outcome, &targets, reconnect_resume).await {
        // Mở kênh hoặc trợ lý hỏng: áp cả Action của lệnh stop để cuộc gọi
        // đang chờ được tiếp tục, rồi phát trạng thái cuối.
        let mut outcome = bridge.voice.lock().machine.stop(&started.call.call_id);
        for call in &mut outcome.calls {
            if call.state == State::Ended && call.reason.is_none() {
                call.reason = Some("Không mở được cuộc gọi.".to_owned());
            }
        }
        let rollback_targets = targets_in(&outcome, &started.call);
        let _ = apply(bridge, &outcome, &rollback_targets, false).await;
        let inner = bridge.voice.lock();
        for call in &outcome.calls {
            publish(bridge, call);
        }
        drop(inner);
        return Err(cause);
    }
    let inner = bridge.voice.lock();
    for call in &started.outcome.calls {
        publish(bridge, call);
    }
    let Some(audio) = inner.audio.get(&started.call.call_id) else {
        return Err(error::internal("thiếu kênh âm thanh của cuộc gọi"));
    };
    let (url, expires_ms) = audio.server.ticket();
    drop(inner);
    Ok(q::VoiceCallStartResult {
        call: voice_call(started.call),
        audio: StreamTicket {
            url,
            expires_ms: SafeU64::new(expires_ms),
        },
    })
}

async fn stop(bridge: &Bridge, params: q::VoiceCallStopParams) -> Result<Empty> {
    let _ops = bridge.voice.ops.lock().await;
    let outcome = {
        let mut inner = bridge.voice.lock();
        inner.machine.stop(params.call_id.as_str())
    };
    if outcome.calls.is_empty() {
        return Ok(Empty {});
    }
    let targets: HashMap<String, Target> = outcome
        .calls
        .iter()
        .map(|call| (call.call_id.clone(), call.target.clone()))
        .collect();
    let apply_result = apply(bridge, &outcome, &targets, false).await;
    let inner = bridge.voice.lock();
    for call in &outcome.calls {
        publish(bridge, call);
    }
    drop(inner);
    apply_result.map(|()| Empty {})
}

fn get(bridge: &Bridge) -> q::VoiceCallGetResult {
    let inner = bridge.voice.lock();
    let watermark = bridge.hub.watermark::<q::VoiceTopic>(None);
    let active = inner.machine.active().cloned().map(voice_call);
    let paused = inner.machine.paused().cloned().map(voice_call);
    drop(inner);
    q::VoiceCallGetResult {
        active,
        paused,
        watermark,
    }
}

fn set_phase(bridge: &Arc<Bridge>, phase: State) {
    let bridge = Arc::clone(bridge);
    tokio::spawn(async move {
        let _ops = bridge.voice.ops.lock().await;
        let mut inner = bridge.voice.lock();
        let Some(active) = inner.machine.active().cloned() else {
            return;
        };
        if !matches!(active.target, Target::Assistant) {
            return;
        }
        if let Some(call) = inner.machine.set_phase(&active.call_id, phase) {
            publish(&bridge, &call);
        }
    });
}

fn stop_active_assistant(machine: &mut CallMachine, reason: &str) -> Outcome {
    let Some(active) = machine.active().cloned() else {
        return Outcome::default();
    };
    if !matches!(active.target, Target::Assistant) {
        return Outcome::default();
    }
    let mut outcome = machine.stop(&active.call_id);
    for call in &mut outcome.calls {
        if call.state == State::Ended && call.reason.is_none() {
            call.reason = Some(reason.to_owned());
        }
    }
    outcome
}

/// Trợ lý tự dừng hoặc lỗi khi đang gọi: kết thúc cuộc gọi đang nói kèm lý do.
async fn auto_end(bridge: Arc<Bridge>, reason: String) {
    let _ops = bridge.voice.ops.lock().await;
    let status = bridge.state.assistant.status(&bridge.state);
    if !matches!(
        status.state,
        windagent_protocol::v3::AssistantState::Idle
            | windagent_protocol::v3::AssistantState::Error
    ) {
        return;
    }
    let reason = if status.state == windagent_protocol::v3::AssistantState::Error {
        status
            .error
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(reason)
    } else {
        reason
    };
    let outcome = {
        let mut inner = bridge.voice.lock();
        stop_active_assistant(&mut inner.machine, &reason)
    };
    if outcome.calls.is_empty() {
        return;
    }
    let targets: HashMap<String, Target> = outcome
        .calls
        .iter()
        .map(|call| (call.call_id.clone(), call.target.clone()))
        .collect();
    let _ = apply(&bridge, &outcome, &targets, false).await;
    let inner = bridge.voice.lock();
    for call in &outcome.calls {
        publish(&bridge, call);
    }
    drop(inner);
}

/// Theo dõi trạng thái trợ lý: đổi pha cuộc gọi, kết thúc khi trợ lý tắt,
/// và đẩy khung âm thanh 24 kHz ra kênh của cuộc gọi đang nói.
pub fn project(bridge: &Arc<Bridge>, event: &HostEvent) {
    let HostEvent::Assistant(update) = event else {
        return;
    };
    match update {
        windagent_protocol::v3::AssistantUpdate::StateChanged { state, error, .. } => match state {
            windagent_protocol::v3::AssistantState::Connected => {
                set_phase(bridge, State::Listening);
            }
            windagent_protocol::v3::AssistantState::Idle => {
                let reason = "Trợ lý đã dừng.".to_owned();
                tokio::spawn(auto_end(Arc::clone(bridge), reason));
            }
            windagent_protocol::v3::AssistantState::Error => {
                let reason = error
                    .clone()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| "Trợ lý gặp lỗi.".to_owned());
                tokio::spawn(auto_end(Arc::clone(bridge), reason));
            }
            windagent_protocol::v3::AssistantState::Connecting => {}
        },
        windagent_protocol::v3::AssistantUpdate::InputTranscript {
            finished: false, ..
        }
        | windagent_protocol::v3::AssistantUpdate::TurnComplete => {
            set_phase(bridge, State::Listening);
        }
        windagent_protocol::v3::AssistantUpdate::OutputTranscript {
            finished: false, ..
        } => set_phase(bridge, State::Speaking),
        windagent_protocol::v3::AssistantUpdate::AudioChunk { pcm24k_base64 } => {
            if let Ok(bytes) = decode_base64(pcm24k_base64) {
                bridge.voice.output_audio(bytes);
            }
        }
        windagent_protocol::v3::AssistantUpdate::Interrupted => {
            bridge.voice.clear_output();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4::assistant::voice_audio::AudioSink;
    use futures_util::StreamExt;
    use std::future::Future;
    use std::pin::Pin;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    struct NullSink;

    impl AudioSink for NullSink {
        fn send_audio(
            &self,
            _pcm16k_base64: String,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }
    }

    #[test]
    fn session_target_is_refused_before_creating_a_call() {
        let error = target_of(q::VoiceTarget::Session {
            session_id: "ses_1".into(),
        })
        .expect_err("session calls are unsupported");
        assert_eq!(error.code, windagent_api_v4::error::ErrorCode::Unsupported);
        assert!(error.message.contains("phiên"));
    }

    #[test]
    fn assistant_stop_ends_the_active_call_with_a_reason() {
        let mut machine = CallMachine::new();
        let started = machine.start(Target::Assistant, 10);
        let outcome = stop_active_assistant(&mut machine, "Trợ lý gặp lỗi mạng.");
        assert_eq!(outcome.calls.len(), 1);
        assert_eq!(outcome.calls[0].call_id, started.call.call_id);
        assert_eq!(outcome.calls[0].state, State::Ended);
        assert_eq!(
            outcome.calls[0].reason.as_deref(),
            Some("Trợ lý gặp lỗi mạng.")
        );
        assert!(matches!(outcome.actions.as_slice(), [Action::End { .. }]));
        assert!(stop_active_assistant(&mut machine, "x").calls.is_empty());
    }

    #[tokio::test]
    async fn assistant_output_frames_reach_the_active_call_stream() {
        let server = AudioServer::bind_with_sink(
            Arc::new(NullSink),
            tokio_util::sync::CancellationToken::new(),
            TICKET_TTL,
        )
        .await
        .expect("bind");
        let (url, _) = server.ticket();
        let (mut ws, _) = connect_async(url).await.expect("connect");
        let voice = Voice::new();
        let call_id = {
            let mut inner = voice.lock();
            let started = inner.machine.start(Target::Assistant, 10);
            inner.audio.insert(
                started.call.call_id.clone(),
                CallAudio {
                    server: Arc::new(server),
                },
            );
            started.call.call_id
        };
        assert_eq!(call_id, "vc_000001");
        voice.output_audio(vec![1, 2, 3, 4]);
        let message = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
            .await
            .expect("timeout")
            .expect("closed")
            .expect("ws");
        let WsMessage::Binary(bytes) = message else {
            panic!("expected binary");
        };
        assert_eq!(bytes.as_ref(), &[1, 2, 3, 4]);
        voice.clear_output();
    }
}
