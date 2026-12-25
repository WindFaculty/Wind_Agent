//! Cuộc gọi thoại (`voice.call.*`): một micrô, một cuộc gọi đang nói và
//! nhiều nhất một cuộc gọi chờ. Máy trạng thái nằm ở `windagent-voice-call`;
//! âm thanh đi qua WebSocket loopback thật của [`AudioServer`].

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Mutex as AsyncMutex;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::ns::session as sq;
use windagent_api_v4::ns::vm::StreamTicket;
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_events::AnyEvent;
use windagent_rpc::Router;
use windagent_voice_call::{Action, Call, CallMachine, Outcome, State, Target};

use super::super::convert;
use super::super::{Bridge, Result, error};
use windagent_text::decode_base64;

use super::voice_audio::{AudioEvent, AudioServer, reconnect_grace, ticket_ttl, typing_quiet};
use super::voice_live::{self, LiveCommand, SessionLive};

struct CallAudio {
    server: Arc<AudioServer>,
    live: Option<SessionLive>,
}

struct Inner {
    machine: CallMachine,
    audio: HashMap<String, CallAudio>,
    /// Lần gõ gần nhất cho trợ lý.
    typed_at: tokio::time::Instant,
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
                typed_at: tokio::time::Instant::now(),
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

    /// Đẩy PCM 24 kHz ra kênh của đúng cuộc gọi (dùng cho cuộc gọi với phiên).
    pub(super) fn push_output_to_call(&self, call_id: &str, pcm24k: Vec<u8>) {
        let inner = self.lock();
        if let Some(audio) = inner.audio.get(call_id) {
            audio.server.push_output(pcm24k);
        }
    }

    /// Bỏ các khung đang chờ phát của một cuộc gọi.
    pub(super) fn clear_call_output(&self, call_id: &str) {
        let inner = self.lock();
        if let Some(audio) = inner.audio.get(call_id) {
            audio.server.clear_output();
        }
    }

    /// Người dùng ngắt lời trợ lý: bỏ các khung đang chờ phát.
    pub(super) fn clear_output(&self) {
        let inner = self.lock();
        let Some(active) = inner.machine.active() else {
            return;
        };
        if !matches!(active.target, Target::Assistant) {
            return;
        }
        if let Some(audio) = inner.audio.get(&active.call_id) {
            audio.server.clear_output();
        }
    }

