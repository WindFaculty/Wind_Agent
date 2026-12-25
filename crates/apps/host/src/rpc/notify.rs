//! Writes to a v3 client: one task owns the output, and the events of the host
//! become notifications.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;
use serde_json::json;
use tokio::{
    io::AsyncWrite,
    sync::{Mutex, mpsc, oneshot},
    task::JoinHandle,
};
use windagent_assistant_api::AssistantUpdate;
use windagent_code_api::LspStatusNotification;
use windagent_desktop_api::BrowserUpdate;
use windagent_events::{AnyEvent, Listener};
use windagent_extension_api::{McpStatusNotification, SkillsChangedNotification};
use windagent_gateway_api::{CatalogChanged, CredentialChanged, OllamaPull, UsageRecorded};
use windagent_orchestration_api::OrchUpdateNotification;
use windagent_protocol::{
    JSON_RPC,
    v3::{
        APPROVALS_CHANGED, ASSISTANT_UPDATE, AssistantUpdateNotification, BROWSER_UPDATE,
        HOST_UPDATE, HostUpdate, HostUpdateNotification, LSP_STATUS, MCP_STATUS, ORCH_UPDATE,
        RUNS_CHANGED, SCHEDULES_CHANGED, SESSION_UPDATE, SKILLS_CHANGED, WORKSPACE_UPDATE,
        write_frame,
    },
};
use windagent_run_api::{ApprovalsChangedNotification, RunsChangedNotification};
use windagent_schedule_api::SchedulesChangedNotification;
use windagent_session_api::SessionUpdateNotification;
use windagent_types::SafeU64;
use windagent_workspace_api::WorkspaceUpdateNotification;

use crate::base::events::{IndexRebuild, RecoveryProgress};
use crate::look_around::LookAroundChanged;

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

/// Tells a v3 client what happens. The scopes `host` and `assistant` are
/// numbered here; sessions and workspaces bring the number of their own log.
pub(crate) struct Notifications {
    sender: FrameSender,
    host_seq: Mutex<u64>,
    assistant_seq: Mutex<u64>,
}

impl Notifications {
    pub(crate) fn new(sender: FrameSender) -> Self {
        Self {
            sender,
            host_seq: Mutex::default(),
            assistant_seq: Mutex::default(),
        }
    }

    async fn notify(&self, event: &AnyEvent) {
        if let Some(update) = host_update(event) {
            // Held until the frame is queued, so clients see 1, 2, 3…
            let mut seq = self.host_seq.lock().await;
            *seq += 1;
            let notification = HostUpdateNotification {
                seq: SafeU64::saturating(*seq),
                update,
            };
            self.send(HOST_UPDATE, &notification).await;
        } else if let Some(update) = event.get::<AssistantUpdate>() {
            let mut seq = self.assistant_seq.lock().await;
            *seq += 1;
            let notification = AssistantUpdateNotification {
                seq: SafeU64::saturating(*seq),
                update: update.clone(),
            };
            self.send(ASSISTANT_UPDATE, &notification).await;
        } else if let Some(params) = event.get::<SessionUpdateNotification>() {
            self.send(SESSION_UPDATE, params).await;
        } else if let Some(params) = event.get::<WorkspaceUpdateNotification>() {
            self.send(WORKSPACE_UPDATE, params).await;
        } else if let Some(params) = event.get::<BrowserUpdate>() {
            self.send(BROWSER_UPDATE, params).await;
        } else if let Some(params) = event.get::<McpStatusNotification>() {
            self.send(MCP_STATUS, params).await;
        } else if let Some(params) = event.get::<LspStatusNotification>() {
            self.send(LSP_STATUS, params).await;
        } else if let Some(params) = event.get::<SkillsChangedNotification>() {
            self.send(SKILLS_CHANGED, params).await;
        } else if let Some(params) = event.get::<SchedulesChangedNotification>() {
            self.send(SCHEDULES_CHANGED, params).await;
        } else if let Some(params) = event.get::<RunsChangedNotification>() {
            self.send(RUNS_CHANGED, params).await;
        } else if let Some(params) = event.get::<ApprovalsChangedNotification>() {
            self.send(APPROVALS_CHANGED, params).await;
        } else if let Some(params) = event.get::<OrchUpdateNotification>() {
            self.send(ORCH_UPDATE, params).await;
        }
    }

    async fn send<T: Serialize>(&self, method: &str, params: &T) {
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
        if let Err(error) = self.sender.send(bytes).await {
            // Nothing is dropped silently; log the failure without payload contents.
            eprintln!("windagent-runtime-host: {method} notification not queued ({error:?})");
        }
    }
}

impl Listener for Notifications {
    fn hear(&self, event: AnyEvent) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.notify(&event).await })
    }
}

/// The events that v3 clients get in one `host/update` stream.
fn host_update(event: &AnyEvent) -> Option<HostUpdate> {
    if event.get::<CatalogChanged>().is_some() {
        Some(HostUpdate::CatalogChanged)
    } else if let Some(changed) = event.get::<CredentialChanged>() {
        Some(HostUpdate::CredentialChanged {
            provider_id: changed.provider_id.clone(),
            has_key: changed.has_key,
        })
    } else if let Some(recorded) = event.get::<UsageRecorded>() {
        Some(HostUpdate::UsageRecorded {
            call_id: recorded.call_id.clone(),
        })
    } else if let Some(pull) = event.get::<OllamaPull>() {
        Some(HostUpdate::OllamaPull {
            model: pull.model.clone(),
            completed: SafeU64::saturating(pull.completed),
            total: SafeU64::saturating(pull.total),
            status: pull.status.clone(),
        })
    } else if let Some(progress) = event.get::<RecoveryProgress>() {
        Some(HostUpdate::RecoveryProgress {
            phase: progress.phase.clone(),
            done: SafeU64::saturating(progress.done),
            total: SafeU64::saturating(progress.total),
        })
    } else if let Some(rebuild) = event.get::<IndexRebuild>() {
        Some(HostUpdate::IndexRebuild {
            state: if rebuild.ready { "ready" } else { "running" }.to_owned(),
            progress: SafeU64::saturating(rebuild.percent),
        })
    } else {
        event
            .get::<LookAroundChanged>()
            .map(|changed| HostUpdate::LookAroundChanged {
                report_id: changed.report_id.clone(),
            })
    }
}
