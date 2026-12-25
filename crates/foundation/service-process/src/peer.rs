//! One end of a connection between a service and the process that uses it.

use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_ipc::{Connection, Incoming, IpcError, RequestContext, RpcError};

use windagent_service::{CallError, Caller, Failure, Handler};

const PING: &str = "$/ping";
const STOP: &str = "$/stop";
const OPEN: &str = "$/open";
const ITEM: &str = "$/item";
const END: &str = "$/end";
const CLOSE: &str = "$/close";

/// The service answered with its own error, which is in `data`.
const CODE_ANSWER: i64 = 1;
/// The call failed on the way; `data` is a [`CallError`].
const CODE_CALL: i64 = 2;
const CODE_UNKNOWN_METHOD: i64 = -32601;

type Item = Result<Value, Failure>;

#[derive(Serialize, Deserialize)]
struct OpenParams {
    stream: u64,
    method: String,
    params: Value,
}

#[derive(Serialize, Deserialize)]
struct StreamItem {
    stream: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

enum Queued {
    Post(&'static str, Value),
    /// Answered when every post before it has been sent.
    Sent(oneshot::Sender<()>),
}

/// A live connection. It answers with its [`Handler`] and calls the other side.
pub struct Peer {
    connection: Connection,
    posts: mpsc::UnboundedSender<Queued>,
    /// Posts not sent yet.
    waiting: Arc<AtomicUsize>,
    next_stream: AtomicU64,
    /// Streams this side reads.
    reading: Mutex<HashMap<u64, mpsc::UnboundedSender<Item>>>,
    /// Streams the other side reads.
    writing: Mutex<HashMap<u64, CancellationToken>>,
    stop: CancellationToken,
    drained: CancellationToken,
}

impl fmt::Debug for Peer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.connection.fmt(formatter)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Peer {
    /// Ready to call. Nothing is answered before [`Peer::serve`].
    pub fn new(connection: Connection) -> Arc<Self> {
        let (posts, mut queued) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let sending = connection.clone();
        let left = Arc::clone(&waiting);
        tokio::spawn(async move {
            while let Some(next) = queued.recv().await {
                let (method, params) = match next {
                    Queued::Post(method, params) => (method, params),
                    Queued::Sent(waiter) => {
                        let _ = waiter.send(());
                        continue;
                    }
                };
                let sent = sending.notify(method, Some(params)).await;
                left.fetch_sub(1, Ordering::SeqCst);
                // Any other error (too large) loses only this post.
                if matches!(sent, Err(IpcError::Closed)) {
                    break;
                }
            }
        });
        Arc::new(Self {
            connection,
            posts,
            waiting,
            next_stream: AtomicU64::new(0),
            reading: Mutex::default(),
            writing: Mutex::default(),
            stop: CancellationToken::new(),
            drained: CancellationToken::new(),
        })
    }

    fn queue(&self, method: &'static str, params: Value) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let _ = self.posts.send(Queued::Post(method, params));
    }

    async fn flush_posts(&self) {
        if self.waiting.load(Ordering::SeqCst) > 0 {
            let (waiter, sent) = oneshot::channel();
            let _ = self.posts.send(Queued::Sent(waiter));
            let _ = sent.await;
        }
    }

    /// Sends a request after the posts made before it.
    async fn send(&self, method: &str, params: Option<Value>) -> Result<Value, IpcError> {
        self.flush_posts().await;
        self.connection.request(method, params).await
    }

