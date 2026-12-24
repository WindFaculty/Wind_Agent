//! A JSON-RPC 2.0 connection over any [`Transport`].
//!
//! Two background tasks own the read and write halves. The outbound queue is
//! bounded (`OUTBOUND_QUEUE_FRAMES`) and async sends wait for room; inbound
//! requests and notifications are queued without a bound so the reader never
//! stops consuming responses while a handler is slow.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::OUTBOUND_QUEUE_FRAMES;
use crate::Transport;
use crate::error::{IpcError, RpcError};
use crate::frame::{encode_frame, read_frame};
use crate::handshake;
use crate::message::{CANCEL_METHOD, Message, RequestId};

struct Inner {
    outbound: mpsc::Sender<Vec<u8>>,
    pending: Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, IpcError>>>>,
    incoming_cancel: Mutex<HashMap<RequestId, CancellationToken>>,
    next_id: AtomicU64,
    closed: CancellationToken,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn fail_closed(&self) {
        self.closed.cancel();
        let pending = std::mem::take(&mut *lock(&self.pending));
        for (_, sender) in pending {
            let _ = sender.send(Err(IpcError::Closed));
        }
        let incoming = std::mem::take(&mut *lock(&self.incoming_cancel));
        for (_, token) in incoming {
            token.cancel();
        }
    }

    fn send_now_or_spawn(&self, frame: Vec<u8>) -> Result<(), IpcError> {
        if self.closed.is_cancelled() {
            return Err(IpcError::Closed);
        }
        match self.outbound.try_send(frame) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(frame)) => {
                let handle = tokio::runtime::Handle::try_current().map_err(|_| IpcError::Closed)?;
                let sender = self.outbound.clone();
                handle.spawn(async move {
                    let _ = sender.send(frame).await;
                });
                Ok(())
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(IpcError::Closed),
        }
    }
}

/// A notification sent one way (no response is expected).
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Option<Value>,
}

/// An incoming message handed to the service side of a connection.
pub enum Incoming {
    Request(RequestContext),
    Notification(Notification),
}

/// One incoming request; call [`RequestContext::respond`] once with the result.
pub struct RequestContext {
    inner: Arc<Inner>,
    id: RequestId,
    method: String,
    params: Option<Value>,
    cancelled: CancellationToken,
    responded: AtomicBool,
}

impl RequestContext {
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    pub fn method(&self) -> &str {
        &self.method
    }

    pub fn params(&self) -> Option<&Value> {
        self.params.as_ref()
    }

    /// Fires when the peer sends `$/cancelRequest` for this id or the
    /// connection closes.
    pub fn cancelled(&self) -> CancellationToken {
        self.cancelled.clone()
    }

    /// Sends the JSON-RPC response. A second call returns an error.
    pub fn respond(&self, result: Result<Value, RpcError>) -> Result<(), IpcError> {
        let message = match result {
            Ok(value) => Message::response(self.id.clone(), value),
            Err(error) => Message::error(self.id.clone(), error),
        };
        let frame = encode_frame(&message)?;
        if self.responded.swap(true, Ordering::SeqCst) {
            return Err(IpcError::InvalidMessage(
                "response has already been sent".into(),
            ));
        }
        lock(&self.inner.incoming_cancel).remove(&self.id);
        self.inner.send_now_or_spawn(frame)
    }
}

/// A handler that drops its request (error, panic, closed service) still answers,
/// so the peer never waits forever.
impl Drop for RequestContext {
    fn drop(&mut self) {
        if !self.responded.load(Ordering::SeqCst) {
            let _ = self.respond(Err(RpcError::internal("request was dropped")));
        }
    }
}

