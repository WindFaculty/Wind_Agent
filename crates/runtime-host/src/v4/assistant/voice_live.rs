//! Một phiên Gemini Live cho mỗi cuộc gọi thoại với phiên trò chuyện.
//!
//! Live chỉ làm tai và miệng: âm thanh mic đi vào, bản chép lời người dùng đi
//! ra `session/prompt` hoặc `session/steer`; câu trả lời cuối của agent được
//! gửi lại để Live đọc thành tiếng. Live không có công cụ và không tự trả lời
//! người dùng.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use async_tungstenite::tungstenite::Message as WsMessage;
use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use futures_util::{Sink, SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_gateway::providers::{Provider, is_secure_base_url};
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
    provider: Provider,
    key: zeroize::Zeroizing<String>,
    tx: mpsc::UnboundedSender<LiveCommand>,
    rx: mpsc::UnboundedReceiver<LiveCommand>,
    ready: oneshot::Sender<Result<(), ApiError>>,
    cancel: CancellationToken,
}

fn provider_error(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ProviderError, message)
}

fn auth_error(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ProviderAuth, message)
}

fn speak_hold_timeout() -> std::time::Duration {
    test_ms("WINDAGENT_TEST_VOICE_SPEAK_HOLD_MS").unwrap_or(SPEAK_HOLD_TIMEOUT)
}

fn build_ws_request(
    provider: &Provider,
    key: &str,
) -> Result<async_tungstenite::tungstenite::http::Request<()>, String> {
    let mut request = provider
        .gemini_live_ws_url()
        .into_client_request()
        .map_err(|error| format!("URL Gemini Live không hợp lệ: {error}"))?;
    let headers = request.headers_mut();
    match provider.auth_for(p::Protocol::GeminiLive) {
        p::AuthKind::XGoogApiKey => {
            let value = HeaderValue::from_str(key)
                .map_err(|_| "API key Gemini chứa ký tự không hợp lệ.".to_string())?;
            headers.insert(HeaderName::from_static("x-goog-api-key"), value);
        }
        p::AuthKind::Bearer => {
            let value = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| "API key không hợp lệ.".to_string())?;
            headers.insert(AUTHORIZATION, value);
        }
        p::AuthKind::XApiKey => {
            let value =
                HeaderValue::from_str(key).map_err(|_| "API key không hợp lệ.".to_string())?;
            headers.insert(HeaderName::from_static("x-api-key"), value);
        }
        p::AuthKind::None => {}
    }
    Ok(request)
}

/// Kết nối Live của cuộc gọi mới và chờ tới khi Gemini trả `setupComplete`.
pub(super) async fn connect(
    bridge: std::sync::Arc<Bridge>,
    call_id: String,
    session_id: String,
) -> Result<SessionLive, ApiError> {
    let provider = crate::assistant::resolve_gemini_provider(&bridge.state);
    if !is_secure_base_url(&provider.base_url) {
        return Err(ApiError::new(
            ErrorCode::InvalidParams,
            "URL máy chủ Gemini không an toàn (yêu cầu HTTPS/WSS hoặc localhost).",
        ));
    }
    let key = if provider.auth_for(p::Protocol::GeminiLive) == p::AuthKind::None {
        zeroize::Zeroizing::new(String::new())
    } else {
        let key = bridge
            .state
            .credentials
            .read(&p::ProviderId::from("gemini"))
            .map_err(|_| auth_error("Không đọc được API key Gemini từ kho bảo mật."))?
            .ok_or_else(|| auth_error("Chưa cấu hình API key cho nhà cung cấp Gemini."))?;
        if key.trim().is_empty() {
            return Err(auth_error("Gemini API key đang trống."));
        }
        key
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let (ready, ready_rx) = oneshot::channel();
    let cancel = CancellationToken::new();
    let start = LiveStart {
        call_id,
        session_id: session_id.clone(),
        provider,
        key,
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
        provider,
        key,
        tx: _tx,
        mut rx,
        ready,
        cancel,
    } = start;
    let ws_req = match build_ws_request(&provider, key.as_str()) {
        Ok(request) => request,
        Err(message) => {
            let _ = ready.send(Err(provider_error(message)));
            return;
        }
    };
    crate::assistant::ensure_rustls_crypto_provider();
    let socket = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        async_tungstenite::tokio::connect_async(ws_req),
    )
    .await
    {
        Ok(Ok((socket, _response))) => socket,
        Ok(Err(cause)) => {
            let _ = ready.send(Err(provider_error(format!(
                "Không kết nối được Gemini Live: {cause}"
            ))));
            return;
        }
        Err(_) => {
            let _ = ready.send(Err(provider_error(
                "Quá thời gian kết nối tới Gemini Live.",
            )));
            return;
        }
    };
    drop(key);
    let mut socket = socket;
    let setup = setup_frame();
    if let Err(message) = send_json(&mut socket, &setup).await {
        let _ = ready.send(Err(provider_error(message)));
        return;
    }
    if let Err(message) = await_setup(&mut socket).await {
        let _ = ready.send(Err(provider_error(message)));
        return;
    }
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
                if let Err(reason) = conversation.speak_held(&bridge, &mut socket, true).await {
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
                    if let Err(reason) = send_json(&mut socket, &payload).await {
                        disconnected(&bridge, &call_id, &cancel, reason).await;
                        return;
                    }
                }
                Some(LiveCommand::Session(update)) => {
                    if let Err(reason) = conversation
                        .handle_session_update(&bridge, &mut socket, update)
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
            incoming = socket.next() => match incoming {
                Some(Ok(WsMessage::Ping(payload))) => {
                    if socket.send(WsMessage::Pong(payload)).await.is_err() {
                        disconnected(
                            &bridge,
                            &call_id,
                            &cancel,
                            "Mất kết nối tới Gemini Live.".to_string(),
                        )
                        .await;
                        return;
                    }
                }
                Some(Ok(message)) => {
                    if let Err(reason) = conversation
                        .handle_message(&bridge, &mut socket, message)
                        .await
                    {
                        disconnected(&bridge, &call_id, &cancel, reason).await;
                        return;
                    }
                }
                Some(Err(_)) | None => {
                    disconnected(
                        &bridge,
                        &call_id,
                        &cancel,
                        "Mất kết nối tới Gemini Live.".to_string(),
                    )
                    .await;
                    return;
                }
            },
        }
    }
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.close(None)).await;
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

