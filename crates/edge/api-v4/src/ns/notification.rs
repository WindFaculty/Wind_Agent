//! What happened while the user looked elsewhere, and where to go for it.

use windagent_api_macros::dto;

use crate::value::{
    ApprovalId, Cursor, JobId, NotificationId, OrchestrationRunId, ProviderId, RunId, SafeU64,
    SessionId, VmId, Watermark, WorkerId, WorkspaceId,
};

crate::methods! {
    group A;
    /// Lists notifications, newest first.
    query "notification.list" NotificationList(NotificationListParams) -> NotificationListResult, v3 [];
    /// Marks notifications as read.
    command "notification.read" NotificationRead(NotificationReadParams) -> NotificationReadResult, v3 [];
}

crate::topics! {
    /// New notifications, and changes to those already sent.
    single "notification" NotificationTopic => NotificationEvent;
}

#[dto]
pub enum NotificationLevel {
    Info,
    Success,
    Warning,
    Error,
    /// Work is stopped until the user answers.
    ActionNeeded,
}

/// What to open when the notification is clicked.
#[dto]
pub enum NotificationTarget {
    Approval {
        approval_id: ApprovalId,
        session_id: Option<SessionId>,
    },
    Session {
        session_id: SessionId,
    },
    Worker {
        orchestration_run_id: OrchestrationRunId,
        worker_id: WorkerId,
    },
    Provider {
        provider_id: ProviderId,
    },
    Machine {
        vm_id: VmId,
    },
    File {
        workspace_id: WorkspaceId,
        path: String,
    },
    /// Result of a scheduled or triggered run.
    Run {
        run_id: RunId,
    },
    Job {
        job_id: JobId,
    },
}

#[dto]
pub struct Notification {
    pub notification_id: NotificationId,
    pub level: NotificationLevel,
    /// In Vietnamese.
    pub title: String,
    /// In Vietnamese.
    pub body: Option<String>,
    pub workspace_id: Option<WorkspaceId>,
    pub target: Option<NotificationTarget>,
    pub created_ms: SafeU64,
    pub read: bool,
    /// The cause is gone, such as an approval that was answered.
    pub resolved: bool,
}

#[dto]
pub struct NotificationListParams {
    pub only_unread: Option<bool>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct NotificationListResult {
    pub items: Vec<Notification>,
    pub unread_count: u32,
    pub next_cursor: Option<Cursor>,
    pub watermark: Watermark,
}

#[dto]
pub struct NotificationReadParams {
    /// Every notification when omitted.
    pub notification_ids: Option<Vec<NotificationId>>,
}

#[dto]
pub struct NotificationReadResult {
    pub unread_count: u32,
}

#[dto(tag = "type", content = "data")]
pub enum NotificationEvent {
    #[serde(rename = "notification.added")]
    Added(Notification),
    /// Read or resolved.
    #[serde(rename = "notification.updated")]
    Updated(Notification),
}