/// A JSON-RPC 2.0 connection; cheap to clone and share across tasks.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Connection")
            .field("closed", &self.inner.closed.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// Runs the client side handshake, then starts the connection.
    pub async fn client<T: Transport>(
        mut transport: T,
        build_id: &str,
        token: &str,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Incoming>), IpcError> {
        handshake::client(&mut transport, build_id, token).await?;
        Ok(Self::start(transport))
    }

    /// Runs the server side handshake, then starts the connection.
    pub async fn server<T: Transport>(
        mut transport: T,
        build_id: &str,
        token: &str,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Incoming>), IpcError> {
        handshake::server(&mut transport, build_id, token).await?;
        Ok(Self::start(transport))
    }

    fn start<T: Transport>(transport: T) -> (Self, mpsc::UnboundedReceiver<Incoming>) {
        let (read, write) = tokio::io::split(transport);
        let (outbound, outbound_rx) = mpsc::channel::<Vec<u8>>(OUTBOUND_QUEUE_FRAMES);
        let (incoming, incoming_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            outbound,
            pending: Mutex::new(HashMap::new()),
            incoming_cancel: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            closed: CancellationToken::new(),
        });
        let writer_inner = Arc::clone(&inner);
        tokio::spawn(async move {
            writer_task(write, outbound_rx, writer_inner).await;
        });
        let reader_inner = Arc::clone(&inner);
        tokio::spawn(async move {
            reader_task(read, incoming, reader_inner).await;
        });
        (Self { inner }, incoming_rx)
    }

    /// Sends a request and waits for its response.
    pub async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, IpcError> {
        self.request_inner(method, params, None).await
    }

    /// Sends a request and cancels it (sending `$/cancelRequest`) if `cancel`
    /// fires first.
    pub async fn request_cancellable(
        &self,
        method: &str,
        params: Option<Value>,
        cancel: CancellationToken,
    ) -> Result<Value, IpcError> {
        self.request_inner(method, params, Some(cancel)).await
    }

    async fn request_inner(
        &self,
        method: &str,
        params: Option<Value>,
        cancel: Option<CancellationToken>,
    ) -> Result<Value, IpcError> {
        if self.inner.closed.is_cancelled() {
            return Err(IpcError::Closed);
        }
        let raw = self.inner.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let id = RequestId::Number(i64::try_from(raw).unwrap_or(i64::MAX));
        let frame = encode_frame(&Message::request(id.clone(), method, params))?;
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut pending = self.inner.pending.lock().map_err(|_| IpcError::Poisoned)?;
            pending.insert(id.clone(), reply_tx);
        }
        let mut guard = PendingGuard {
            inner: Arc::clone(&self.inner),
            id,
            armed: true,
        };
        // `fail_closed` marks the connection closed before it fails the pending
        // requests, so one added after that is always seen here.
        if self.inner.closed.is_cancelled() {
            return Err(IpcError::Closed);
        }
        self.inner
            .outbound
            .send(frame)
            .await
            .map_err(|_| IpcError::Closed)?;
        let result = match cancel {
            None => match reply_rx.await {
                Ok(result) => result,
                Err(_) => Err(IpcError::Closed),
            },
            Some(token) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => Err(IpcError::Cancelled),
                    reply = reply_rx => match reply {
                        Ok(result) => result,
                        Err(_) => Err(IpcError::Closed),
                    },
                }
            }
        };
        if !matches!(&result, Err(IpcError::Cancelled)) {
            guard.disarm();
        }
        result
    }

    /// Sends a one-way notification, waiting when the outbound queue is full.
    pub async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), IpcError> {
        if self.inner.closed.is_cancelled() {
            return Err(IpcError::Closed);
        }
        let frame = encode_frame(&Message::notification(method, params))?;
        self.inner
            .outbound
            .send(frame)
            .await
            .map_err(|_| IpcError::Closed)
    }

    /// Sends `$/cancelRequest` for `id` without blocking the caller.
    pub fn cancel(&self, id: RequestId) -> Result<(), IpcError> {
        let frame = encode_frame(&Message::cancel(id))?;
        self.inner.send_now_or_spawn(frame)
    }

    /// Token that fires when this connection closes.
    pub fn closed(&self) -> CancellationToken {
        self.inner.closed.clone()
    }

    /// Waits until the connection is closed.
    pub async fn wait_closed(&self) {
        self.inner.closed.cancelled().await;
    }

    /// Closes this end, failing pending requests and cancelling incoming
    /// handler tokens.
    pub fn close(&self) {
        self.inner.fail_closed();
    }
}

struct PendingGuard {
    inner: Arc<Inner>,
    id: RequestId,
    armed: bool,
}

impl PendingGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        lock(&self.inner.pending).remove(&self.id);
        if self.inner.closed.is_cancelled() {
            return;
        }
        let Ok(frame) = encode_frame(&Message::cancel(self.id.clone())) else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let sender = self.inner.outbound.clone();
            handle.spawn(async move {
                let _ = sender.send(frame).await;
            });
        } else {
            let _ = self.inner.outbound.try_send(frame);
        }
    }
}

