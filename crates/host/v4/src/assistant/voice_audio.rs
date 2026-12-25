//! Kênh âm thanh WebSocket của một cuộc gọi thoại: chỉ loopback, một token
//! dùng một lần có hạn, PCM16 hai chiều (vào 16 kHz, ra 24 kHz).

use std::collections::VecDeque;
use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use windagent_host_core::state::HostState;
use windagent_ipc::{new_token, token_matches};
use windagent_text::encode_base64;

/// Hạn của vé kết nối; khớp mẫu màn hình.
pub const TICKET_TTL: Duration = Duration::from_secs(30);
/// Thời gian chờ kênh âm thanh nối lại trước khi kết thúc cuộc gọi.
const RECONNECT_GRACE: Duration = Duration::from_secs(15);
const MAX_QUEUED_FRAMES: usize = 64;
const MAX_BATCH_BYTES: usize = 16 * 1024;
const MIN_OUTPUT_BATCH: usize = 2048;
const OUTPUT_COALESCE_WAIT: Duration = Duration::from_millis(10);
const INPUT_BATCH_BYTES: usize = 4096;
const TYPING_QUIET: Duration = Duration::from_secs(5 * 60);
const INPUT_COALESCE_WAIT: Duration = Duration::from_millis(20);

/// Thay đổi của kênh âm thanh mà lớp cuộc gọi cần biết.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioEvent {
    Connected,
    Disconnected,
    TicketExpired,
}

pub(super) fn ticket_ttl() -> Duration {
    test_ms("WINDAGENT_TEST_VOICE_TICKET_TTL_MS").unwrap_or(TICKET_TTL)
}

pub(super) fn reconnect_grace() -> Duration {
    test_ms("WINDAGENT_TEST_VOICE_DISCONNECT_MS").unwrap_or(RECONNECT_GRACE)
}

/// Trợ lý được bật vì một tin gõ tay nghỉ sau chừng này không ai gõ.
pub(super) fn typing_quiet() -> Duration {
    test_ms("WINDAGENT_TEST_ASSISTANT_QUIET_MS").unwrap_or(TYPING_QUIET)
}

/// Bản debug cho test rút ngắn các khoảng chờ của cuộc gọi.
pub(super) fn test_ms(name: &str) -> Option<Duration> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let ms = std::env::var(name).ok()?.parse().ok()?;
    Some(Duration::from_millis(ms))
}

/// Nhận PCM16 16 kHz đã mã base64 từ kênh âm thanh (thay được trong test).
pub trait AudioSink: Send + Sync + 'static {
    fn send_audio(&self, pcm16k_base64: String) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub struct HostAudioSink {
    state: Arc<HostState>,
}

impl HostAudioSink {
    pub fn new(state: Arc<HostState>) -> Self {
        Self { state }
    }
}

impl AudioSink for HostAudioSink {
    fn send_audio(&self, pcm16k_base64: String) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let _ = state.assistant.send_audio(pcm16k_base64).await;
        })
    }
}

struct Ticket {
    value: String,
    expires_at: Instant,
    expires_ms: u64,
    used: bool,
    generation: u64,
}

struct Shared {
    sink: Arc<dyn AudioSink>,
    ticket: Mutex<Ticket>,
    ticket_changed: watch::Sender<u64>,
    paused: AtomicBool,
    cancel: CancellationToken,
    output: Arc<FrameQueue>,
    connection: Mutex<Option<(u64, CancellationToken)>>,
    next_connection: AtomicU64,
    ever_connected: AtomicBool,
    events: mpsc::UnboundedSender<AudioEvent>,
}

/// Hàng đợi khung có giới hạn: đầy thì bỏ khung cũ nhất.
struct FrameQueue {
    frames: Mutex<VecDeque<Vec<u8>>>,
    capacity: usize,
    notify: Notify,
}

