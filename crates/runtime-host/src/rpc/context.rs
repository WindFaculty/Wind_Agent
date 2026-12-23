//! Shared v3 connection state: the single-owner frame writer, per-scope
//! notifications and the host-wide shutdown token.

use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    io::AsyncWrite,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use windagent_protocol::{
    JSON_RPC, Profile,
    v3::{
        ASSISTANT_UPDATE, AssistantUpdate, AssistantUpdateNotification, BROWSER_UPDATE,
        BrowserUpdate, CallId, DEFAULT_MAX_FRAME_BYTES, ErrorCode, HOST_UPDATE, HostUpdate,
        HostUpdateNotification, IMPLICIT_CAPABILITY, LSP_STATUS, LspStatusNotification, MCP_STATUS,
        McpStatusNotification, ORCH_UPDATE, OrchUpdateNotification, RUNS_CHANGED, RpcError,
        RunsChangedNotification, SCHEDULES_CHANGED, SESSION_UPDATE, SKILLS_CHANGED, SafeU64,
        SchedulesChangedNotification, SessionUpdateNotification, SkillsChangedNotification,
        WORKSPACE_UPDATE, WorkspaceUpdateNotification, write_frame,
    },
};

use crate::{host::HostRuntime, state::HostState, win32::CancellationToken};

/// Bounded queue between request/notification producers and the one task that
/// owns stdout. Producers await when the queue is full (GAP-10).
pub(crate) const WRITER_QUEUE_CAPACITY: usize = 1024;

/// Maximum time shutdown hooks may take before the process exits anyway.
const SHUTDOWN_HOOKS_DEADLINE: Duration = Duration::from_secs(2);

pub(crate) type HandlerFuture =
    Pin<Box<dyn Future<Output = Result<Value, ErrorCode>> + Send + 'static>>;
pub(crate) type Handler = fn(Arc<HostContext>, Value) -> HandlerFuture;

/// Work a later phase wants done during `shutdown`, before the process exits.
pub type ShutdownHook =
    Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> + Send>;

enum WriterMessage {
    Frame(Vec<u8>),
    Flush(oneshot::Sender<()>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameSendError {
    TooLarge,
    Closed,
}

#[derive(Clone)]
pub(crate) struct FrameSender {
    tx: mpsc::Sender<WriterMessage>,
    max_frame_bytes: Arc<AtomicUsize>,
}

impl FrameSender {
    pub(crate) fn start<W>(mut output: W, max_frame_bytes: usize) -> (Self, JoinHandle<()>)
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel(WRITER_QUEUE_CAPACITY);
        let limit = Arc::new(AtomicUsize::new(max_frame_bytes));
        let writer_limit = Arc::clone(&limit);
        let handle = tokio::spawn(async move {
            while let Some(message) = rx.recv().await {
                match message {
                    WriterMessage::Frame(payload) => {
                        let max = writer_limit.load(Ordering::Acquire);
                        if let Err(error) = write_frame(&mut output, &payload, max).await {
                            eprintln!("windagent-runtime-host: rpc writer error: {error}");
                            break;
                        }
                    }
                    WriterMessage::Flush(ack) => {
                        if let Err(error) = tokio::io::AsyncWriteExt::flush(&mut output).await {
                            eprintln!("windagent-runtime-host: rpc writer flush error: {error}");
                        }
                        let _ = ack.send(());
                    }
                }
            }
        });
        (
            Self {
                tx,
                max_frame_bytes: limit,
            },
            handle,
        )
    }

    fn set_max_frame_bytes(&self, limit: usize) {
        self.max_frame_bytes.store(limit, Ordering::Release);
    }

    fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes.load(Ordering::Acquire)
    }

    /// Enqueue one already-serialised payload without truncation.
    async fn send(&self, payload: Vec<u8>) -> Result<(), FrameSendError> {
        if payload.is_empty() || payload.len() > self.max_frame_bytes() {
            return Err(FrameSendError::TooLarge);
        }
        self.tx
            .send(WriterMessage::Frame(payload))
            .await
            .map_err(|_| FrameSendError::Closed)
    }

    /// Barrier: returns once every frame queued before this call is written.
    async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(WriterMessage::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }
}