async fn writer_task<W: AsyncWrite + Unpin + Send>(
    mut write: W,
    mut frames: mpsc::Receiver<Vec<u8>>,
    inner: Arc<Inner>,
) {
    loop {
        tokio::select! {
            () = inner.closed.cancelled() => break,
            frame = frames.recv() => match frame {
                Some(frame) => {
                    let write_result = tokio::select! {
                        () = inner.closed.cancelled() => break,
                        result = async {
                            write.write_all(&frame).await?;
                            write.flush().await
                        } => result,
                    };
                    if write_result.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    inner.fail_closed();
}

async fn reader_task<R: AsyncRead + Unpin + Send>(
    mut read: R,
    incoming: mpsc::UnboundedSender<Incoming>,
    inner: Arc<Inner>,
) {
    loop {
        let result = tokio::select! {
            () = inner.closed.cancelled() => break,
            result = read_frame(&mut read) => result,
        };
        match result {
            Ok(message) => dispatch(message, &incoming, &inner),
            Err(_) => break,
        }
    }
    inner.fail_closed();
}

fn dispatch(message: Message, incoming: &mpsc::UnboundedSender<Incoming>, inner: &Arc<Inner>) {
    match message {
        Message::Response { id, result } => {
            if let Some(sender) = lock(&inner.pending).remove(&id) {
                let _ = sender.send(Ok(result));
            }
        }
        Message::Error { id, error } => {
            if let Some(sender) = lock(&inner.pending).remove(&id) {
                let _ = sender.send(Err(IpcError::Rpc(error)));
            }
        }
        Message::Request { id, method, params } => {
            let token = CancellationToken::new();
            {
                let mut active = lock(&inner.incoming_cancel);
                if let Some(previous) = active.insert(id.clone(), token.clone()) {
                    previous.cancel();
                }
            }
            let context = RequestContext {
                inner: Arc::clone(inner),
                id,
                method,
                params,
                cancelled: token,
                responded: AtomicBool::new(false),
            };
            let _ = incoming.send(Incoming::Request(context));
        }
        Message::Notification { method, params } => {
            if method == CANCEL_METHOD {
                if let Some(id) = cancel_id(params.as_ref())
                    && let Some(token) = lock(&inner.incoming_cancel).remove(&id)
                {
                    token.cancel();
                }
            } else if incoming
                .send(Incoming::Notification(Notification { method, params }))
                .is_err()
            {
                // The local service dropped its receiver; keep reading for
                // responses of outgoing requests.
            }
        }
    }
}

fn cancel_id(params: Option<&Value>) -> Option<RequestId> {
    let id = params?.get("id")?.clone();
    serde_json::from_value(id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OUTBOUND_QUEUE_FRAMES;
    use serde_json::json;
    use std::time::Duration;
    use tokio::time::timeout;

    async fn pair() -> (
        Connection,
        mpsc::UnboundedReceiver<Incoming>,
        Connection,
        mpsc::UnboundedReceiver<Incoming>,
    ) {
        let (a, b) = tokio::io::duplex(64 * 1024);
        let client = tokio::spawn(Connection::client(a, "build-a", "token-a"));
        let server = tokio::spawn(Connection::server(b, "build-a", "token-a"));
        let (client, client_in) = client.await.expect("join").expect("client");
        let (server, server_in) = server.await.expect("join").expect("server");
        (client, client_in, server, server_in)
    }

    #[tokio::test]
    async fn handshake_rejects_wrong_token_and_build_id() {
        let (a, b) = tokio::io::duplex(4096);
        let server = tokio::spawn(Connection::server(b, "build-a", "expected"));
        let client = tokio::spawn(Connection::client(a, "build-a", "wrong"));
        let client_result = client.await.expect("join");
        let server_result = server.await.expect("join");
        assert!(matches!(client_result, Err(IpcError::AuthFailed)));
        assert!(matches!(server_result, Err(IpcError::AuthFailed)));

        let (a, b) = tokio::io::duplex(4096);
        let server = tokio::spawn(Connection::server(b, "build-a", "same"));
        let client = tokio::spawn(Connection::client(a, "build-b", "same"));
        let client_result = client.await.expect("join");
        let server_result = server.await.expect("join");
        assert!(matches!(
            client_result,
            Err(IpcError::BuildMismatch {
                local,
                remote
            }) if local == "build-b" && remote == "build-a"
        ));
        assert!(matches!(
            server_result,
            Err(IpcError::BuildMismatch {
                local,
                remote
            }) if local == "build-a" && remote == "build-b"
        ));
    }

    #[tokio::test]
    async fn a_dropped_request_is_answered_with_an_error() {
        let (client, _client_in, _server, mut server_in) = pair().await;
        let handler = tokio::spawn(async move {
            drop(server_in.recv().await);
            // From here on the service is gone; later requests must not hang.
            drop(server_in);
        });
        for _ in 0..2 {
            let reply = timeout(Duration::from_secs(5), client.request("lost", None))
                .await
                .expect("must be answered");
            assert!(matches!(reply, Err(IpcError::Rpc(_))), "{reply:?}");
        }
        handler.await.expect("handler");
    }

    #[tokio::test]
    async fn requests_notifications_and_parallel_requests_work() {
        let (client, _client_in, server, mut server_in) = pair().await;
        let handler = tokio::spawn(async move {
            let mut count = 0usize;
            while let Some(incoming) = server_in.recv().await {
                match incoming {
                    Incoming::Notification(note) => {
                        assert_eq!(note.method, "hello");
                        assert_eq!(note.params, Some(json!({"n": 1})));
                    }
                    Incoming::Request(ctx) => {
                        count += 1;
                        let n = ctx
                            .params()
                            .and_then(|p| p.get("n"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        ctx.respond(Ok(json!({ "echo": n }))).expect("respond");
                    }
                }
                if count == 100 {
                    break;
                }
            }
            count
        });
        client
            .notify("hello", Some(json!({"n": 1})))
            .await
            .expect("notify");
        let mut tasks = Vec::new();
        for n in 0..100i64 {
            let client = client.clone();
            tasks.push(tokio::spawn(async move {
                let reply = client
                    .request("echo", Some(json!({ "n": n })))
                    .await
                    .expect("request");
                assert_eq!(reply["echo"], n);
            }));
        }
        for task in tasks {
            task.await.expect("join");
        }
        assert_eq!(handler.await.expect("handler join"), 100);
        client.close();
        server.close();
    }

    #[tokio::test]
    async fn dropping_a_request_future_sends_cancel_and_removes_pending() {
        let (client, _client_in, _server, mut server_in) = pair().await;
        let server_ctx = tokio::spawn(async move {
            let Some(Incoming::Request(ctx)) = server_in.recv().await else {
                panic!("expected request");
            };
            ctx.cancelled().cancelled().await;
            assert_eq!(ctx.method(), "slow");
            // answer late is harmlessly ignored by the client
            ctx.respond(Err(RpcError::cancelled())).expect("respond");
        });
        let task = tokio::spawn({
            let client = client.clone();
            async move {
                let _ = client.request("slow", None).await;
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        task.abort();
        let _ = task.await;
        timeout(Duration::from_secs(2), server_ctx)
            .await
            .expect("cancel timeout")
            .expect("server task");
        // The connection still works after a cancelled request.
        client.notify("after", None).await.expect("still connected");
    }

    #[tokio::test]
    async fn cancellable_request_returns_cancelled_and_notifies_server() {
        let (client, _client_in, _server, mut server_in) = pair().await;
        let server_ctx = tokio::spawn(async move {
            let Some(Incoming::Request(ctx)) = server_in.recv().await else {
                panic!("expected request");
            };
            ctx.cancelled().cancelled().await;
        });
        let token = CancellationToken::new();
        let client_task = {
            let client = client.clone();
            let token = token.clone();
            tokio::spawn(async move { client.request_cancellable("slow", None, token).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        token.cancel();
        let error = client_task.await.expect("join").expect_err("cancelled");
        assert!(matches!(error, IpcError::Cancelled));
        timeout(Duration::from_secs(2), server_ctx)
            .await
            .expect("cancel timeout")
            .expect("server task");
    }

    #[tokio::test]
    async fn closing_one_end_fails_pending_and_cancels_incoming() {
        let (client, _client_in, _server, mut server_in) = pair().await;
        let client_task = {
            let client = client.clone();
            tokio::spawn(async move { client.request("slow", None).await })
        };
        let Some(Incoming::Request(ctx)) = server_in.recv().await else {
            panic!("expected request");
        };
        client.close();
        let error = timeout(Duration::from_secs(2), client_task)
            .await
            .expect("pending timeout")
            .expect("join")
            .expect_err("closed");
        assert!(matches!(error, IpcError::Closed));
        timeout(Duration::from_secs(2), ctx.cancelled().cancelled())
            .await
            .expect("incoming cancellation timeout");
        assert!(
            timeout(Duration::from_secs(2), server_in.recv())
                .await
                .expect("recv timeout")
                .is_none()
        );
        assert!(client.closed().is_cancelled());
    }

    #[tokio::test]
    async fn outbound_queue_is_bounded_and_notify_waits() {
        // A peer that never reads: the writer task blocks on the socket after
        // one frame, and the channel holds exactly OUTBOUND_QUEUE_FRAMES.
        let (a, _b) = tokio::io::duplex(64);
        let (conn, _incoming) = Connection::start(a);
        let mut tasks = Vec::new();
        for _ in 0..(OUTBOUND_QUEUE_FRAMES + 8) {
            let conn = conn.clone();
            tasks.push(tokio::spawn(async move { conn.notify("n", None).await }));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !tasks.iter().all(|task| task.is_finished()),
            "the frame past the bound must wait"
        );
        conn.close();
        for task in tasks {
            let _ = task.await;
        }
    }
}