impl FrameQueue {
    fn new(capacity: usize) -> Self {
        Self {
            frames: Mutex::new(VecDeque::new()),
            capacity,
            notify: Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Vec<u8>>> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mut frames = self.lock();
        while frames.len() >= self.capacity {
            frames.pop_front();
        }
        frames.push_back(bytes);
        drop(frames);
        self.notify.notify_one();
    }

    fn clear(&self) {
        self.lock().clear();
    }

    fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn take_batch(&self, max_bytes: usize) -> Option<Vec<u8>> {
        let mut frames = self.lock();
        let mut batch = frames.pop_front()?;
        while batch.len() < max_bytes {
            let Some(next) = frames.front() else {
                break;
            };
            if batch.len() + next.len() > max_bytes {
                break;
            }
            if let Some(next) = frames.pop_front() {
                batch.extend_from_slice(&next);
            }
        }
        Some(batch)
    }
}

/// Kênh âm thanh của một cuộc gọi. Dropping nó đóng cổng và kết nối.
pub struct AudioServer {
    port: u16,
    shared: Arc<Shared>,
    events: Mutex<Option<mpsc::UnboundedReceiver<AudioEvent>>>,
}

impl AudioServer {
    pub async fn bind(
        state: Arc<HostState>,
        parent_stop: CancellationToken,
    ) -> std::io::Result<Self> {
        Self::bind_with_sink(
            Arc::new(HostAudioSink::new(Arc::clone(&state))),
            parent_stop,
            ticket_ttl(),
        )
        .await
    }

    pub(super) async fn bind_with_sink(
        sink: Arc<dyn AudioSink>,
        parent_stop: CancellationToken,
        ttl: Duration,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let token = new_token().map_err(std::io::Error::other)?;
        let now_ms = epoch_ms();
        let (events, events_rx) = mpsc::unbounded_channel();
        let (ticket_changed, _) = watch::channel(0u64);
        let shared = Arc::new(Shared {
            sink,
            ticket: Mutex::new(Ticket {
                value: token,
                expires_at: Instant::now() + ttl,
                expires_ms: now_ms.saturating_add(duration_ms(ttl)),
                used: false,
                generation: 0,
            }),
            ticket_changed,
            paused: AtomicBool::new(false),
            cancel: CancellationToken::new(),
            output: Arc::new(FrameQueue::new(MAX_QUEUED_FRAMES)),
            connection: Mutex::new(None),
            next_connection: AtomicU64::new(0),
            ever_connected: AtomicBool::new(false),
            events,
        });
        let app = Router::new()
            .route("/", any(ws_route))
            .with_state(Arc::clone(&shared));
        let stop = shared.cancel.clone();
        let cancel = shared.cancel.clone();
        let serve_cancel = shared.cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = parent_stop.cancelled() => cancel.cancel(),
                _ = axum::serve(listener, app)
                    .with_graceful_shutdown(serve_cancel.cancelled_owned()) => {}
            }
        });
        watch_ticket_expiry(Arc::clone(&shared));
        Ok(Self {
            port,
            shared,
            events: Mutex::new(Some(events_rx)),
        })
    }

    pub(super) fn take_events(&self) -> Option<mpsc::UnboundedReceiver<AudioEvent>> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Vé ban đầu (hoặc vé mới sau `reissue`).
    pub fn ticket(&self) -> (String, u64) {
        let ticket = self
            .shared
            .ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (
            format!("ws://127.0.0.1:{}/?token={}", self.port, ticket.value),
            ticket.expires_ms,
        )
    }

    /// Cấp vé mới cho lần kết nối lại; vé cũ hết hiệu lực.
    pub fn reissue(&self, ttl: Duration) -> std::io::Result<(String, u64)> {
        let token = new_token().map_err(std::io::Error::other)?;
        let expires_ms = epoch_ms().saturating_add(duration_ms(ttl));
        let generation = {
            let mut ticket = self
                .shared
                .ticket
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            ticket.generation = ticket.generation.wrapping_add(1);
            ticket.value = token;
            ticket.expires_at = Instant::now() + ttl;
            ticket.expires_ms = expires_ms;
            ticket.used = false;
            ticket.generation
        };
        let _ = self.shared.ticket_changed.send(generation);
        Ok((self.url(), expires_ms))
    }

    fn url(&self) -> String {
        let ticket = self
            .shared
            .ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        format!("ws://127.0.0.1:{}/?token={}", self.port, ticket.value)
    }

    /// Tạm dừng: không gửi ra, bỏ âm thanh vào, giữ kết nối và cổng.
    pub fn pause(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        if paused {
            self.shared.output.clear();
        }
    }

    pub fn push_output(&self, pcm24k: Vec<u8>) {
        if !self.shared.paused.load(Ordering::Acquire) {
            self.shared.output.push(pcm24k);
        }
    }

    pub fn clear_output(&self) {
        self.shared.output.clear();
    }

    #[cfg(test)]
    fn port(&self) -> u16 {
        self.port
    }

    #[cfg(test)]
    fn pause_flag(&self, paused: bool) {
        self.pause(paused);
    }
}

