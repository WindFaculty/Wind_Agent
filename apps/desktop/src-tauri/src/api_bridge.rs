//! API v4 bridge: one host process per WebView connection. Frames are relayed
//! both ways as they are; each connection's host runs in its own Job Object
//! and is stopped within a deadline when the connection closes.
//!
//! Only one host may work on a profile, so the desktop shell (tray, Windows
//! notifications) shares the connection of the WebView: its requests carry ids
//! from [`SHELL_IDS`] up and their answers stay here, and the topics it reads
//! are not dropped when the WebView stops listening to them.
//!
//! The WebView side is a sink callback, so tests drive the bridge without
//! Tauri or a window.

use std::{
    collections::{BTreeMap, HashMap},
    io::ErrorKind,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::{Value, json};
use tokio::{
    process::{ChildStdin, ChildStdout},
    sync::{Mutex as AsyncMutex, oneshot},
    task::JoinHandle,
    time::{Instant, timeout},
};
use windagent_api_v4::{
    frame::{EventFrame, EventNotification, JsonRpc, Outcome, Request, Response},
    method::{Method, MethodKind},
    ns::{
        event::{EventSubscribe, EventSubscribeParams, EventUnsubscribe, TopicRequest},
        system::{SystemHandshake, SystemShutdown},
    },
};
use windagent_rpc::frame;

use crate::sidecar::{ProcessControl, SidecarProcess, spawn_sidecar};

/// Largest frame accepted in either direction. Matches the API v4 host's
/// limit; the bridge relays frames without reading the negotiated value from
/// the handshake.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// How long the host may take to stop after `system.shutdown` before its Job
/// Object is closed.
pub const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(3);
/// First id of the shell's own requests. The WebView numbers its requests from
/// 1 and never gets here.
pub const SHELL_IDS: u64 = 1 << 52;
/// How long the shell waits for an answer of the host.
const SHELL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a host that died on its own gets to be reaped before it is killed.
const REAP_WAIT: Duration = Duration::from_millis(200);

/// What the WebView receives on its channel: one host frame as JSON text, or
/// the end notice with a Vietnamese reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeOutput {
    Frame(String),
    Closed(String),
}

/// Delivers one output to the WebView; `false` when the channel is gone.
pub type BridgeOutputSink = Arc<dyn Fn(BridgeOutput) -> bool + Send + Sync>;

/// What the shell hears about the connections it shares.
#[derive(Debug, Clone)]
pub enum ShellEvent {
    /// The handshake of this connection is done: requests are answered now.
    Ready(u64),
    /// An event of a topic the shell subscribed to on this connection.
    Topic(u64, EventFrame),
    /// The connection is gone.
    Ended(u64),
}

pub type ShellSink = Arc<dyn Fn(ShellEvent) + Send + Sync>;

/// The shell's part of a connection.
#[derive(Default)]
struct ShellSide {
    /// Id of the WebView's handshake, until it is answered.
    handshake: Option<u64>,
    waiting: HashMap<u64, oneshot::Sender<Outcome>>,
    /// Topics the shell reads, with the last event it was given.
    topics: BTreeMap<String, u64>,
}

/// The part of a host frame that says whom it is for.
#[derive(Deserialize)]
struct Head {
    id: Option<u64>,
    error: Option<IgnoredAny>,
    params: Option<HeadParams>,
}

#[derive(Deserialize)]
struct HeadParams {
    topic: Option<String>,
}

/// Answer of `api_open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ApiOpenResult {
    pub connection_id: u64,
}

struct Connection {
    id: u64,
    label: String,
    sink: BridgeOutputSink,
    shell_sink: Option<ShellSink>,
    shell: Mutex<ShellSide>,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    process: AsyncMutex<Option<ProcessControl>>,
    /// Close was requested, so the end of the host is not reported as lost.
    closing: AtomicBool,
    /// Nothing more is delivered to the WebView.
    finished: AtomicBool,
    /// The shell was told that the connection is over.
    left: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Connection {
    fn begin_shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        let _ = self.tx.send(shutdown_frame(self.id));
    }

    async fn finish_shutdown(&self, within: Duration) {
        self.finished.store(true, Ordering::Release);
        let mut slot = self.process.lock().await;
        if let Some(mut process) = slot.take() {
            process.wait_or_terminate(within).await;
        }
        drop(slot);
        self.abort_tasks();
        self.leave_shell();
    }