/// One notification, handed to API v4 instead of a v3 client.
#[derive(Debug, Clone)]
pub enum HostEvent {
    Host(HostUpdate),
    /// One failed attempt inside a call that is still being retried or failed over.
    UsageAttempt(CallId),
    Session(SessionUpdateNotification),
    Workspace(WorkspaceUpdateNotification),
    Browser(BrowserUpdate),
    Assistant(AssistantUpdate),
    Mcp(McpStatusNotification),
    Lsp(LspStatusNotification),
    Skills(SkillsChangedNotification),
    Schedules(SchedulesChangedNotification),
    Runs(RunsChangedNotification),
    Orchestration(OrchUpdateNotification),
    /// One new line of a worker's log (v4 only; v3 has no such notification).
    WorkerLog(crate::orchestration::worker_log::WorkerLogNotice),
    /// The approvals of background work changed.
    Approvals,
    /// Not from the host: tells the sender that everything before it is read.
    Barrier(Arc<tokio::sync::Notify>),
}

#[derive(Clone)]
enum Output {
    /// Encoded v3 notifications for the client.
    Frames(FrameSender),
    /// Never blocks: the reader calls handlers that notify in turn.
    Events(mpsc::UnboundedSender<HostEvent>),
}

/// Host-initiated notification streams. Each scope has its own monotonic `seq`;
/// the host scope owns the counter here, while session/workspace callers pass
/// the seq from their event log.
#[derive(Clone)]
pub struct Notifier {
    output: Output,
    host_seq: Arc<AtomicU64>,
    host_order: Arc<tokio::sync::Mutex<()>>,
    assistant_seq: Arc<AtomicU64>,
}

impl Notifier {
    fn new(output: Output) -> Self {
        Self {
            output,
            host_seq: Arc::new(AtomicU64::new(0)),
            host_order: Arc::new(tokio::sync::Mutex::new(())),
            assistant_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn notify_host(&self, update: HostUpdate) {
        let sender = match &self.output {
            Output::Events(events) => {
                let _ = events.send(HostEvent::Host(update));
                return;
            }
            Output::Frames(sender) => sender,
        };
        // Serialise seq allocation with the enqueue so observers see 1,2,3…
        let _order = self.host_order.lock().await;
        let seq = self.host_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let notification = HostUpdateNotification {
            seq: SafeU64::saturating(seq),
            update,
        };
        send_frame(sender, HOST_UPDATE, notification).await;
    }

    /// `UsageRecorded` for a call that is not finished yet: v3 clients still
    /// get the update, v4 receives it as an attempt so it can wait for the
    /// final record of the call.
    pub async fn notify_host_usage(&self, update: HostUpdate, is_final: bool) {
        if !is_final && let Output::Events(events) = &self.output {
            if let HostUpdate::UsageRecorded { call_id } = &update {
                let _ = events.send(HostEvent::UsageAttempt(call_id.clone()));
            }
            return;
        }
        self.notify_host(update).await;
    }

    pub async fn notify_session(&self, notification: SessionUpdateNotification) {
        self.send(SESSION_UPDATE, notification, HostEvent::Session)
            .await;
    }

    pub async fn notify_workspace(&self, notification: WorkspaceUpdateNotification) {
        self.send(WORKSPACE_UPDATE, notification, HostEvent::Workspace)
            .await;
    }

    pub async fn notify_browser(&self, update: BrowserUpdate) {
        self.send(BROWSER_UPDATE, update, HostEvent::Browser).await;
    }

    pub async fn notify_assistant(&self, update: AssistantUpdate) {
        let sender = match &self.output {
            Output::Events(events) => {
                let _ = events.send(HostEvent::Assistant(update));
                return;
            }
            Output::Frames(sender) => sender,
        };
        let seq = self.assistant_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let notification = AssistantUpdateNotification {
            seq: SafeU64::saturating(seq),
            update,
        };
        send_frame(sender, ASSISTANT_UPDATE, notification).await;
    }

    #[allow(dead_code)] // consumed by later M3a phases.
    pub async fn notify_mcp_status(&self, status: McpStatusNotification) {
        self.send(MCP_STATUS, status, HostEvent::Mcp).await;
    }

    pub async fn notify_lsp_status(&self, status: LspStatusNotification) {
        self.send(LSP_STATUS, status, HostEvent::Lsp).await;
    }

    #[allow(dead_code)] // consumed by later M3a phases.
    pub async fn notify_skills_changed(&self, changed: SkillsChangedNotification) {
        self.send(SKILLS_CHANGED, changed, HostEvent::Skills).await;
    }

    pub async fn notify_schedules_changed(&self, changed: SchedulesChangedNotification) {
        self.send(SCHEDULES_CHANGED, changed, HostEvent::Schedules)
            .await;
    }

    pub async fn notify_runs_changed(&self, changed: RunsChangedNotification) {
        self.send(RUNS_CHANGED, changed, HostEvent::Runs).await;
    }

    pub async fn notify_orch_update(&self, notification: OrchUpdateNotification) {
        self.send(ORCH_UPDATE, notification, HostEvent::Orchestration)
            .await;
    }

    /// Hands a new worker log line to API v4; a v3 client reads the durable
    /// log through its RPCs instead.
    pub fn notify_worker_log(&self, notice: crate::orchestration::worker_log::WorkerLogNotice) {
        if let Output::Events(events) = &self.output {
            let _ = events.send(HostEvent::WorkerLog(notice));
        }
    }

    pub async fn notify_approvals_changed(&self, pending_count: u64) {
        self.send(
            windagent_protocol::v3::APPROVALS_CHANGED,
            windagent_protocol::v3::ApprovalsChangedNotification {
                pending_count: SafeU64::saturating(pending_count),
            },
            |_| HostEvent::Approvals,
        )
        .await;
    }

    async fn send<T: Serialize>(
        &self,
        method: &str,
        params: T,
        event: impl FnOnce(T) -> HostEvent,
    ) {
        match &self.output {
            Output::Events(events) => {
                let _ = events.send(event(params));
            }
            Output::Frames(sender) => send_frame(sender, method, params).await,
        }
    }
}

async fn send_frame<T: Serialize>(sender: &FrameSender, method: &str, params: T) {
    let notification = json!({
        "jsonrpc": JSON_RPC,
        "method": method,
        "params": params,
    });
    let bytes = match serde_json::to_vec(&notification) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("windagent-runtime-host: cannot encode {method} notification: {error}");
            return;
        }
    };
    if let Err(error) = sender.send(bytes).await {
        // Nothing is dropped silently; log the failure without payload contents.
        eprintln!("windagent-runtime-host: {method} notification not queued ({error:?})");
    }
}