    /// Chuyển cập nhật của phiên tới phiên Live đang gọi phiên đó.
    pub(super) fn route_session_update(
        &self,
        update: &windagent_session_api::SessionUpdateNotification,
    ) {
        let senders: Vec<_> = {
            let inner = self.lock();
            inner
                .audio
                .values()
                .filter_map(|audio| audio.live.as_ref())
                .filter(|live| live.session_id() == update.session_id.as_str())
                .map(SessionLive::sender)
                .collect()
        };
        for tx in senders {
            let _ = tx.send(LiveCommand::Session(update.update.clone()));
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
        q::VoiceTarget::Session { session_id } => {
            let id = session_id.0.trim();
            if id.is_empty() {
                return Err(error::invalid(
                    "target.session_id",
                    "Thiếu phiên để gọi thoại.",
                ));
            }
            Ok(Target::Session {
                session_id: id.to_owned(),
            })
        }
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
    bridge: &Arc<Bridge>,
    outcome: &Outcome,
    targets: &HashMap<String, Target>,
    reconnect_resume: bool,
) -> Result<()> {
    for action in &outcome.actions {
        match action {
            Action::Start { call_id } => {
                if let Some(Target::Session { session_id }) = targets.get(call_id).cloned() {
                    let live = voice_live::connect(Arc::clone(bridge), call_id.clone(), session_id)
                        .await?;
                    let sink = live.sink();
                    let server =
                        match AudioServer::bind_with_sink(sink, bridge.stop.clone(), ticket_ttl())
                            .await
                        {
                            Ok(server) => Arc::new(server),
                            Err(cause) => {
                                live.cancel();
                                return Err(error::internal(format!(
                                    "không mở được cổng âm thanh: {cause}"
                                )));
                            }
                        };
                    spawn_audio_watch(bridge, call_id, &server);
                    bridge.voice.lock().audio.insert(
                        call_id.clone(),
                        CallAudio {
                            server: Arc::clone(&server),
                            live: Some(live),
                        },
                    );
                    continue;
                }
                let server = AudioServer::bind(Arc::clone(&bridge.state), bridge.stop.clone())
                    .await
                    .map_err(|cause| {
                        error::internal(format!("không mở được cổng âm thanh: {cause}"))
                    })?;
                let server = Arc::new(server);
                spawn_audio_watch(bridge, call_id, &server);
                bridge
                    .voice
                    .lock()
                    .audio
                    .insert(call_id.clone(), CallAudio { server, live: None });
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    start_assistant(bridge).await?;
                }
            }
            Action::Resume { call_id } => {
                let existing = {
                    let inner = bridge.voice.lock();
                    inner
                        .audio
                        .get(call_id)
                        .map(|audio| Arc::clone(&audio.server))
                };
                let (server, created) = match existing {
                    Some(server) => (server, false),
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
                                live: None,
                            },
                        );
                        (server, true)
                    }
                };
                if created {
                    spawn_audio_watch(bridge, call_id, &server);
                }
                if reconnect_resume {
                    server.reissue(ticket_ttl()).map_err(error::internal)?;
                }
                server.pause(false);
                match targets.get(call_id) {
                    Some(Target::Assistant) => start_assistant(bridge).await?,
                    Some(Target::Session { .. }) => {
                        set_call_phase(bridge, call_id, State::Listening);
                    }
                    None => {}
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
                let removed = bridge.voice.lock().audio.remove(call_id);
                if let Some(live) = removed.and_then(|audio| audio.live) {
                    live.cancel();
                }
                if matches!(targets.get(call_id), Some(Target::Assistant)) {
                    stop_assistant(bridge).await;
                }
            }
        }
    }
    Ok(())
}

fn spawn_audio_watch(bridge: &Arc<Bridge>, call_id: &str, server: &AudioServer) {
    if let Some(events) = server.take_events() {
        tokio::spawn(watch_audio_call(
            Arc::downgrade(bridge),
            call_id.to_owned(),
            events,
        ));
    }
}

async fn watch_audio_call(
    bridge: std::sync::Weak<Bridge>,
    call_id: String,
    mut events: tokio::sync::mpsc::UnboundedReceiver<AudioEvent>,
) {
    let Some(bridge) = bridge.upgrade() else {
        return;
    };
    let grace = reconnect_grace();
    let mut lost_deadline: Option<tokio::time::Instant> = None;
    loop {
        let deadline = lost_deadline;
        let sleep = async move {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = bridge.stop.cancelled() => return,
            event = events.recv() => match event {
                Some(AudioEvent::Connected) => {
                    lost_deadline = None;
                }
                Some(AudioEvent::Disconnected) => {
                    lost_deadline = Some(tokio::time::Instant::now() + grace);
                }
                Some(AudioEvent::TicketExpired) => {
                    finish_call(
                        Arc::clone(&bridge),
                        call_id,
                        "Kết nối âm thanh của cuộc gọi đã hết hạn.".to_owned(),
                        false,
                    )
                    .await;
                    return;
                }
                None => return,
            },
            () = sleep => {
                finish_call(
                    Arc::clone(&bridge),
                    call_id,
                    "Mất kết nối âm thanh của cuộc gọi.".to_owned(),
                    false,
                )
                .await;
                return;
            }
        }
    }
}

async fn start_assistant(bridge: &Arc<Bridge>) -> Result<()> {
    super::start_service(bridge).await
}

async fn stop_assistant(bridge: &Arc<Bridge>) {
    bridge.state.assistant.stop().await;
    super::flush_pending_transcript(bridge);
}