    /// The host or the WebView side went away: report it once unless a close
    /// was requested, stop the process if it is still around, and stop
    /// reading and writing.
    async fn lose(&self, reason: &str) {
        if !self.finished.swap(true, Ordering::AcqRel) && !self.closing.load(Ordering::Acquire) {
            let _ = (self.sink)(BridgeOutput::Closed(reason.to_string()));
        }
        let mut slot = self.process.lock().await;
        if let Some(mut process) = slot.take() {
            process.wait_or_terminate(REAP_WAIT).await;
        }
        drop(slot);
        self.leave_shell();
        // Last: this may run inside one of the tasks.
        self.abort_tasks();
    }

    fn shell(&self) -> MutexGuard<'_, ShellSide> {
        self.shell.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell_shell(&self, event: ShellEvent) {
        if let Some(sink) = &self.shell_sink {
            sink(event);
        }
    }

    /// Fails the shell's open requests and tells it once that this is over.
    fn leave_shell(&self) {
        self.shell().waiting.clear();
        if !self.left.swap(true, Ordering::AcqRel) {
            self.tell_shell(ShellEvent::Ended(self.id));
        }
    }

    /// Hands a host frame to the shell when it is about the shell; `false` when
    /// the WebView must not see it.
    fn relay_to_shell(&self, text: &str) -> bool {
        if self.shell_sink.is_none() {
            return true;
        }
        let Ok(head) = serde_json::from_str::<Head>(text) else {
            return true;
        };
        if let Some(id) = head.id {
            if id >= SHELL_IDS {
                let waiting = self.shell().waiting.remove(&id);
                if let (Some(waiting), Ok(response)) =
                    (waiting, serde_json::from_str::<Response>(text))
                {
                    let _ = waiting.send(response.outcome);
                }
                return false;
            }
            if head.error.is_none() && self.shell().handshake.take_if(|own| *own == id).is_some() {
                self.tell_shell(ShellEvent::Ready(self.id));
            }
            return true;
        }
        let reads = head
            .params
            .and_then(|params| params.topic)
            .is_some_and(|topic| self.shell().topics.contains_key(&topic));
        if reads && let Ok(event) = serde_json::from_str::<EventNotification>(text) {
            let frame = event.params;
            let seq = frame.seq.get();
            // The WebView may have asked for older events again.
            let new = self
                .shell()
                .topics
                .get_mut(&frame.topic)
                .is_some_and(|last| seq > std::mem::replace(last, (*last).max(seq)));
            if new {
                self.tell_shell(ShellEvent::Topic(self.id, frame));
            }
        }
        true
    }

    /// Notes what a message of the WebView means for the shell, and keeps the
    /// shell's topics out of an unsubscribe.
    fn observe(&self, message: &mut Value) -> Result<(), String> {
        let id = message.get("id").and_then(Value::as_u64);
        if id.is_some_and(|id| id >= SHELL_IDS) {
            return Err("Số thứ tự của thông điệp không hợp lệ.".to_string());
        }
        let method = message.get("method").and_then(Value::as_str);
        if method == Some(SystemHandshake::SPEC.name) {
            self.shell().handshake = id;
        } else if method == Some(EventUnsubscribe::SPEC.name)
            && let Some(topics) = message
                .pointer_mut("/params/topics")
                .and_then(Value::as_array_mut)
        {
            let shell = self.shell();
            topics.retain(|topic| {
                topic
                    .as_str()
                    .is_none_or(|topic| !shell.topics.contains_key(topic))
            });
        }
        Ok(())
    }

    fn abort_tasks(&self) {
        let tasks = self
            .tasks
            .lock()
            .map(|mut tasks| std::mem::take(&mut *tasks))
            .unwrap_or_default();
        for task in tasks {
            task.abort();
        }
    }
}

/// `system.shutdown` is a command, so the host requires a `request_id`. The
/// WebView numbers its own requests from 1, so id 0 never collides with one.
fn shutdown_frame(connection_id: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": SystemShutdown::SPEC.name,
        "params": {},
        "request_id": format!("desktop-shutdown-{connection_id}"),
    }))
    .unwrap_or_default()
}