    /// Answers the other side until the connection closes.
    pub async fn serve(
        self: Arc<Self>,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        handler: Arc<dyn Handler>,
    ) {
        let _drained = self.drained.clone().drop_guard();
        while let Some(message) = incoming.recv().await {
            match message {
                Incoming::Request(request) => self.request(request, &handler),
                Incoming::Notification(note) => {
                    let params = note.params.unwrap_or(Value::Null);
                    match note.method.as_str() {
                        ITEM => self.item(params),
                        END => {
                            if let Some(stream) = stream_id(&params) {
                                lock(&self.reading).remove(&stream);
                            }
                        }
                        CLOSE => {
                            let open =
                                stream_id(&params).and_then(|id| lock(&self.writing).remove(&id));
                            if let Some(open) = open {
                                open.cancel();
                            }
                        }
                        method => {
                            handler.post(method, &params);
                        }
                    }
                }
            }
        }
        // Whoever still reads a stream learns that the rest will not come.
        for (_, items) in std::mem::take(&mut *lock(&self.reading)) {
            let _ = items.send(Err(lost()));
        }
        for (_, open) in std::mem::take(&mut *lock(&self.writing)) {
            open.cancel();
        }
    }

    fn request(self: &Arc<Self>, request: RequestContext, handler: &Arc<dyn Handler>) {
        let params = request.params().unwrap_or(&Value::Null);
        match request.method() {
            PING => {
                let handler = Arc::clone(handler);
                // Check liveness off the receive loop so slow handlers cannot
                // stall other requests, streams, or posts.
                tokio::spawn(async move {
                    let cancelled = request.cancelled();
                    let check = tokio::task::spawn_blocking(move || handler.busy());
                    let result = tokio::select! {
                        biased;
                        () = cancelled.cancelled() => Err(RpcError::cancelled()),
                        busy = check => match busy {
                            Ok(busy) => Ok(json!({ "busy": busy })),
                            Err(error) => Err(RpcError::internal(error.to_string())),
                        },
                    };
                    let _ = request.respond(result);
                });
            }
            STOP => {
                let _ = request.respond(Ok(Value::Null));
                self.stop.cancel();
            }
            OPEN => self.start_stream(&request, handler),
            method => {
                let Some(answer) = handler.call(method, params) else {
                    let _ = request.respond(Err(unknown(method)));
                    return;
                };
                let cancelled = request.cancelled();
                let peer = Arc::clone(self);
                tokio::spawn(async move {
                    let result = tokio::select! {
                        biased;
                        () = cancelled.cancelled() => Err(RpcError::cancelled()),
                        result = answer => result.map_err(to_rpc),
                    };
                    peer.flush_posts().await;
                    if let Err(error @ IpcError::FrameTooLarge { .. }) = request.respond(result) {
                        let error = CallError::Broken(error.to_string());
                        let _ = request.respond(Err(to_rpc(error.into())));
                    }
                });
            }
        }
    }

    fn start_stream(self: &Arc<Self>, request: &RequestContext, handler: &Arc<dyn Handler>) {
        let open = request.params().map(OpenParams::deserialize);
        let Some(Ok(open)) = open else {
            let _ = request.respond(Err(RpcError::new(-32602, "invalid stream request")));
            return;
        };
        let Some(mut items) = handler.open(&open.method, &open.params) else {
            let _ = request.respond(Err(unknown(&open.method)));
            return;
        };
        let stop = CancellationToken::new();
        lock(&self.writing).insert(open.stream, stop.clone());
        let _ = request.respond(Ok(Value::Null));
        let peer = Arc::clone(self);
        let stream = open.stream;
        tokio::spawn(async move {
            loop {
                let sent = tokio::select! {
                    biased;
                    () = stop.cancelled() => return,
                    sent = async {
                        let Some(item) = items.next().await else { return false };
                        // Terminal failures can be observed before END. Send the
                        // call's final usage first without delaying normal deltas.
                        if item.is_err() {
                            peer.flush_posts().await;
                        }
                        peer.send_item(stream, item).await.is_ok()
                    } => sent,
                };
                if !sent {
                    break;
                }
            }
            lock(&peer.writing).remove(&stream);
            peer.flush_posts().await;
            let _ = peer
                .connection
                .notify(END, Some(json!({ "stream": stream })))
                .await;
        });
    }

