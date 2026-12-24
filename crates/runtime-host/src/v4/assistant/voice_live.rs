//! Một phiên Gemini Live cho mỗi cuộc gọi thoại với phiên trò chuyện.
//!
//! Live chỉ làm tai và miệng: âm thanh mic đi vào, bản chép lời người dùng đi
//! ra `session/prompt` hoặc `session/steer`; câu trả lời cuối của agent được
//! gửi lại để Live đọc thành tiếng. Live không có công cụ và không tự trả lời
//! người dùng.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_gateway_api::{LiveError, LiveEvent, ModelService};
use windagent_protocol::v3 as p;
use windagent_voice_call::State;

use super::super::{Bridge, session};
use super::voice;
use super::voice_audio::{AudioSink, test_ms};

/// Tổng thời gian chờ kết nối và setup Gemini Live.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Sau khoảng yên lặng này, bản chép lời chưa có `finished` vẫn được gửi.
const TRANSCRIPT_IDLE: std::time::Duration = std::time::Duration::from_millis(1200);
/// Mảnh lặp lại trong khoảng này sau khi đã gửi không mở lượt mới.
const REPEAT_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
/// Thời gian tối đa giữ câu trả lời chờ lượt nghe của Gemini đóng lại.
const SPEAK_HOLD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const SYSTEM_PROMPT: &str = "\
Bạn là tai và miệng của một cuộc gọi thoại với phiên trò chuyện WindAgent.\n\
Bạn không có công cụ nào và không được tự trả lời người dùng.\n\
Chỉ chép lại lời người dùng (inputTranscription).\n\
Khi nhận được văn bản là câu trả lời của agent, hãy đọc nguyên văn câu trả lời đó thành tiếng, không thêm bớt và không tự bịa.";

type Out = mpsc::Sender<Value>;

const LOST: &str = "Mất kết nối tới Gemini Live.";

/// Việc gửi vào phiên Live của một cuộc gọi.
pub(super) enum LiveCommand {
    /// PCM 16 kHz base64 từ kênh âm thanh của cuộc gọi.
    Audio(String),
    /// Cập nhật của phiên trò chuyện đích.
    Session(p::SessionUpdate),
}

/// Phiên Live đang chạy của một cuộc gọi có đích là phiên trò chuyện.
pub(super) struct SessionLive {
    session_id: String,
    tx: mpsc::UnboundedSender<LiveCommand>,
    cancel: CancellationToken,
}

impl SessionLive {
    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(super) fn sender(&self) -> mpsc::UnboundedSender<LiveCommand> {
        self.tx.clone()
    }

    pub(super) fn cancel(&self) {
        self.cancel.cancel();
    }

    pub(super) fn sink(&self) -> std::sync::Arc<dyn AudioSink> {
        std::sync::Arc::new(LiveAudioSink {
            tx: self.tx.clone(),
        })
    }
}

struct LiveAudioSink {
    tx: mpsc::UnboundedSender<LiveCommand>,
}

impl AudioSink for LiveAudioSink {
    fn send_audio(&self, pcm16k_base64: String) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let _ = self.tx.send(LiveCommand::Audio(pcm16k_base64));
        Box::pin(async {})
    }
}

struct LiveStart {
    call_id: String,
    session_id: String,
    tx: mpsc::UnboundedSender<LiveCommand>,
    rx: mpsc::UnboundedReceiver<LiveCommand>,
    ready: oneshot::Sender<Result<(), ApiError>>,
    cancel: CancellationToken,
}

fn provider_error(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ProviderError, message)
}

fn open_error(error: &LiveError) -> ApiError {
    let code = match error {
        LiveError::InsecureUrl => ErrorCode::InvalidParams,
        LiveError::Key(_) => ErrorCode::ProviderAuth,
        LiveError::Timeout => ErrorCode::Timeout,
        LiveError::Refused(_) => ErrorCode::ProviderError,
    };
    ApiError::new(code, error.to_string())
}

async fn send(out: &Out, value: Value) -> Result<(), String> {
    out.send(value).await.map_err(|_| LOST.to_string())
}

fn speak_hold_timeout() -> std::time::Duration {
    test_ms("WINDAGENT_TEST_VOICE_SPEAK_HOLD_MS").unwrap_or(SPEAK_HOLD_TIMEOUT)
}

