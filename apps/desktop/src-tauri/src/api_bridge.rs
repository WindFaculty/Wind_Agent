//! API v4 bridge: one host process per WebView connection. Frames are relayed
//! both ways without being parsed; each connection's host runs in its own Job
//! Object and is stopped within a deadline when the connection closes.
//!
//! The WebView side is a sink callback, so tests drive the bridge without
//! Tauri or a window.

use std::{
    collections::HashMap,
    io::ErrorKind,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    process::{ChildStdin, ChildStdout},
    sync::Mutex as AsyncMutex,
    task::JoinHandle,
    time::Instant,
};
use windagent_protocol::v3::{read_frame, write_frame};

use crate::sidecar::{ProcessControl, SidecarProcess, spawn_sidecar};

/// Largest frame accepted in either direction. Matches the API v4 host's
/// limit; the bridge relays frames without reading the negotiated value from
/// the handshake.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// How long the host may take to stop after `system.shutdown` before its Job
/// Object is closed.
pub const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(3);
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

/// Answer of `api_open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ApiOpenResult {
    pub connection_id: u64,
}

struct Connection {
    id: u64,
    label: String,
    sink: BridgeOutputSink,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    process: AsyncMutex<Option<ProcessControl>>,
    /// Close was requested, so the end of the host is not reported as lost.
    closing: AtomicBool,
    /// Nothing more is delivered to the WebView.
    finished: AtomicBool,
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
        self.abort_tasks();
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
        "method": "system.shutdown",
        "params": {},
        "request_id": format!("desktop-shutdown-{connection_id}"),
    }))
    .unwrap_or_default()
}

async fn run_reader(connection: Arc<Connection>, mut output: ChildStdout) {
    let reason = loop {
        match read_frame(&mut output, MAX_FRAME_BYTES).await {
            Ok(Some(body)) => {
                if connection.closing.load(Ordering::Acquire) {
                    continue;
                }
                let Ok(text) = String::from_utf8(body) else {
                    break "Host gửi một khung không đọc được.";
                };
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
    while let Some(frame) = receiver.recv().await {
        if write_frame(&mut input, &frame, MAX_FRAME_BYTES)
            .await
            .is_err()
        {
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
            connections: Mutex::new(HashMap::new()),
        }
    }

    /// Spawns a fresh host process for one WebView connection.
    pub async fn open(&self, label: &str, sink: BridgeOutputSink) -> Result<u64, String> {
        let spawned = spawn_sidecar(&self.executable, &self.launch_args)
            .map_err(|code| format!("Không khởi động được host: {code:?}"))?;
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
            tx,
            process: AsyncMutex::new(Some(process)),
            closing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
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
    pub fn send(&self, connection_id: u64, message: Value) -> Result<(), String> {
        let connection = {
            let connections = self
                .connections
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            connections.get(&connection_id).cloned()
        }
        .ok_or_else(|| "Kết nối không tồn tại.".to_string())?;
        if connection.closing.load(Ordering::Acquire) || connection.finished.load(Ordering::Acquire)
        {
            return Err("Kết nối đã đóng.".to_string());
        }
        let body = serde_json::to_vec(&message)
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