#[derive(Default)]
struct ConnectionState {
    initialized: bool,
    capabilities: HashSet<String>,
}

pub struct HostContext {
    runtime: Arc<HostRuntime>,
    state: Arc<HostState>,
    sender: FrameSender,
    notifier: Notifier,
    state_lock: Mutex<ConnectionState>,
    available_capabilities: Vec<String>,
    shutdown: CancellationToken,
    shutdown_hooks: Mutex<Vec<ShutdownHook>>,
}

impl HostContext {
    pub(crate) fn new(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        sender: FrameSender,
        available_capabilities: Vec<String>,
    ) -> Self {
        let notifier = Notifier::new(Output::Frames(sender.clone()));
        Self::with_notifier(runtime, state, sender, available_capabilities, notifier)
    }

    /// Context for calling v3 handlers from API v4: notifications go to
    /// `events` and there is no client to write frames to.
    pub(crate) fn detached(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Self {
        let (sender, _) = FrameSender::start(tokio::io::sink(), usize::MAX);
        let notifier = Notifier::new(Output::Events(events));
        Self::with_notifier(runtime, state, sender, Vec::new(), notifier)
    }

    fn with_notifier(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        sender: FrameSender,
        available_capabilities: Vec<String>,
        notifier: Notifier,
    ) -> Self {
        state.attach_notifier(notifier.clone());
        Self {
            notifier,
            runtime,
            state,
            sender,
            state_lock: Mutex::new(ConnectionState::default()),
            available_capabilities,
            shutdown: CancellationToken::new(),
            shutdown_hooks: Mutex::new(Vec::new()),
        }
    }

    pub fn state(&self) -> &Arc<HostState> {
        &self.state
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn runtime(&self) -> &Arc<HostRuntime> {
        &self.runtime
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn add_shutdown_hook(&self, hook: ShutdownHook) {
        self.lock_hooks().push(hook);
    }

    pub(crate) fn is_initialized(&self) -> bool {
        self.lock_state().initialized
    }

    pub(crate) fn max_frame_bytes(&self) -> usize {
        self.sender.max_frame_bytes()
    }

    pub(crate) fn capability_allowed(&self, capability: &str) -> bool {
        capability == IMPLICIT_CAPABILITY || self.lock_state().capabilities.contains(capability)
    }

    /// Negotiate protocol v3. The DTO carries no requested frame size, so the
    /// documented 1 MiB default is always the result.
    pub(crate) fn negotiate(&self, requested: &[String]) -> Result<Vec<String>, ErrorCode> {
        let mut state = self.lock_state();
        if state.initialized {
            return Err(ErrorCode::InvalidParams);
        }
        let capabilities: Vec<String> = self
            .available_capabilities
            .iter()
            .filter(|capability| requested.iter().any(|item| item == *capability))
            .cloned()
            .collect();
        state.capabilities = capabilities.iter().cloned().collect();
        state.initialized = true;
        self.sender
            .set_max_frame_bytes(DEFAULT_MAX_FRAME_BYTES.get() as usize);
        Ok(capabilities)
    }

    pub fn profile(&self) -> Profile {
        self.runtime.engine.store().paths().profile
    }

    pub(crate) async fn begin_shutdown(&self) {
        self.shutdown.cancel();
        let hooks = std::mem::take(&mut *self.lock_hooks());
        let wait = async {
            for hook in hooks {
                hook().await;
            }
        };
        if tokio::time::timeout(SHUTDOWN_HOOKS_DEADLINE, wait)
            .await
            .is_err()
        {
            eprintln!("windagent-runtime-host: shutdown hooks exceeded 2 s");
        }
    }

    /// Installs the host-wide shutdown hook (cancel turns, flush logs and
    /// audit, checkpoint SQLite). Must be called once per connection.
    pub fn install_host_shutdown_hook(&self) {
        let state = Arc::clone(&self.state);
        self.add_shutdown_hook(Box::new(move || {
            Box::pin(async move { state.shutdown().await })
        }));
    }

    pub(crate) async fn send_result(&self, id: u64, result: Value) {
        let response = json!({ "jsonrpc": JSON_RPC, "id": id, "result": result });
        match serde_json::to_vec(&response) {
            Ok(bytes) => match self.sender.send(bytes).await {
                Ok(()) => {}
                Err(FrameSendError::TooLarge) => {
                    self.send_error(id, ErrorCode::FrameTooLarge).await;
                }
                Err(FrameSendError::Closed) => {
                    eprintln!("windagent-runtime-host: response {id} not queued (writer closed)");
                }
            },
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode response {id}: {error}");
                self.send_error(id, ErrorCode::Internal).await;
            }
        }
    }

    pub(crate) async fn send_error(&self, id: u64, code: ErrorCode) {
        self.send_rpc_error(id, RpcError::from_code(code)).await;
    }

    pub(crate) async fn send_rpc_error(&self, id: u64, error: RpcError) {
        let code_name = error.data.as_str();
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": error,
        });
        match serde_json::to_vec(&response) {
            Ok(bytes) => {
                if self.sender.send(bytes).await.is_err() {
                    eprintln!(
                        "windagent-runtime-host: {code_name} response {id} not queued (writer closed)"
                    );
                }
            }
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode {code_name} error {id}: {error}");
            }
        }
    }

    /// JSON-RPC standard method-not-found. It has no protocol v3 `ErrorCode`,
    /// so the error object deliberately omits `data`.
    pub(crate) async fn send_method_not_found(&self, id: u64) {
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": { "code": -32601, "message": "Method not found" },
        });
        match serde_json::to_vec(&response) {
            Ok(bytes) => {
                if self.sender.send(bytes).await.is_err() {
                    eprintln!(
                        "windagent-runtime-host: method-not-found response {id} not queued (writer closed)"
                    );
                }
            }
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode error {id}: {error}");
            }
        }
    }

    pub(crate) async fn send_invalid_request(&self, id: Option<u64>) {
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": { "code": -32600, "message": "Invalid Request" },
        });
        if let Ok(bytes) = serde_json::to_vec(&response) {
            let _ = self.sender.send(bytes).await;
        }
    }

    pub(crate) async fn flush(&self) {
        self.sender.flush().await;
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ConnectionState> {
        self.state_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_hooks(&self) -> std::sync::MutexGuard<'_, Vec<ShutdownHook>> {
        self.shutdown_hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