/// Kết nối Live của cuộc gọi mới và chờ tới khi Gemini trả `setupComplete`.
pub(super) async fn connect(
    bridge: std::sync::Arc<Bridge>,
    call_id: String,
    session_id: String,
) -> Result<SessionLive, ApiError> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (ready, ready_rx) = oneshot::channel();
    let cancel = CancellationToken::new();
    let start = LiveStart {
        call_id,
        session_id: session_id.clone(),
        tx: tx.clone(),
        rx,
        ready,
        cancel: cancel.clone(),
    };
    tokio::spawn(run_session_live(bridge, start));
    match tokio::time::timeout(CONNECT_TIMEOUT, ready_rx).await {
        Ok(Ok(Ok(()))) => Ok(SessionLive {
            session_id,
            tx,
            cancel,
        }),
        Ok(Ok(Err(error))) => {
            cancel.cancel();
            Err(error)
        }
        Ok(Err(_)) => {
            cancel.cancel();
            Err(provider_error(
                "Kết nối Gemini Live đóng trước khi hoàn tất thiết lập.",
            ))
        }
        Err(_) => {
            cancel.cancel();
            Err(ApiError::new(
                ErrorCode::Timeout,
                "Quá thời gian kết nối tới Gemini Live.",
            ))
        }
    }
}

async fn run_session_live(bridge: std::sync::Arc<Bridge>, start: LiveStart) {
    let LiveStart {
        call_id,
        session_id,
        tx: _tx,
        mut rx,
        ready,
        cancel,
    } = start;
    let live = match bridge.state.gateway.open_live(setup_frame()).await {
        Ok(live) => live,
        Err(error) => {
            let _ = ready.send(Err(open_error(&error)));
            return;
        }
    };
    let (out, mut events) = (live.out, live.events);
    if ready.send(Ok(())).is_err() {
        return;
    }
    voice::set_call_phase(&bridge, &call_id, State::Listening);
    let mut conversation = Conversation::new(call_id.clone(), session_id);
    loop {
        let flush_at = conversation.flush_deadline;
        let speak_at = conversation.held_reply.as_ref().map(|held| held.deadline);
        tokio::select! {
            () = cancel.cancelled() => break,
            () = bridge.stop.cancelled() => break,
            () = until(flush_at) => {
                if let Err(reason) = conversation.flush_transcript(&bridge).await {
                    disconnected(&bridge, &call_id, &cancel, reason).await;
                    return;
                }
            }
            () = until(speak_at) => {
                if let Err(reason) = conversation.speak_held(&bridge, &out, true).await {
                    disconnected(&bridge, &call_id, &cancel, reason).await;
                    return;
                }
            }
            command = rx.recv() => match command {
                Some(LiveCommand::Audio(data)) => {
                    let payload = json!({
                        "realtimeInput": {
                            "audio": {
                                "mimeType": "audio/pcm;rate=16000",
                                "data": data,
                            }
                        }
                    });
                    if let Err(reason) = send(&out, payload).await {
                        disconnected(&bridge, &call_id, &cancel, reason).await;
                        return;
                    }
                }
                Some(LiveCommand::Session(update)) => {
                    if let Err(reason) = conversation
                        .handle_session_update(&bridge, &out, update)
                        .await
                    {
                        disconnected(&bridge, &call_id, &cancel, reason).await;
                        return;
                    }
                    if cancel.is_cancelled() {
                        break;
                    }
                }
                None => break,
            },
            event = events.recv() => {
                let handled = match event {
                    Some(LiveEvent::Message(value)) => {
                        conversation.handle_message(&bridge, &out, value).await
                    }
                    Some(LiveEvent::Closed { reason }) => {
                        Err(reason.unwrap_or_else(|| "Kết nối Gemini Live đã đóng.".to_string()))
                    }
                    None => Err(LOST.to_string()),
                };
                if let Err(reason) = handled {
                    disconnected(&bridge, &call_id, &cancel, reason).await;
                    return;
                }
            }
        }
    }
}

