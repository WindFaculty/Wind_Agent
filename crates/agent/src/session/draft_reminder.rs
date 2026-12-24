//! FW9: nhắc worker viết mã ghi bản nháp khi đã dùng một phần ngân sách mà
//! workspace chưa có tệp nào mới. Nhắc tối đa hai lần, ở khoảng 1/3 và 2/3.
//!
//! Host bật bằng [`Session::watch_for_draft`]; phiên khác không đổi hành vi.

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime};

use windagent_session_api::SessionMode;
use windagent_types::TurnId;

use crate::error::SessionError;
use crate::item::Item;

/// Tool sửa tệp gốc. Lệnh shell ghi tệp được nhận ra qua mtime.
const EDIT_TOOLS: [&str; 3] = ["edit", "write_file", "apply_patch"];
/// Sau lần này không nhắc nữa.
const LAST_LEVEL: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub(crate) struct DraftWatch {
    /// Tệp sửa sau mốc này là do worker ghi.
    since: SystemTime,
    deadline: Instant,
    budget: Duration,
    sent: u8,
}

/// Mức nhắc theo phần ngân sách đã dùng nhiều nhất (thời gian hoặc lượt gọi).
fn level(used: &[(u64, u64)]) -> u8 {
    let reached = |thirds: u64| {
        used.iter()
            .any(|&(done, limit)| limit > 0 && done.saturating_mul(3) >= limit * thirds)
    };
    if reached(2) { 2 } else { u8::from(reached(1)) }
}

fn message(level: u8, left: Duration, calls_left: Option<u64>) -> String {
    let calls = calls_left.map_or(String::new(), |calls| format!(" and {calls} model calls"));
    let urgency = if level == LAST_LEVEL {
        "Write it now, before anything else."
    } else {
        "If this task needs a file and you have one approach, write it now, then test and improve."
    };
    format!(
        "[host] About {} min{calls} left and no file written in the workspace yet. {urgency}",
        left.as_secs().div_ceil(60)
    )
}

use super::Session;

impl Session {
    /// Bật lời nhắc cho một worker có hạn chót `deadline` trong ngân sách
    /// `budget`, tính từ bây giờ.
    pub fn watch_for_draft(&self, deadline: Instant, budget: Duration) {
        if let Ok(mut slot) = self.draft_watch.lock() {
            *slot = Some(DraftWatch {
                since: SystemTime::now(),
                deadline,
                budget,
                sent: 0,
            });
        }
    }

    /// Gọi trước mỗi lần gọi model; `step` là số bước sắp chạy của lượt.
    pub(crate) async fn remind_draft(
        &self,
        turn_id: &TurnId,
        step: usize,
    ) -> Result<(), SessionError> {
        let Some(watch) = self.draft_watch.lock().ok().and_then(|slot| *slot) else {
            return Ok(());
        };
        if watch.sent >= LAST_LEVEL
            || matches!(self.mode(), Ok(SessionMode::Plan | SessionMode::Spec))
        {
            return Ok(());
        }
        let left = watch.deadline.saturating_duration_since(Instant::now());
        let calls = self.background_options().map(|options| {
            let done = options
                .usage
                .calls
                .load(std::sync::atomic::Ordering::SeqCst);
            (done, options.step_limit as u64)
        });
        let due = level(&[
            (
                watch.budget.saturating_sub(left).as_secs(),
                watch.budget.as_secs(),
            ),
            calls.unwrap_or_default(),
            (step.saturating_sub(1) as u64, self.max_steps() as u64),
        ]);
        if due <= watch.sent {
            return Ok(());
        }
        let written = self.wrote_a_file(watch.since)?;
        if let Ok(mut slot) = self.draft_watch.lock()
            && let Some(slot) = slot.as_mut()
        {
            slot.sent = if written { LAST_LEVEL } else { due };
        }
        if !written {
            let calls_left = calls.map(|(done, limit)| limit.saturating_sub(done));
            self.persist_continue_nudge(turn_id, message(due, left, calls_left))
                .await?;
        }
        Ok(())
    }

    /// Đã có tệp ngoài `.windagent` được ghi: qua tool sửa tệp, hoặc (lệnh
    /// shell) tệp không bị ignore có mtime sau `since`.
    fn wrote_a_file(&self, since: SystemTime) -> Result<bool, SessionError> {
        let items = self.items()?;
        let edited: HashSet<_> = items
            .iter()
            .filter_map(|(_, item)| match item {
                Item::ToolResult {
                    tool,
                    tool_call_id,
                    is_error: false,
                    ..
                } if EDIT_TOOLS.contains(&tool.as_str()) => Some(tool_call_id),
                _ => None,
            })
            .collect();
        let by_tool = items.iter().any(|(_, item)| match item {
            Item::AssistantMessage { tool_calls, .. } => tool_calls.iter().any(|call| {
                edited.contains(&call.tool_call_id) && !call.arguments.contains(".windagent")
            }),
            _ => false,
        });
        if by_tool {
            return Ok(true);
        }
        let workspace = self.workspace();
        let Ok(files) = windagent_workspace::search::glob(workspace, "**/*") else {
            return Ok(false);
        };
        Ok(files.iter().any(|file| {
            // Bytecode do chạy thử sinh ra, không phải bản nháp.
            !file.contains("__pycache__")
                && std::fs::metadata(workspace.root().join(file))
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|modified| modified > since)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_budget_used_the_most() {
        assert_eq!(level(&[(0, 900), (0, 30)]), 0);
        assert_eq!(level(&[(299, 900), (9, 30)]), 0);
        assert_eq!(level(&[(300, 900), (0, 30)]), 1);
        assert_eq!(level(&[(0, 900), (10, 30)]), 1);
        assert_eq!(level(&[(100, 900), (20, 30)]), 2);
        // Không có trần thì bỏ qua.
        assert_eq!(level(&[(5, 0)]), 0);
    }

    #[test]
    fn the_message_names_what_is_left() {
        let first = message(1, Duration::from_secs(590), Some(20));
        assert!(
            first.contains("About 10 min and 20 model calls left"),
            "{first}"
        );
        assert!(first.contains("If this task needs a file"), "{first}");
        let last = message(2, Duration::from_secs(60), None);
        assert!(last.contains("About 1 min left"), "{last}");
        assert!(last.contains("Write it now"), "{last}");
    }
}