/// Gửi một tin gõ tay cho trợ lý. Không có cuộc gọi thì host tự bật trợ lý và
/// tự tắt sau một lúc không ai gõ nữa.
pub(super) async fn say(bridge: &Arc<Bridge>, text: String) -> Result<()> {
    let _ops = bridge.voice.ops.lock().await;
    let assistant = &bridge.state.assistant;
    if !assistant.is_talking().await {
        start_assistant(bridge).await?;
        tokio::spawn(leave_when_quiet(Arc::clone(bridge)));
    }
    bridge.voice.lock().typed_at = tokio::time::Instant::now();
    assistant.send_text(text).await.map_err(error::from_failure)
}

async fn leave_when_quiet(bridge: Arc<Bridge>) {
    let quiet = typing_quiet();
    loop {
        let until = bridge.voice.lock().typed_at + quiet;
        tokio::select! {
            () = bridge.stop.cancelled() => return,
            () = tokio::time::sleep_until(until) => {}
        }
        let _ops = bridge.voice.ops.lock().await;
        let (typed_at, in_a_call) = {
            let inner = bridge.voice.lock();
            let active = inner.machine.active();
            (
                inner.typed_at,
                active.is_some_and(|call| matches!(call.target, Target::Assistant)),
            )
        };
        if in_a_call {
            return;
        }
        if typed_at + quiet <= tokio::time::Instant::now() {
            stop_assistant(&bridge).await;
            return;
        }
    }
}

async fn start(
    bridge: &Arc<Bridge>,
    params: q::VoiceCallStartParams,
) -> Result<q::VoiceCallStartResult> {
    let target = target_of(params.target)?;
    if let Target::Session { session_id } = &target {
        let sid: windagent_types::SessionId = session_id.as_str().into();
        if bridge.state.session(&sid).is_none() {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "Không tìm thấy phiên trò chuyện.",
            ));
        }
    }
    let _ops = bridge.voice.ops.lock().await;
    let now_ms = u64::try_from(convert::now_ms()).unwrap_or(0);
    let (started, reconnect_resume, repeated_active) = {
        let mut inner = bridge.voice.lock();
        let reconnect = inner
            .machine
            .paused()
            .is_some_and(|paused| paused.target == target);
        let started = inner.machine.start(target, now_ms);
        let repeated_active = started.outcome.actions.is_empty()
            && inner
                .machine
                .active()
                .is_some_and(|active| active.call_id == started.call.call_id);
        (started, reconnect, repeated_active)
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
    let (url, expires_ms) = if repeated_active {
        audio
            .server
            .reissue(ticket_ttl())
            .map_err(|cause| error::internal(format!("không cấp lại được vé âm thanh: {cause}")))?
    } else {
        audio.server.ticket()
    };
    drop(inner);
    Ok(q::VoiceCallStartResult {
        call: voice_call(started.call),
        audio: StreamTicket {
            url,
            expires_ms: SafeU64::new(expires_ms),
        },
    })
}