async fn run_reader(connection: Arc<Connection>, mut output: ChildStdout) {
    let reason = loop {
        match frame::read(&mut output, MAX_FRAME_BYTES).await {
            Ok(Some(body)) => {
                if connection.closing.load(Ordering::Acquire) {
                    continue;
                }
                let Ok(text) = String::from_utf8(body) else {
                    break "Host gửi một khung không đọc được.";
                };
                if !connection.relay_to_shell(&text) {
                    continue;
                }
                if !(connection.sink)(BridgeOutput::Frame(text)) {
                    connection.closing.store(true, Ordering::Release);
                    break "Cửa sổ đã đóng kết nối.";
                }
            }
            Ok(None) => {
                break if connection.closing.load(Ordering::Acquire) {
                    ""
                } else {
                    "Host đã dừng bất ngờ."
                };
            }
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                break "Host gửi một khung không đọc được.";
            }
            Err(_) => break "Mất kết nối tới host.",
        }
    };
    connection.lose(reason).await;
}

async fn run_writer(
    connection: Arc<Connection>,
    mut input: ChildStdin,
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
) {
    while let Some(body) = receiver.recv().await {
        if frame::write(&mut input, &body).await.is_err() {
            let connection = Arc::clone(&connection);
            tokio::spawn(async move { connection.lose("Mất kết nối tới host.").await });
            break;
        }
    }
}

/// Host connections keyed by the id handed to the WebView.
pub struct ApiBridge {
    executable: PathBuf,
    launch_args: Vec<String>,
    shutdown_deadline: Duration,
    next_id: AtomicU64,
    next_shell_id: AtomicU64,
    shell_sink: Option<ShellSink>,
    connections: Mutex<HashMap<u64, Arc<Connection>>>,
}

impl ApiBridge {
    pub fn new(executable: PathBuf, launch_args: Vec<String>) -> Self {
        Self::with_shutdown_deadline(executable, launch_args, SHUTDOWN_DEADLINE)
    }

    pub fn with_shutdown_deadline(
        executable: PathBuf,
        launch_args: Vec<String>,
        shutdown_deadline: Duration,
    ) -> Self {
        Self {
            executable,
            launch_args,
            shutdown_deadline,
            next_id: AtomicU64::new(0),
            next_shell_id: AtomicU64::new(SHELL_IDS),
            shell_sink: None,
            connections: Mutex::new(HashMap::new()),
        }
    }

    /// Lets the shell share the connections: `sink` hears when one can be used
    /// and the events of the topics the shell subscribed to.
    #[must_use]
    pub fn with_shell(mut self, sink: ShellSink) -> Self {
        self.shell_sink = Some(sink);
        self
    }