    async fn send_item(&self, stream: u64, item: Item) -> Result<(), IpcError> {
        let send = async |item: Item| {
            let (ok, error) = match item {
                Ok(value) => (Some(value), None),
                Err(failure) => (None, Some(to_rpc(failure))),
            };
            let item = serde_json::to_value(StreamItem { stream, ok, error })?;
            self.connection.notify(ITEM, Some(item)).await
        };
        match send(item).await {
            Err(error @ IpcError::FrameTooLarge { .. }) => {
                send(Err(CallError::Broken(error.to_string()).into())).await?;
                Err(error)
            }
            sent => sent,
        }
    }

    fn item(&self, params: Value) {
        let Ok(item) = StreamItem::deserialize(params) else {
            return;
        };
        let value = match item.error {
            Some(error) => Err(from_rpc(error)),
            None => Ok(item.ok.unwrap_or(Value::Null)),
        };
        if let Some(items) = lock(&self.reading).get(&item.stream) {
            let _ = items.send(value);
        }
    }

    /// Whether the other side answers, and if it has work of its own.
    pub(crate) async fn ping(&self) -> Result<bool, IpcError> {
        let answer = self.send(PING, None).await?;
        Ok(answer.get("busy").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Asks the other side to finish.
    pub(crate) async fn ask_to_stop(&self) {
        let _ = self.send(STOP, None).await;
    }

    /// Fires when the other side asked this one to finish.
    pub(crate) fn stop_requested(&self) -> CancellationToken {
        self.stop.clone()
    }

    pub fn close(&self) {
        self.connection.close();
    }

    pub async fn closed(&self) {
        self.connection.wait_closed().await;
    }

    /// The connection ended and the receiver delivered its last notification.
    pub async fn drained(&self) {
        self.drained.cancelled().await;
    }

    pub fn is_closed(&self) -> bool {
        self.connection.closed().is_cancelled()
    }
}

/// The reading end of a stream; dropping it stops the writer.
struct Reading {
    peer: Arc<Peer>,
    id: u64,
    items: mpsc::UnboundedReceiver<Item>,
}

impl Stream for Reading {
    type Item = Item;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Item>> {
        self.items.poll_recv(context)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        if lock(&self.peer.reading).remove(&self.id).is_some() {
            self.peer.queue(CLOSE, json!({ "stream": self.id }));
        }
    }
}

/// Opens a stream on `peer`.
pub(crate) async fn open(
    peer: Arc<Peer>,
    method: &'static str,
    params: Value,
) -> Result<BoxStream<'static, Item>, Failure> {
    let id = peer.next_stream.fetch_add(1, Ordering::Relaxed);
    let (send, items) = mpsc::unbounded_channel();
    lock(&peer.reading).insert(id, send);
    let reading = Reading {
        peer: Arc::clone(&peer),
        id,
        items,
    };
    let request = OpenParams {
        stream: id,
        method: method.to_string(),
        params,
    };
    let request = serde_json::to_value(request).map_err(|error| from_ipc(error.into()))?;
    peer.send(OPEN, Some(request)).await.map_err(from_ipc)?;
    Ok(reading.boxed())
}

pub(crate) async fn call(peer: &Peer, method: &str, params: Value) -> Result<Value, Failure> {
    peer.send(method, Some(params)).await.map_err(from_ipc)
}

impl Caller for Peer {
    fn call(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        Box::pin(async move { call(&self, method, params).await })
    }