impl Drop for AudioServer {
    fn drop(&mut self) {
        self.shared.cancel.cancel();
        if let Some((_, old)) = self
            .shared
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            old.cancel();
        }
    }
}

fn watch_ticket_expiry(shared: Arc<Shared>) {
    let mut changed = shared.ticket_changed.subscribe();
    tokio::spawn(async move {
        loop {
            let (generation, expires_at, used) = {
                let ticket = shared.ticket.lock().unwrap_or_else(PoisonError::into_inner);
                (ticket.generation, ticket.expires_at, ticket.used)
            };
            if used {
                tokio::select! {
                    () = shared.cancel.cancelled() => break,
                    result = changed.changed() => {
                        if result.is_err() {
                            break;
                        }
                    }
                }
                continue;
            }
            let sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at));
            tokio::select! {
                () = shared.cancel.cancelled() => break,
                result = changed.changed() => {
                    if result.is_err() {
                        break;
                    }
                }
                () = sleep => {
                    let still_unused = {
                        let ticket = shared.ticket.lock().unwrap_or_else(PoisonError::into_inner);
                        ticket.generation == generation
                            && !ticket.used
                            && Instant::now() >= ticket.expires_at
                    };
                    if still_unused {
                        if !shared.ever_connected.load(Ordering::Acquire) {
                            let _ = shared.events.send(AudioEvent::TicketExpired);
                        }
                        break;
                    }
                }
            }
        }
    });
}

#[derive(Deserialize)]
struct WsQuery {
    token: Option<String>,
}

fn allowed_origin(headers: &HeaderMap) -> bool {
    match headers.get(header::ORIGIN) {
        None => true,
        Some(_) => headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .and_then(|origin| url::Url::parse(origin).ok())
            .is_some_and(|origin| {
                matches!(
                    origin.host_str(),
                    Some("localhost" | "127.0.0.1" | "tauri.localhost")
                )
            }),
    }
}

impl Shared {
    fn consume_ticket(&self, provided: &str) -> bool {
        let mut ticket = self.ticket.lock().unwrap_or_else(PoisonError::into_inner);
        let matches = token_matches(&ticket.value, provided);
        if !matches || ticket.used || Instant::now() > ticket.expires_at {
            return false;
        }
        ticket.used = true;
        true
    }
}

async fn ws_route(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
) -> Response {
    if !allowed_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(provided) = query.token.as_deref() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !shared.consume_ticket(provided) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(move |socket| run_connection(socket, shared))
}