async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn disconnected(
    bridge: &std::sync::Arc<Bridge>,
    call_id: &str,
    cancel: &CancellationToken,
    reason: String,
) {
    if cancel.is_cancelled() || bridge.stop.is_cancelled() {
        return;
    }
    voice::finish_session_live(std::sync::Arc::clone(bridge), call_id.to_owned(), reason).await;
}

fn setup_frame() -> Value {
    let model = p::DEFAULT_ASSISTANT_MODEL.trim();
    let model = if model.starts_with("models/") {
        model.to_string()
    } else {
        format!("models/{model}")
    };
    json!({
        "setup": {
            "model": model,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": {
                            "voiceName": p::DEFAULT_ASSISTANT_VOICE,
                        }
                    }
                }
            },
            "systemInstruction": {
                "parts": [{ "text": SYSTEM_PROMPT }]
            },
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
        }
    })
}

pub(super) fn merge_transcript(buffer: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if text.starts_with(buffer.as_str()) {
        *buffer = text.to_owned();
    } else if !buffer.ends_with(text) {
        buffer.push_str(text);
    }
}

/// Câu trả lời của agent để Live đọc thành tiếng.
struct Reply {
    item_id: String,
    text: String,
}

struct HeldReply {
    reply: Reply,
    deadline: tokio::time::Instant,
}

struct Conversation {
    call_id: String,
    session_id: String,
    user_text: String,
    flush_deadline: Option<tokio::time::Instant>,
    last_sent: Option<(String, tokio::time::Instant)>,
    pending_turn: Option<String>,
    reply_chunks: HashMap<String, String>,
    last_reply: Option<Reply>,
    speaking_reply: bool,
    had_output: bool,
    /// Live còn trong lượt của chính nó sau khi nghe người dùng.
    listening_turn_open: bool,
    /// Câu trả lời chờ lượt nghe đó đóng; gửi sớm hơn thì tiếng bị mất.
    held_reply: Option<HeldReply>,
    /// Đã gửi câu trả lời mà chưa thấy lượt nghe đóng: dấu kết thúc tới trước
    /// mọi âm thanh là của lượt cũ.
    ignore_old_turn_end: bool,
}

impl Conversation {
    fn new(call_id: String, session_id: String) -> Self {
        Self {
            call_id,
            session_id,
            user_text: String::new(),
            flush_deadline: None,
            last_sent: None,
            pending_turn: None,
            reply_chunks: HashMap::new(),
            last_reply: None,
            speaking_reply: false,
            had_output: false,
            listening_turn_open: false,
            held_reply: None,
            ignore_old_turn_end: false,
        }
    }

    fn reset_reply(&mut self) {
        self.reply_chunks.clear();
        self.last_reply = None;
        self.pending_turn = None;
    }

