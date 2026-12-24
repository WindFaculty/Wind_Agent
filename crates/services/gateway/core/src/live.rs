//! Keeps a Gemini Live WebSocket and passes its JSON messages both ways.

use std::time::Duration;

use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::http::Request;
use async_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use async_tungstenite::tungstenite::protocol::CloseFrame;
use async_tungstenite::tungstenite::{Error as WsError, Message};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use windagent_gateway_api::{AuthKind, LiveError, LiveEvent, LiveSocket, Protocol};
use zeroize::Zeroizing;

use crate::providers::Provider;

/// For the connection, and again for Gemini to accept the setup.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(600);
const OUT_CAPACITY: usize = 64;

pub(crate) fn upgrade_request(provider: &Provider, key: &str) -> Result<Request<()>, LiveError> {
    let mut request = provider
        .gemini_live_ws_url()
        .into_client_request()
        .map_err(|error| LiveError::Refused(format!("URL Gemini Live không hợp lệ: {error}")))?;
    let (name, value) = match provider.auth_for(Protocol::GeminiLive) {
        AuthKind::XGoogApiKey => (HeaderName::from_static("x-goog-api-key"), key.to_string()),
        AuthKind::Bearer => (AUTHORIZATION, format!("Bearer {key}")),
        AuthKind::XApiKey => (HeaderName::from_static("x-api-key"), key.to_string()),
        AuthKind::None => return Ok(request),
    };
    let mut value = HeaderValue::from_str(&value)
        .map_err(|_| LiveError::Key("API key Gemini chứa ký tự không hợp lệ.".to_string()))?;
    value.set_sensitive(true);
    request.headers_mut().insert(name, value);
    Ok(request)
}

pub(crate) async fn open(
    provider: &Provider,
    key: Zeroizing<String>,
    setup: Value,
) -> Result<LiveSocket, LiveError> {
    let request = upgrade_request(provider, &key)?;
    drop(key);
    // Both `ring` and `aws-lc-rs` are linked, so TLS needs a chosen default.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let connecting = async_tungstenite::tokio::connect_async(request);
    let (mut socket, _response) = tokio::time::timeout(OPEN_TIMEOUT, connecting)
        .await
        .map_err(|_| LiveError::Timeout)?
        .map_err(|error| LiveError::Refused(format!("Không kết nối được Gemini Live: {error}")))?;
    socket
        .send(Message::text(setup.to_string()))
        .await
        .map_err(|error| {
            LiveError::Refused(format!("Gửi cấu hình Gemini Live thất bại: {error}"))
        })?;
    tokio::time::timeout(OPEN_TIMEOUT, accepted(&mut socket))
        .await
        .map_err(|_| LiveError::Timeout)??;
    let (out, out_rx) = mpsc::channel(OUT_CAPACITY);
    let (events_tx, events) = mpsc::unbounded_channel();
    tokio::spawn(pump(socket, out_rx, events_tx));
    Ok(LiveSocket { out, events })
}

/// Reads until Gemini accepts the setup or says no.
async fn accepted<S>(socket: &mut S) -> Result<(), LiveError>
where
    S: Stream<Item = Result<Message, WsError>> + Sink<Message> + Unpin,
{
    loop {
        let message = match socket.next().await {
            Some(Ok(message)) => message,
            Some(Err(error)) => {
                return Err(LiveError::Refused(format!("Lỗi Gemini Live: {error}")));
            }
            None => {
                return Err(LiveError::Refused(
                    "Kết nối Gemini Live đóng trước khi hoàn tất thiết lập.".to_string(),
                ));
            }
        };
        if let Message::Close(frame) = message {
            let reason = frame.map_or_else(|| "không rõ lý do".to_string(), close_text);
            return Err(LiveError::Refused(format!(
                "Gemini Live từ chối kết nối: {reason}"
            )));
        }
        let Some(value) = json_of(socket, message).await else {
            continue;
        };
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(LiveError::Refused(error_text(error)));
        }
        if value.get("setupComplete").is_some() {
            return Ok(());
        }
    }
}

async fn pump<S>(
    mut socket: S,
    mut out: mpsc::Receiver<Value>,
    events: mpsc::UnboundedSender<LiveEvent>,
) where
    S: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin,
{
    let reason = loop {
        tokio::select! {
            biased;
            value = out.recv() => {
                let Some(value) = value else { break None };
                if let Err(error) = socket.send(Message::text(value.to_string())).await {
                    break Some(format!("Mất kết nối tới Gemini Live: {error}"));
                }
            }
            message = socket.next() => match message {
                None => break None,
                Some(Err(error)) => break Some(format!("Mất kết nối tới Gemini Live: {error}")),
                Some(Ok(Message::Close(frame))) => {
                    let abnormal = frame.filter(|frame| !matches!(u16::from(frame.code), 1000 | 1001));
                    break abnormal.map(|frame| format!("Gemini Live đóng kết nối: {}", close_text(frame)));
                }
                Some(Ok(message)) => {
                    let Some(value) = json_of(&mut socket, message).await else { continue };
                    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
                        break Some(error_text(error));
                    }
                    if events.send(LiveEvent::Message(value)).is_err() {
                        break None;
                    }
                }
            }
        }
    };
    let _ = events.send(LiveEvent::Closed { reason });
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, socket.close()).await;
}

/// The JSON of a message; answers a ping. Anything else is skipped.
async fn json_of<S: Sink<Message> + Unpin>(socket: &mut S, message: Message) -> Option<Value> {
    match message {
        Message::Text(text) => serde_json::from_str(text.as_str()).ok(),
        Message::Binary(bytes) => serde_json::from_slice(&bytes).ok(),
        Message::Ping(payload) => {
            let _ = socket.send(Message::Pong(payload)).await;
            None
        }
        Message::Pong(_) | Message::Frame(_) | Message::Close(_) => None,
    }
}

fn close_text(frame: CloseFrame) -> String {
    format!("({}) {}", u16::from(frame.code), frame.reason)
}

fn error_text(error: &Value) -> String {
    let detail = error["message"]
        .as_str()
        .map_or_else(|| error.to_string(), str::to_string);
    format!("Gemini Live gặp lỗi: {detail}")
}
