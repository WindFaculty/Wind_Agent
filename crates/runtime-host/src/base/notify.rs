//! Notifications of the host: frames for a v3 client, or events for API v4.

use crate::work::orchestration::WorkerLogNotice;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde::Serialize;
use serde_json::json;
use tokio::{
    io::AsyncWrite,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use windagent_protocol::{
    JSON_RPC,
    v3::{
        ASSISTANT_UPDATE, AssistantUpdate, AssistantUpdateNotification, BROWSER_UPDATE,
        BrowserUpdate, CallId, HOST_UPDATE, HostUpdate, HostUpdateNotification, LSP_STATUS,
        LspStatusNotification, MCP_STATUS, McpStatusNotification, ORCH_UPDATE,
        OrchUpdateNotification, RUNS_CHANGED, RunsChangedNotification, SCHEDULES_CHANGED,
        SESSION_UPDATE, SKILLS_CHANGED, SafeU64, SchedulesChangedNotification,
        SessionUpdateNotification, SkillsChangedNotification, WORKSPACE_UPDATE,
        WorkspaceUpdateNotification, write_frame,
    },
};

/// Bounded queue between request/notification producers and the one task that
/// owns stdout. Producers await when the queue is full (GAP-10).
pub(crate) const WRITER_QUEUE_CAPACITY: usize = 1024;

enum WriterMessage {
    Frame(Vec<u8>),
    Flush(oneshot::Sender<()>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameSendError {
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

    pub(crate) fn set_max_frame_bytes(&self, limit: usize) {
        self.max_frame_bytes.store(limit, Ordering::Release);
    }

    pub(crate) fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes.load(Ordering::Acquire)
    }

    /// Enqueue one already-serialised payload without truncation.
    pub(crate) async fn send(&self, payload: Vec<u8>) -> Result<(), FrameSendError> {
        if payload.is_empty() || payload.len() > self.max_frame_bytes() {
            return Err(FrameSendError::TooLarge);
        }
        self.tx
            .send(WriterMessage::Frame(payload))
            .await
            .map_err(|_| FrameSendError::Closed)
    }

    /// Barrier: returns once every frame queued before this call is written.
    pub(crate) async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(WriterMessage::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }
}

/// Severity of a notice meant for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostNoticeLevel {
    Info,
    Warning,
    Error,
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
    WorkerLog(WorkerLogNotice),
    /// The approvals of background work changed.
    Approvals,
    /// A host incident the user should know about.
    Notice {
        level: HostNoticeLevel,
        message: String,
    },
    /// Not from the host: tells the sender that everything before it is read.
    Barrier(Arc<tokio::sync::Notify>),
}

#[derive(Clone)]
pub(crate) enum Output {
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
    pub(crate) fn new(output: Output) -> Self {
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

    pub fn notify_notice(&self, level: HostNoticeLevel, message: impl Into<String>) {
        if let Output::Events(events) = &self.output {
            let _ = events.send(HostEvent::Notice {
                level,
                message: message.into(),
            });
        }
    }

    /// Hands a new worker log line to API v4; a v3 client reads the durable
    /// log through its RPCs instead.
    pub fn notify_worker_log(&self, notice: WorkerLogNotice) {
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
