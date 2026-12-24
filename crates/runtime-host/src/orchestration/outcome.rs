//! How a worker report reads to the owner: the words after the task title in
//! the coordinator's conversation and in the user notification.

use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchMessageKind, OrchOutcome, OrchWorkerState,
};

use super::control::REASSIGN_SUMMARY;

/// How a worker's attempt ended, read from the durable dispatch row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerEnding {
    Succeeded,
    Failed,
    Timeout,
    Stopped,
    Reassigned,
    Abandoned,
    Uncertain,
}

impl WorkerEnding {
    pub(crate) fn from_dispatch(dispatch: &OrchDispatch) -> Self {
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
    pub(crate) fn from_body(body: &str) -> Self {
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
    pub(crate) fn activity_word(self) -> &'static str {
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

    pub(crate) fn ok(self) -> bool {
        matches!(self, Self::Succeeded)
    }

    /// Words in the notification title, after `Worker`.
    pub(crate) fn notification_word(self) -> &'static str {
        match self {
            Self::Succeeded => "đã xong",
            Self::Failed | Self::Timeout => "bị lỗi",
            Self::Stopped | Self::Reassigned => "đã dừng",
            Self::Abandoned => "đã bỏ",
            Self::Uncertain => "không rõ kết quả",
        }
    }

    pub(crate) fn is_error(self) -> bool {
        matches!(self, Self::Failed | Self::Timeout)
    }
}

/// Words and success flag of a mail shown as an activity in the coordinator's
/// conversation. The flag is false only when something went wrong; a worker that
/// waits for an answer or an approval has not failed.
pub(crate) fn message_activity(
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
mod tests {
    use serde_json::json;

    use super::*;

    fn dispatch(
        worker: OrchWorkerState,
        state: OrchDispatchState,
        summary: Option<&str>,
    ) -> OrchDispatch {
        let mut value = json!({
            "id": "dsp_1",
            "run_id": "orc_1",
            "task_id": "tsk_1",
            "state": state,
            "worker": {
                "agent": "internal",
                "isolation": "shared",
                "state": worker,
            },
            "depth": 0,
            "files_modified": [],
            "created_ms": 1,
            "updated_ms": 2,
            "outcome": if matches!(state, OrchDispatchState::Completed) {
                "succeeded"
            } else {
                "failed"
            },
        });
        if let Some(text) = summary {
            value["summary"] = json!(text);
        }
        serde_json::from_value(value).expect("dispatch")
    }

    #[test]
    fn each_outcome_reads_plainly_and_failure_is_not_ok() {
        let done = dispatch(
            OrchWorkerState::Succeeded,
            OrchDispatchState::Completed,
            Some("Did it."),
        );
        let failed = dispatch(
            OrchWorkerState::Failed,
            OrchDispatchState::Failed,
            Some("database is down"),
        );
        let timeout = dispatch(
            OrchWorkerState::Failed,
            OrchDispatchState::Failed,
            Some("timeout: per-run timeout 30s exceeded"),
        );
        let stopped = dispatch(
            OrchWorkerState::Stopped,
            OrchDispatchState::Failed,
            Some("Đã dừng"),
        );
        let reassigned = dispatch(
            OrchWorkerState::Stopped,
            OrchDispatchState::Failed,
            Some(REASSIGN_SUMMARY),
        );
        let abandoned = dispatch(
            OrchWorkerState::Abandoned,
            OrchDispatchState::Failed,
            Some("worker abandoned (start_unknown)"),
        );
        let unknown = dispatch(
            OrchWorkerState::StopUnknown,
            OrchDispatchState::Dispatched,
            None,
        );
        for (row, word, ok) in [
            (&done, "đã xong", true),
            (&failed, "bị lỗi", false),
            (&timeout, "quá thời gian", false),
            (&stopped, "đã dừng", false),
            (&reassigned, "đã giao lại cho worker khác", false),
            (&abandoned, "đã bị bỏ", false),
            (&unknown, "không rõ kết quả", false),
        ] {
            let (action, status) = message_activity(Some(row), OrchMessageKind::WorkerDone, "");
            assert_eq!(action, word);
            assert_eq!(status, ok);
            assert_eq!(WorkerEnding::from_dispatch(row).activity_word(), word);
        }
    }

    #[test]
    fn mail_without_its_dispatch_row_falls_back_to_the_outcome_line() {
        assert_eq!(
            message_activity(
                None,
                OrchMessageKind::WorkerDone,
                "outcome: succeeded\nDone."
            ),
            ("đã xong", true)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::WorkerDone, "outcome: failed\nBoom."),
            ("bị lỗi", false)
        );
        assert_eq!(
            message_activity(
                None,
                OrchMessageKind::WorkerDone,
                "outcome: failed\ntimeout: per-run timeout 5s exceeded"
            ),
            ("quá thời gian", false)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::Approval, ""),
            ("đang chờ duyệt", true)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::Question, ""),
            ("đang hỏi", true)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::Gate, ""),
            ("cần bạn quyết", true)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::Stuck, ""),
            ("đang kẹt", false)
        );
        assert_eq!(
            message_activity(None, OrchMessageKind::Answer, ""),
            ("đã trả lời", true)
        );
    }
}