async fn run_connection(socket: WebSocket, shared: Arc<Shared>) {
    let id = shared.next_connection.fetch_add(1, Ordering::AcqRel) + 1;
    let conn = CancellationToken::new();
    if let Some((_, old)) = shared
        .connection
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace((id, conn.clone()))
    {
        old.cancel();
    }
    shared.ever_connected.store(true, Ordering::Release);
    let _ = shared.events.send(AudioEvent::Connected);
    let (mut sink, mut stream) = socket.split();
    let mut pending_input: Vec<u8> = Vec::new();
    let mut flush_at: Option<tokio::time::Instant> = None;
    loop {
        let wait_until =
            flush_at.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            biased;
            () = shared.cancel.cancelled() => break,
            () = conn.cancelled() => break,
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if !shared.paused.load(Ordering::Acquire) {
                        pending_input.extend_from_slice(&bytes);
                        if pending_input.len() >= INPUT_BATCH_BYTES {
                            flush_input(&shared, &mut pending_input).await;
                            flush_at = None;
                        } else if flush_at.is_none() {
                            flush_at = Some(tokio::time::Instant::now() + INPUT_COALESCE_WAIT);
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            },
            () = tokio::time::sleep_until(wait_until), if flush_at.is_some() => {
                if shared.paused.load(Ordering::Acquire) {
                    pending_input.clear();
                } else {
                    flush_input(&shared, &mut pending_input).await;
                }
                flush_at = None;
            },
            () = shared.output.notify.notified() => {
                if shared.paused.load(Ordering::Acquire) {
                    shared.output.clear();
                    continue;
                }
                let Some(mut batch) = shared.output.take_batch(MAX_BATCH_BYTES) else {
                    continue;
                };
                if batch.len() < MIN_OUTPUT_BATCH {
                    let _ = tokio::time::timeout(
                        OUTPUT_COALESCE_WAIT,
                        shared.output.notify.notified(),
                    ).await;
                    while batch.len() < MAX_BATCH_BYTES
                        && let Some(next) = shared.output.take_batch(MAX_BATCH_BYTES - batch.len())
                    {
                        batch.extend_from_slice(&next);
                    }
                }
                if shared.paused.load(Ordering::Acquire) {
                    continue;
                }
                if sink.send(Message::Binary(batch.into())).await.is_err() {
                    break;
                }
                // One signal can stand for many frames: ask for another round
                // until the queue is empty.
                if !shared.output.is_empty() {
                    shared.output.notify.notify_one();
                }
            },
        }
    }
    if !pending_input.is_empty() && !shared.paused.load(Ordering::Acquire) {
        flush_input(&shared, &mut pending_input).await;
    }
    let _ = sink
        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code: close_code::NORMAL,
            reason: "cuộc gọi đã kết thúc".into(),
        })))
        .await;
    let _ = sink.close().await;
    let mut slot = shared
        .connection
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_some_and(|(current, _)| *current == id) {
        *slot = None;
        drop(slot);
        if !shared.cancel.is_cancelled() {
            let _ = shared.events.send(AudioEvent::Disconnected);
        }
    }
}

async fn flush_input(shared: &Shared, pending: &mut Vec<u8>) {
    if pending.is_empty() {
        return;
    }
    let bytes = std::mem::take(pending);
    shared.sink.send_audio(encode_base64(&bytes)).await;
}