    /// Spawns a fresh host process for one WebView connection.
    pub async fn open(&self, label: &str, sink: BridgeOutputSink) -> Result<u64, String> {
        let spawned = spawn_sidecar(&self.executable, &self.launch_args)
            .map_err(|error| format!("Không khởi động được host: {error}"))?;
        let SidecarProcess {
            process,
            input,
            output,
        } = spawned;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, receiver) = tokio::sync::mpsc::unbounded_channel();
        let connection = Arc::new(Connection {
            id,
            label: label.to_string(),
            sink,
            shell_sink: self.shell_sink.clone(),
            shell: Mutex::default(),
            tx,
            process: AsyncMutex::new(Some(process)),
            closing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            left: AtomicBool::new(false),
            tasks: Mutex::new(Vec::new()),
        });
        let reader = tokio::spawn(run_reader(Arc::clone(&connection), output));
        let writer = tokio::spawn(run_writer(Arc::clone(&connection), input, receiver));
        if let Ok(mut tasks) = connection.tasks.lock() {
            tasks.push(reader);
            tasks.push(writer);
        }
        let mut connections = self
            .connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        connections.retain(|_, existing| !existing.finished.load(Ordering::Acquire));
        connections.insert(id, connection);
        Ok(id)
    }

    /// Writes one message to the host as a length-prefixed JSON frame.
    pub fn send(&self, connection_id: u64, mut message: Value) -> Result<(), String> {
        let connection = self.connection(connection_id)?;
        connection.observe(&mut message)?;
        Self::write(&connection, &message)
    }

    /// Sends a request of the shell and waits for its answer.
    pub async fn request<M: Method>(
        &self,
        connection_id: u64,
        params: &M::Params,
    ) -> Result<M::Result, String> {
        let connection = self.connection(connection_id)?;
        let id = self.next_shell_id.fetch_add(1, Ordering::Relaxed);
        let request = Request {
            jsonrpc: JsonRpc,
            id,
            method: M::SPEC.name.to_owned(),
            params: serde_json::to_value(params).map_err(|error| error.to_string())?,
            request_id: (M::SPEC.kind != MethodKind::Query)
                .then(|| format!("desktop-{connection_id}-{id}").into()),
        };
        let (answer, answered) = oneshot::channel();
        connection.shell().waiting.insert(id, answer);
        let sent = Self::write(&connection, &request);
        let outcome = match sent {
            Ok(()) => timeout(SHELL_TIMEOUT, answered).await,
            Err(error) => {
                connection.shell().waiting.remove(&id);
                return Err(error);
            }
        };
        match outcome {
            Ok(Ok(Outcome::Result(value))) => {
                serde_json::from_value(value).map_err(|error| error.to_string())
            }
            Ok(Ok(Outcome::Error(error))) => Err(error.message),
            Ok(Err(_)) => Err("Kết nối đã đóng.".to_string()),
            Err(_) => {
                connection.shell().waiting.remove(&id);
                Err("Host không trả lời.".to_string())
            }
        }
    }

    /// Gives the shell the events of these topics from now on.
    pub async fn subscribe(&self, connection_id: u64, topics: &[&str]) -> Result<(), String> {
        let connection = self.connection(connection_id)?;
        for topic in topics {
            connection.shell().topics.insert((*topic).to_owned(), 0);
        }
        let topics = topics
            .iter()
            .map(|topic| TopicRequest {
                topic: (*topic).to_owned(),
                since: None,
            })
            .collect();
        self.request::<EventSubscribe>(connection_id, &EventSubscribeParams { topics })
            .await
            .map(|_| ())
    }

    fn connection(&self, connection_id: u64) -> Result<Arc<Connection>, String> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&connection_id)
            .cloned()
            .ok_or_else(|| "Kết nối không tồn tại.".to_string())
    }

    fn write(connection: &Connection, message: &impl Serialize) -> Result<(), String> {
        if connection.closing.load(Ordering::Acquire) || connection.finished.load(Ordering::Acquire)
        {
            return Err("Kết nối đã đóng.".to_string());
        }
        let body = serde_json::to_vec(message)
            .map_err(|error| format!("Không mã hoá được thông điệp: {error}"))?;
        if body.is_empty() || body.len() > MAX_FRAME_BYTES {
            return Err("Thông điệp vượt quá giới hạn khung.".to_string());
        }
        connection
            .tx
            .send(body)
            .map_err(|_| "Kết nối đã đóng.".to_string())
    }

    /// Closes one connection: sends `system.shutdown`, waits a bounded time
    /// for the host to exit, then stops the process this bridge started.
    pub async fn close(&self, connection_id: u64) {
        let connection = self
            .connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&connection_id);
        if let Some(connection) = connection {
            connection.begin_shutdown();
            connection.finish_shutdown(self.shutdown_deadline).await;
        }
    }

    /// Stops every connection opened by the WebView with this label, e.g. the
    /// old page of a window that reloaded.
    pub async fn close_label(&self, label: &str) {
        let connections: Vec<Arc<Connection>> = {
            let mut map = self
                .connections
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let ids: Vec<u64> = map
                .iter()
                .filter(|(_, connection)| connection.label == label)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter().filter_map(|id| map.remove(&id)).collect()
        };
        self.stop_all(connections).await;
    }

    /// Stops every connection when the app exits. Shutdown frames go out to
    /// all hosts first, then each gets until one shared deadline to exit.
    pub async fn shutdown_all(&self) {
        let connections: Vec<Arc<Connection>> = {
            let mut map = self
                .connections
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            map.drain().map(|(_, connection)| connection).collect()
        };
        self.stop_all(connections).await;
    }

    async fn stop_all(&self, connections: Vec<Arc<Connection>>) {
        for connection in &connections {
            connection.begin_shutdown();
        }
        let deadline = Instant::now() + self.shutdown_deadline;
        for connection in &connections {
            let remaining = deadline.saturating_duration_since(Instant::now());
            connection.finish_shutdown(remaining).await;
        }
    }
}