    async fn handle_session_update(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        out: &Out,
        update: p::SessionUpdate,
    ) -> Result<(), String> {
        match update {
            p::SessionUpdate::TurnStarted { turn_id, .. } => {
                if self.pending_turn.as_deref() == Some(turn_id.as_str()) {
                    self.reply_chunks.clear();
                    self.last_reply = None;
                }
            }
            p::SessionUpdate::AgentMessageChunk { item_id, text } => {
                if self.pending_turn.is_some() {
                    self.reply_chunks
                        .entry(item_id.as_str().to_owned())
                        .or_default()
                        .push_str(&text);
                }
            }
            p::SessionUpdate::ItemCompleted { item_id, kind } => {
                if self.pending_turn.is_some()
                    && kind == windagent_agent_api::item::KIND_AGENT_MESSAGE
                    && let Some(text) = self.reply_chunks.remove(item_id.as_str())
                    && !text.trim().is_empty()
                {
                    self.last_reply = Some(Reply {
                        item_id: item_id.as_str().to_owned(),
                        text,
                    });
                }
            }
            p::SessionUpdate::TurnCompleted { turn_id, state, .. }
                if self.pending_turn.as_deref() == Some(turn_id.as_str()) =>
            {
                let reply = if matches!(state, p::TurnState::Completed) {
                    self.last_reply.take()
                } else {
                    None
                };
                self.reset_reply();
                if let Some(reply) = reply {
                    self.speak(bridge, out, reply).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_message(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        out: &Out,
        value: Value,
    ) -> Result<(), String> {
        let Some(server) = value.get("serverContent").and_then(Value::as_object) else {
            return Ok(());
        };
        let interrupted = server.get("interrupted").and_then(Value::as_bool) == Some(true);
        let turn_complete = server.get("turnComplete").and_then(Value::as_bool) == Some(true);
        let old_turn = self.ignore_old_turn_end && !self.had_output;
        if interrupted && !old_turn {
            self.server_interrupted(bridge);
        }
        if let Some(input) = server.get("inputTranscription").and_then(Value::as_object) {
            let text = input.get("text").and_then(Value::as_str).unwrap_or("");
            let finished = input
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !text.is_empty() || finished {
                self.input_transcript(bridge, text, finished).await?;
            }
        }
        let model_turn = server.get("modelTurn").filter(|value| !value.is_null());
        if model_turn.is_some() && !self.speaking_reply {
            self.listening_turn_open = true;
        }
        if let Some(parts) = model_turn
            .and_then(|turn| turn.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                let Some(inline) = part.get("inlineData").and_then(Value::as_object) else {
                    continue;
                };
                let mime = inline
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !mime.starts_with("audio/") || !self.speaking_reply {
                    continue;
                }
                let Some(data) = inline.get("data").and_then(Value::as_str) else {
                    continue;
                };
                if let Ok(bytes) = windagent_text::decode_base64(data) {
                    self.had_output = true;
                    bridge.voice.push_output_to_call(&self.call_id, bytes);
                }
            }
        }
        if turn_complete {
            self.listening_turn_open = false;
            self.ignore_old_turn_end = false;
            if self.speaking_reply && !old_turn {
                self.speaking_reply = false;
                voice::set_call_phase(bridge, &self.call_id, State::Listening);
            }
            self.speak_held(bridge, out, false).await?;
        }
        Ok(())
    }

    /// Live báo người dùng nói chen vào.
    fn server_interrupted(&mut self, bridge: &std::sync::Arc<Bridge>) {
        bridge.voice.clear_call_output(&self.call_id);
        self.interrupt_reading(bridge);
    }

    fn interrupt_reading(&mut self, bridge: &std::sync::Arc<Bridge>) {
        if self.speaking_reply || self.had_output {
            bridge.voice.clear_call_output(&self.call_id);
            self.speaking_reply = false;
            self.had_output = false;
            self.ignore_old_turn_end = false;
            voice::publish_audio_interrupted(bridge, &self.session_id);
            voice::set_call_phase(bridge, &self.call_id, State::Listening);
        }
    }

    async fn input_transcript(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        text: &str,
        finished: bool,
    ) -> Result<(), String> {
        if !text.is_empty() {
            let fragment = text.trim();
            if self.user_text.is_empty()
                && !fragment.is_empty()
                && let Some((last, at)) = &self.last_sent
                && at.elapsed() <= REPEAT_WINDOW
                && last == fragment
            {
                if finished {
                    self.flush_deadline = None;
                }
                return Ok(());
            }
            self.listening_turn_open = true;
            // Người dùng nói câu mới: ngắt tiếng đang đọc và bỏ câu trả lời đang giữ.
            self.interrupt_reading(bridge);
            self.held_reply = None;
            if self.user_text.is_empty() {
                self.last_sent = None;
            }
            merge_transcript(&mut self.user_text, text);
            self.flush_deadline = if finished {
                None
            } else {
                Some(tokio::time::Instant::now() + TRANSCRIPT_IDLE)
            };
        }
        if finished {
            self.flush_deadline = None;
            let utterance = std::mem::take(&mut self.user_text).trim().to_owned();
            if !utterance.is_empty() {
                self.send_utterance(bridge, utterance).await?;
            }
        }
        Ok(())
    }

    async fn flush_transcript(&mut self, bridge: &std::sync::Arc<Bridge>) -> Result<(), String> {
        self.flush_deadline = None;
        let utterance = std::mem::take(&mut self.user_text).trim().to_owned();
        if utterance.is_empty() {
            return Ok(());
        }
        self.send_utterance(bridge, utterance).await
    }

    async fn send_utterance(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        utterance: String,
    ) -> Result<(), String> {
        self.held_reply = None;
        self.last_sent = Some((utterance.clone(), tokio::time::Instant::now()));
        let spoken = &bridge.assistant.spoken;
        spoken.say(&self.session_id, &utterance);
        let sent = self.submit(bridge, utterance.clone()).await;
        if sent.is_err() {
            spoken.unsay(&self.session_id, &utterance);
        }
        sent
    }

    async fn submit(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        text: String,
    ) -> Result<(), String> {
        self.reset_reply();
        let sid: p::SessionId = self.session_id.as_str().into();
        let active_turn = bridge
            .state
            .session(&sid)
            .and_then(|actor| actor.session.active_turn().ok().flatten());
        if let Some(turn_id) = active_turn {
            let params = p::SessionSteerParams {
                session_id: sid.clone(),
                turn_id: turn_id.clone(),
                client_request_id: uuid::Uuid::new_v4().to_string().into(),
                content: vec![p::ContentBlock::Text { text: text.clone() }],
            };
            match bridge
                .v3::<_, p::SessionSteerResult>("session/steer", &params)
                .await
            {
                Ok(result) if result.accepted => {
                    self.pending_turn = Some(turn_id.as_str().to_owned());
                    return Ok(());
                }
                Ok(_) => {}
                Err(cause) if cause.code == ErrorCode::NotFound => {
                    return Err("Phiên trò chuyện không còn.".to_string());
                }
                Err(cause) => {
                    return Err(format!(
                        "Không gửi được chỉ dẫn tới phiên: {}",
                        cause.message
                    ));
                }
            }
        }
        let params = p::SessionPromptParams {
            session_id: sid,
            client_request_id: uuid::Uuid::new_v4().to_string().into(),
            content: vec![p::ContentBlock::Text { text }],
            model_ref: None,
        };
        let result: p::SessionPromptResult = bridge
            .v3("session/prompt", &params)
            .await
            .map_err(|cause| format!("Không gửi được lời nói tới phiên: {}", cause.message))?;
        self.pending_turn = Some(result.turn_id.as_str().to_owned());
        Ok(())
    }

    async fn speak(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        out: &Out,
        reply: Reply,
    ) -> Result<(), String> {
        self.held_reply = Some(HeldReply {
            reply,
            deadline: tokio::time::Instant::now() + speak_hold_timeout(),
        });
        if self.listening_turn_open {
            return Ok(());
        }
        self.speak_held(bridge, out, false).await
    }

    /// Gửi câu đang giữ. `waited_out` là khi lượt nghe vẫn chưa đóng.
    async fn speak_held(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        out: &Out,
        waited_out: bool,
    ) -> Result<(), String> {
        let Some(HeldReply { reply, .. }) = self.held_reply.take() else {
            return Ok(());
        };
        let payload = json!({
            "clientContent": {
                "turns": [{
                    "role": "user",
                    "parts": [{ "text": reply.text }]
                }],
                "turnComplete": true
            }
        });
        send(out, payload).await?;
        self.speaking_reply = true;
        self.had_output = false;
        self.ignore_old_turn_end = waited_out;
        voice::set_call_phase(bridge, &self.call_id, State::Speaking);
        session::read_aloud(bridge, &self.session_id, &reply.item_id).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_has_no_tools_and_asks_for_audio_transcripts() {
        let frame = setup_frame();
        let setup = &frame["setup"];
        assert_eq!(
            setup["generationConfig"]["responseModalities"],
            json!(["AUDIO"])
        );
        assert!(setup.get("tools").is_none(), "{frame}");
        assert!(setup.get("inputAudioTranscription").is_some(), "{frame}");
        assert!(setup.get("outputAudioTranscription").is_some(), "{frame}");
        let prompt = setup["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .expect("prompt");
        assert!(prompt.contains("không được tự trả lời"), "{prompt}");
    }

    #[test]
    fn transcript_chunks_accumulate_as_deltas_or_cumulative_text() {
        let mut buffer = String::new();
        merge_transcript(&mut buffer, "Xin");
        merge_transcript(&mut buffer, " chào");
        assert_eq!(buffer, "Xin chào");
        let mut cumulative = String::new();
        merge_transcript(&mut cumulative, "Xin");
        merge_transcript(&mut cumulative, "Xin chào");
        merge_transcript(&mut cumulative, "Xin chào");
        assert_eq!(cumulative, "Xin chào");
    }
}
