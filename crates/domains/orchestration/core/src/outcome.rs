//! How a worker report reads to the owner: the words after the task title in
//! the coordinator's conversation and in the user notification.

use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchMessageKind, OrchOutcome, OrchWorkerState,
};

/// Summary of a dispatch whose task went to another worker.
pub const REASSIGN_SUMMARY: &str = "Giao lại cho worker khác";

/// How a worker's attempt ended, read from the durable dispatch row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerEnding {
    Succeeded,
    Failed,
    Timeout,
    Stopped,
    Reassigned,
    Abandoned,
    Uncertain,
}

impl WorkerEnding {
    pub fn from_dispatch(dispatch: &OrchDispatch) -> Self {
        match dispatch.worker.state {
            OrchWorkerState::Succeeded => Self::Succeeded,
            OrchWorkerState::Stopped if dispatch.summary.as_deref() == Some(REASSIGN_SUMMARY) => {
                Self::Reassigned
            }
            OrchWorkerState::Stopped => Self::Stopped,
            OrchWorkerState::Abandoned => Self::Abandoned,
            OrchWorkerState::StartUnknown | OrchWorkerState::StopUnknown => Self::Uncertain,
            _ if dispatch.outcome == Some(OrchOutcome::Succeeded)
                || dispatch.state == OrchDispatchState::Completed =>
            {
                Self::Succeeded
            }
            _ if dispatch
                .summary
                .as_deref()
                .is_some_and(|summary| summary.starts_with("timeout:")) =>
            {
                Self::Timeout
            }
            _ => Self::Failed,
        }
    }

    /// Fallback when the dispatch row is gone: the mail's own `outcome:` line.
    pub fn from_body(body: &str) -> Self {
        let mut lines = body.lines();
        let outcome = lines.next().unwrap_or_default();
        if outcome.trim() == "outcome: succeeded" {
            return Self::Succeeded;
        }
        if outcome.trim() == "outcome: failed"
            && lines
                .next()
                .is_some_and(|summary| summary.starts_with("timeout:"))
        {
            return Self::Timeout;
        }
        Self::Failed
    }

    /// Words after the task title in a conversation activity.
    pub fn activity_word(self) -> &'static str {
        match self {
            Self::Succeeded => "đã xong",
            Self::Failed => "bị lỗi",
            Self::Timeout => "quá thời gian",
            Self::Stopped => "đã dừng",
            Self::Reassigned => "đã giao lại cho worker khác",
            Self::Abandoned => "đã bị bỏ",
            Self::Uncertain => "không rõ kết quả",
        }
    }

    pub fn ok(self) -> bool {
        matches!(self, Self::Succeeded)
    }

    /// Words in the notification title, after `Worker`.
    pub fn notification_word(self) -> &'static str {
        match self {
            Self::Succeeded => "đã xong",
            Self::Failed | Self::Timeout => "bị lỗi",
            Self::Stopped | Self::Reassigned => "đã dừng",
            Self::Abandoned => "đã bỏ",
            Self::Uncertain => "không rõ kết quả",
        }
    }

    pub fn is_error(self) -> bool {
        matches!(self, Self::Failed | Self::Timeout)
    }
}

/// Words and success flag of a mail shown as an activity in the coordinator's
/// conversation. The flag is false only when something went wrong; a worker that
/// waits for an answer or an approval has not failed.
pub fn message_activity(
    dispatch: Option<&OrchDispatch>,
    kind: OrchMessageKind,
    body: &str,
) -> (&'static str, bool) {
    match kind {
        OrchMessageKind::WorkerDone => {
            let ending = dispatch.map_or_else(
                || WorkerEnding::from_body(body),
                WorkerEnding::from_dispatch,
            );
            (ending.activity_word(), ending.ok())
        }
        OrchMessageKind::Question => ("đang hỏi", true),
        OrchMessageKind::Approval => ("đang chờ duyệt", true),
        OrchMessageKind::Escalation => ("gặp lỗi", false),
        OrchMessageKind::Stuck => ("đang kẹt", false),
        OrchMessageKind::Status => ("có tin mới", true),
        OrchMessageKind::Gate => ("cần bạn quyết", true),
        OrchMessageKind::Answer => ("đã trả lời", true),
    }
}

#[cfg(test)]
mod tests;