    fn open(self: Arc<Self>, method: &'static str, params: Value) -> BoxStream<'static, Item> {
        flatten(open(self, method, params))
    }

    fn post(&self, method: &'static str, params: Value) {
        self.queue(method, params);
    }
}

/// A stream whose opening may fail, as one stream.
pub(crate) fn flatten(
    opening: impl Future<Output = Result<BoxStream<'static, Item>, Failure>> + Send + 'static,
) -> BoxStream<'static, Item> {
    futures_util::stream::once(opening)
        .flat_map(|opened| match opened {
            Ok(items) => items,
            Err(failure) => futures_util::stream::iter([Err(failure)]).boxed(),
        })
        .boxed()
}

fn stream_id(params: &Value) -> Option<u64> {
    params.get("stream").and_then(Value::as_u64)
}

fn lost() -> Failure {
    CallError::Lost("the connection closed".into()).into()
}

fn unknown(method: &str) -> RpcError {
    RpcError::new(CODE_UNKNOWN_METHOD, format!("unknown method {method}"))
}

fn to_rpc(failure: Failure) -> RpcError {
    match failure {
        Failure::Answer(error) => RpcError::new(CODE_ANSWER, "").with_data(error),
        Failure::Call(error) => {
            let data = serde_json::to_value(&error).unwrap_or(Value::Null);
            RpcError::new(CODE_CALL, error.to_string()).with_data(data)
        }
    }
}

fn from_rpc(error: RpcError) -> Failure {
    match (error.code, error.data) {
        (CODE_ANSWER, data) => Failure::Answer(data.unwrap_or(Value::Null)),
        (CODE_CALL, Some(data)) => CallError::deserialize(data)
            .unwrap_or(CallError::Broken(error.message))
            .into(),
        _ => CallError::Broken(error.message).into(),
    }
}

fn from_ipc(error: IpcError) -> Failure {
    match error {
        IpcError::Rpc(error) => from_rpc(error),
        IpcError::Closed => lost(),
        other => CallError::Broken(other.to_string()).into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::*;

    struct SlowBusyHandler {
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
        posted: Arc<AtomicBool>,
    }

    impl Handler for SlowBusyHandler {
        fn call(
            &self,
            method: &str,
            _params: &Value,
        ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
            if method == "fast" {
                return Some(Box::pin(async { Ok(json!("ok")) }));
            }
            None
        }

        fn post(&self, method: &str, _params: &Value) -> bool {
            if method == "note" {
                self.posted.store(true, Ordering::SeqCst);
                return true;
            }
            false
        }

        fn busy(&self) -> bool {
            self.entered.wait();
            self.release.wait();
            true
        }
    }

    #[tokio::test]
    async fn ping_does_not_block_other_calls_or_posts() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let token = windagent_ipc::new_token().expect("token");
        let ((client_conn, client_in), (server_conn, server_in)) = tokio::try_join!(
            Connection::client(client_io, "test-build", &token),
            Connection::server(server_io, "test-build", &token),
        )
        .expect("handshake");

        let client = Peer::new(client_conn);
        let server = Peer::new(server_conn);

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let posted = Arc::new(AtomicBool::new(false));
        let handler: Arc<dyn Handler> = Arc::new(SlowBusyHandler {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            posted: Arc::clone(&posted),
        });

        let client_serve = tokio::spawn(
            Arc::clone(&client).serve(client_in, Arc::new(windagent_service::Handlers(Vec::new()))),
        );
        let server_serve = tokio::spawn(Arc::clone(&server).serve(server_in, handler));

        let ping_client = Arc::clone(&client);
        let ping_task = tokio::spawn(async move { ping_client.ping().await });

        let entered_wait = Arc::clone(&entered);
        tokio::task::spawn_blocking(move || entered_wait.wait())
            .await
            .expect("entered");

        // While `busy()` is blocked, posts and other RPCs still pass through in order.
        client.post("note", json!({}));
        let answer = tokio::time::timeout(Duration::from_secs(2), call(&client, "fast", json!({})))
            .await
            .expect("fast call must not wait for slow ping")
            .expect("fast call ok");
        assert_eq!(answer, json!("ok"));
        assert!(
            posted.load(Ordering::SeqCst),
            "post before call must arrive first"
        );

        let release_wait = Arc::clone(&release);
        tokio::task::spawn_blocking(move || release_wait.wait())
            .await
            .expect("release");
        let busy = tokio::time::timeout(Duration::from_secs(2), ping_task)
            .await
            .expect("ping must complete")
            .expect("join")
            .expect("ping ok");
        assert!(busy);

        client.close();
        server.close();
        let _ = client_serve.await;
        let _ = server_serve.await;
    }
}
