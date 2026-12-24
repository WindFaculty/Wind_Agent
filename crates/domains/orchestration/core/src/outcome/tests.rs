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