fn epoch_ms() -> u64 {
    u64::try_from(super::super::convert::now_ms()).unwrap_or(0)
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use futures_util::{SinkExt, StreamExt};
    use tokio::time::timeout;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;

    use super::*;
    use windagent_text::decode_base64;

    #[derive(Default)]
    struct RecordingSink {
        data: Mutex<Vec<u8>>,
        calls: AtomicUsize,
    }

    impl AudioSink for RecordingSink {
        fn send_audio(
            &self,
            pcm16k_base64: String,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                if let Ok(bytes) = decode_base64(&pcm16k_base64) {
                    self.data.lock().expect("lock").extend_from_slice(&bytes);
                    self.calls.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    #[test]
    fn bounded_queue_drops_the_oldest_frames_and_batches_small_ones() {
        let queue = FrameQueue::new(3);
        for n in 1..=4u8 {
            queue.push(vec![n]);
        }
        let batch = queue.take_batch(16).expect("batch");
        assert_eq!(batch, vec![2, 3, 4]);
        assert!(queue.take_batch(16).is_none());
        queue.push(vec![1; 3]);
        queue.push(vec![2; 4]);
        assert_eq!(queue.take_batch(5).expect("first batch"), vec![1, 1, 1]);
        assert_eq!(queue.take_batch(5).expect("second batch"), vec![2; 4]);
        queue.push(vec![3; 4]);
        queue.clear();
        assert!(queue.take_batch(16).is_none());
    }

    #[test]
    fn origin_must_be_local_or_absent() {
        let mut headers = HeaderMap::new();
        assert!(allowed_origin(&headers));
        headers.insert(header::ORIGIN, "http://localhost:5173".parse().expect("h"));
        assert!(allowed_origin(&headers));
        headers.insert(header::ORIGIN, "http://tauri.localhost".parse().expect("h"));
        assert!(allowed_origin(&headers), "the desktop app on Windows");
        headers.insert(header::ORIGIN, "https://evil.example".parse().expect("h"));
        assert!(!allowed_origin(&headers));
    }

    async fn wait_len(data: &Mutex<Vec<u8>>, len: usize) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if data.lock().expect("lock").len() >= len {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("sink did not receive {len} bytes");
    }

    #[tokio::test]
    async fn audio_stream_is_loopback_one_use_and_pauses_without_closing() {
        let sink = Arc::new(RecordingSink::default());
        let server = AudioServer::bind_with_sink(
            Arc::clone(&sink) as Arc<dyn AudioSink>,
            CancellationToken::new(),
            TICKET_TTL,
        )
        .await
        .expect("bind");
        assert_ne!(server.port(), 0);
        let (url, expires_ms) = server.ticket();
        assert!(url.starts_with("ws://127.0.0.1:"));
        assert!(expires_ms > 0);
        let (mut ws, _) = connect_async(url.clone()).await.expect("connect");
        assert!(
            connect_async(url.clone()).await.is_err(),
            "vé chỉ dùng một lần"
        );

        let pcm: Vec<u8> = (0..5000u32).map(|n| (n % 251) as u8).collect();
        ws.send(WsMessage::Binary(pcm.clone().into()))
            .await
            .expect("input");
        wait_len(&sink.data, pcm.len()).await;
        assert_eq!(*sink.data.lock().expect("lock"), pcm);

        server.push_output(vec![1, 2, 3, 4]);
        let message = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("output timeout")
            .expect("closed")
            .expect("ws");
        let WsMessage::Binary(bytes) = message else {
            panic!("expected binary, got {message:?}");
        };
        assert_eq!(bytes.as_ref(), &[1, 2, 3, 4]);

        // Longer than one batch, pushed before the connection reads any of it.
        for _ in 0..20 {
            server.push_output(vec![6; 4000]);
        }
        let mut received = 0;
        while received < 80_000 {
            let message = timeout(Duration::from_secs(2), ws.next())
                .await
                .expect("the tail of the answer stayed in the queue")
                .expect("closed")
                .expect("ws");
            if let WsMessage::Binary(bytes) = message {
                received += bytes.len();
            }
        }

        server.pause_flag(true);
        let before = sink.data.lock().expect("lock").len();
        ws.send(WsMessage::Binary(vec![9; 5000].into()))
            .await
            .expect("paused input");
        server.push_output(vec![7; 3000]);
        assert!(
            timeout(Duration::from_millis(150), ws.next())
                .await
                .is_err(),
            "paused call must not send"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            sink.data.lock().expect("lock").len(),
            before,
            "paused call must drop input"
        );

        server.pause_flag(false);
        server.push_output(vec![5; 3000]);
        let message = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("resumed output")
            .expect("closed")
            .expect("ws");
        let WsMessage::Binary(bytes) = message else {
            panic!("expected binary");
        };
        assert_eq!(bytes.len(), 3000);
        assert!(bytes.iter().all(|byte| *byte == 5));
        assert_eq!(sink.data.lock().expect("lock").len(), before);

        drop(server);
        let closed = timeout(Duration::from_secs(2), async {
            loop {
                match ws.next().await {
                    None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => break true,
                    Some(Ok(_)) => continue,
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(closed, "đóng cuộc gọi phải đóng WebSocket");
    }

    #[tokio::test]
    async fn expired_and_bad_origin_tickets_are_refused() {
        let sink = Arc::new(RecordingSink::default());
        let server = AudioServer::bind_with_sink(
            Arc::clone(&sink) as Arc<dyn AudioSink>,
            CancellationToken::new(),
            Duration::from_millis(10),
        )
        .await
        .expect("bind");
        let (url, _) = server.ticket();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(connect_async(url).await.is_err());

        let server = AudioServer::bind_with_sink(
            Arc::clone(&sink) as Arc<dyn AudioSink>,
            CancellationToken::new(),
            TICKET_TTL,
        )
        .await
        .expect("bind");
        let (url, _) = server.ticket();
        let mut request = url.into_client_request().expect("request");
        request.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(connect_async(request).await.is_err());
    }
}