async fn send_json<S>(socket: &mut S, value: &Value) -> Result<(), String>
where
    S: Sink<WsMessage> + Unpin + Send,
{
    let text = serde_json::to_string(value)
        .map_err(|error| format!("Không mã hóa được tin Gemini Live: {error}"))?;
    socket
        .send(WsMessage::Text(text.into()))
        .await
        .map_err(|_| "Mất kết nối tới Gemini Live.".to_string())
}

fn parse_frame_text(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|_| "Gemini Live gửi khung không hợp lệ.".to_string())
}

fn extract_error(error: &Value) -> String {
    let detail = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| "Gemini Live gặp lỗi.".to_string());
    format!("Gemini Live gặp lỗi: {detail}")
}

async fn await_setup<S>(socket: &mut S) -> Result<(), String>
where
    S: futures_util::Stream<Item = Result<WsMessage, async_tungstenite::tungstenite::Error>>
        + Sink<WsMessage>
        + Unpin,
{
    loop {
        let next = tokio::time::timeout(CONNECT_TIMEOUT, socket.next())
            .await
            .map_err(|_| "Quá thời gian chờ setupComplete từ Gemini Live.".to_string())?;
        let message = match next {
            Some(Ok(message)) => message,
            Some(Err(_)) | None => {
                return Err("Kết nối Gemini Live đóng trước khi hoàn tất thiết lập.".to_string());
            }
        };
        let value = match message {
            WsMessage::Text(text) => parse_frame_text(text.as_str())?,
            WsMessage::Binary(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| "Khung Gemini Live không hợp lệ.".to_string())?,
            WsMessage::Ping(payload) => {
                let _ = socket.send(WsMessage::Pong(payload)).await;
                continue;
            }
            WsMessage::Close(_) => {
                return Err("Gemini Live từ chối kết nối.".to_string());
            }
            WsMessage::Pong(_) | WsMessage::Frame(_) => continue,
        };
        if let Some(error) = value.get("error").filter(|value| !value.is_null()) {
            return Err(extract_error(error));
        }
        if value.get("setupComplete").is_some() {
            return Ok(());
        }
    }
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

    async fn handle_session_update<S>(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        socket: &mut S,
        update: p::SessionUpdate,
    ) -> Result<(), String>
    where
        S: Sink<WsMessage> + Unpin + Send,
    {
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
                    && kind == windagent_agent::item::KIND_AGENT_MESSAGE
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
                    self.speak(bridge, socket, reply).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_message<S>(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        socket: &mut S,
        message: WsMessage,
    ) -> Result<(), String>
    where
        S: Sink<WsMessage> + Unpin + Send,
    {
        let value = match message {
            WsMessage::Text(text) => parse_frame_text(text.as_str())?,
            WsMessage::Binary(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| "Khung Gemini Live không hợp lệ.".to_string())?,
            WsMessage::Close(_) => return Err("Kết nối Gemini Live đã đóng.".to_string()),
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => return Ok(()),
        };
        if let Some(error) = value.get("error").filter(|value| !value.is_null()) {
            return Err(extract_error(error));
        }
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
                if let Ok(bytes) = crate::rpc::handlers::decode_base64(data) {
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
            self.speak_held(bridge, socket, false).await?;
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

    async fn speak<S>(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        socket: &mut S,
        reply: Reply,
    ) -> Result<(), String>
    where
        S: Sink<WsMessage> + Unpin + Send,
    {
        self.held_reply = Some(HeldReply {
            reply,
            deadline: tokio::time::Instant::now() + speak_hold_timeout(),
        });
        if self.listening_turn_open {
            return Ok(());
        }
        self.speak_held(bridge, socket, false).await
    }

    /// Gửi câu đang giữ. `waited_out` là khi lượt nghe vẫn chưa đóng.
    async fn speak_held<S>(
        &mut self,
        bridge: &std::sync::Arc<Bridge>,
        socket: &mut S,
        waited_out: bool,
    ) -> Result<(), String>
    where
        S: Sink<WsMessage> + Unpin + Send,
    {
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
        send_json(socket, &payload).await?;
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