async fn stop(bridge: &Arc<Bridge>, params: q::VoiceCallStopParams) -> Result<Empty> {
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

/// Đổi pha của đúng cuộc gọi (dùng cho cuộc gọi với phiên).
pub(super) fn set_call_phase(bridge: &Arc<Bridge>, call_id: &str, phase: State) {
    let bridge = Arc::clone(bridge);
    let call_id = call_id.to_owned();
    tokio::spawn(async move {
        let _ops = bridge.voice.ops.lock().await;
        let mut inner = bridge.voice.lock();
        if inner
            .machine
            .active()
            .is_none_or(|active| active.call_id != call_id)
        {
            return;
        }
        if let Some(call) = inner.machine.set_phase(&call_id, phase) {
            publish(&bridge, &call);
        }
    });
}

/// Người dùng nói chen trong cuộc gọi với phiên: báo dừng phát âm thanh.
pub(super) fn publish_audio_interrupted(bridge: &Arc<Bridge>, session_id: &str) {
    bridge.hub.publish::<sq::SessionTopic>(
        Some(session_id),
        &sq::SessionEvent::AudioInterrupted(Empty {}),
    );
}

/// Phiên Live mất kết nối: kết thúc cuộc gọi với phiên đó kèm lý do.
/// Kết thúc cuộc gọi này có thể mở lại cuộc gọi khác cùng tác vụ Live của nó,
/// nên kiểu trả về phải được đặt tên.
pub(super) fn finish_session_live(
    bridge: Arc<Bridge>,
    call_id: String,
    reason: String,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(finish_call(bridge, call_id, reason, true))
}

/// Kết thúc một cuộc gọi còn đang hoạt động hoặc đang tạm dừng kèm lý do.
async fn finish_call(bridge: Arc<Bridge>, call_id: String, reason: String, session_only: bool) {
    let _ops = bridge.voice.ops.lock().await;
    let outcome = {
        let mut inner = bridge.voice.lock();
        let target = inner
            .machine
            .active()
            .into_iter()
            .chain(inner.machine.paused())
            .find(|call| call.call_id == call_id)
            .map(|call| call.target.clone());
        let Some(target) = target else {
            return;
        };
        if session_only && !matches!(target, Target::Session { .. }) {
            return;
        }
        let mut outcome = inner.machine.stop(&call_id);
        for call in &mut outcome.calls {
            if call.state == State::Ended && call.reason.is_none() {
                call.reason = Some(reason.clone());
            }
        }
        outcome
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
    let status = bridge.state.assistant.status();
    if !matches!(
        status.state,
        windagent_assistant_api::AssistantState::Idle
            | windagent_assistant_api::AssistantState::Error
    ) {
        return;
    }
    let reason = if status.state == windagent_assistant_api::AssistantState::Error {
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
pub fn project(bridge: &Arc<Bridge>, event: &AnyEvent) {
    if let Some(update) = event.get::<windagent_session_api::SessionUpdateNotification>() {
        bridge.voice.route_session_update(update);
        return;
    }
    let Some(update) = event.get::<windagent_assistant_api::AssistantUpdate>() else {
        return;
    };
    match update {
        windagent_assistant_api::AssistantUpdate::StateChanged { state, error, .. } => {
            match state {
                windagent_assistant_api::AssistantState::Connected => {
                    set_phase(bridge, State::Listening);
                }
                windagent_assistant_api::AssistantState::Idle => {
                    let reason = "Trợ lý đã dừng.".to_owned();
                    tokio::spawn(auto_end(Arc::clone(bridge), reason));
                }
                windagent_assistant_api::AssistantState::Error => {
                    let reason = error
                        .clone()
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or_else(|| "Trợ lý gặp lỗi.".to_owned());
                    tokio::spawn(auto_end(Arc::clone(bridge), reason));
                }
                windagent_assistant_api::AssistantState::Connecting => {}
            }
        }
        windagent_assistant_api::AssistantUpdate::InputTranscript {
            finished: false, ..
        }
        | windagent_assistant_api::AssistantUpdate::TurnComplete => {
            set_phase(bridge, State::Listening);
        }
        windagent_assistant_api::AssistantUpdate::OutputTranscript {
            finished: false, ..
        } => set_phase(bridge, State::Speaking),
        windagent_assistant_api::AssistantUpdate::AudioChunk { pcm24k_base64 } => {
            if let Ok(bytes) = decode_base64(pcm24k_base64) {
                bridge.voice.output_audio(bytes);
            }
        }
        windagent_assistant_api::AssistantUpdate::Interrupted => {
            bridge.voice.clear_output();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::voice_audio::{AudioSink, TICKET_TTL};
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
    fn a_session_target_becomes_a_session_call() {
        let target = target_of(q::VoiceTarget::Session {
            session_id: "ses_1".into(),
        })
        .expect("session target");
        assert_eq!(
            target,
            Target::Session {
                session_id: "ses_1".to_owned(),
            }
        );
        let empty = target_of(q::VoiceTarget::Session {
            session_id: "  ".into(),
        })
        .expect_err("empty session id");
        assert_eq!(
            empty.code,
            windagent_api_v4::error::ErrorCode::InvalidParams
        );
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
                    live: None,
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
