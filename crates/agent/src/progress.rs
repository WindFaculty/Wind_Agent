//! Phát hiện bước không tiến triển trong một lượt (CT5): N bước liền
//! không có sửa thành công hoặc lời gọi tool mới thì nhắc lập lại kế
//! hoạch, lần thứ hai thì leo thang.

use std::collections::HashSet;

use sha2::{Digest, Sha256};

/// Tool sửa chỉ được tính là tiến triển khi kết quả thành công
/// (`is_error == false`).
#[must_use]
pub fn is_successful_edit_tool(tool: &str, is_error: bool) -> bool {
    !is_error && matches!(tool, "edit" | "apply_patch" | "write_file")
}

/// Bộ đếm không tiến triển của một lượt. Gọi [`Self::observe_batch`] sau
/// mỗi đợt tool; trả text Note khi chạm ngưỡng (tối đa hai lần trong lượt).
#[derive(Debug)]
pub struct NoProgressDetector {
    /// Băm cố định 16 byte mỗi fingerprint để không giữ args gốc (kể cả args
    /// memory chưa redact) suốt lượt.
    seen: HashSet<[u8; 16]>,
    streak: usize,
    triggers: u8,
    steps: usize,
}

impl NoProgressDetector {
    #[must_use]
    pub fn new(steps: u64) -> Self {
        Self {
            seen: HashSet::new(),
            streak: 0,
            triggers: 0,
            // 0/1 vô nghĩa với phát hiện không tiến triển: kẹp về tối thiểu 2.
            steps: usize::try_from(steps.max(2)).unwrap_or(usize::MAX),
        }
    }

    /// Ghi nhận một đợt tool. Mọi fingerprint mới (kể cả lời gọi lỗi) hoặc
    /// một kết quả sửa thành công là tiến triển và reset streak; ngược lại
    /// tăng streak và có thể trả về text Note để loop ghi qua `complete_item`.
    pub fn observe_batch(
        &mut self,
        fingerprints: impl IntoIterator<Item = String>,
        edit_succeeded: bool,
    ) -> Option<String> {
        let mut new_evidence = false;
        for fingerprint in fingerprints {
            let digest = Sha256::digest(fingerprint.as_bytes());
            let mut key = [0u8; 16];
            key.copy_from_slice(&digest[..16]);
            if self.seen.insert(key) {
                new_evidence = true;
            }
        }
        if edit_succeeded || new_evidence {
            self.streak = 0;
            self.triggers = 0;
            return None;
        }
        self.streak = self.streak.saturating_add(1);
        if self.streak < self.steps || self.triggers >= 2 {
            return None;
        }
        self.streak = 0;
        let trigger = self.triggers;
        self.triggers = self.triggers.saturating_add(1);
        Some(match trigger {
            0 => format!(
                "[no-progress] {} consecutive steps added no edit and no new tool evidence. \
                 Re-plan now: state the current hypothesis and next probe, change approach or \
                 tool, or escalate blockers with request_review/submit.",
                self.steps
            ),
            _ => format!(
                "[no-progress escalation] Still no progress after {} steps. Stop repeating \
                 the same calls; summarise blockers and evidence, then escalate or submit \
                 what is done.",
                self.steps.saturating_mul(2)
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::repeat_guard::fingerprint;

    fn fp(tool: &str, args: serde_json::Value) -> String {
        fingerprint(tool, &args)
    }

    #[test]
    fn successful_edit_tools_only_count_when_not_error() {
        for tool in ["edit", "apply_patch", "write_file"] {
            assert!(is_successful_edit_tool(tool, false), "{tool}");
            assert!(!is_successful_edit_tool(tool, true), "{tool}");
        }
        assert!(!is_successful_edit_tool("read_file", false));
        assert!(!is_successful_edit_tool("run_command", false));
    }

    #[test]
    fn repeated_identical_call_is_not_progress_and_changed_args_are_new_evidence() {
        let mut detector = NoProgressDetector::new(2);
        let first = fp("read_file", json!({"path": "a.rs", "start_line": 1}));
        assert_eq!(detector.observe_batch([first.clone()], false), None);
        // Cùng tool + args canonical (khác thứ tự khóa) là lời gọi lặp.
        let same = fp("read_file", json!({"start_line": 1, "path": "a.rs"}));
        assert_eq!(same, first);
        assert_eq!(detector.observe_batch([same], false), None);
        // Đổi args là bằng chứng mới, streak reset.
        let changed = fp("read_file", json!({"path": "b.rs"}));
        assert_eq!(detector.observe_batch([changed.clone()], false), None);
        assert_eq!(detector.observe_batch([changed.clone()], false), None);
        let note = detector
            .observe_batch([changed], false)
            .expect("lặp đủ 2 bước phải trigger");
        assert!(note.contains("[no-progress] 2 consecutive steps"), "{note}");
    }

    #[test]
    fn successful_edit_resets_streak_and_error_edit_does_not() {
        let read = fp("read_file", json!({"path": "a.rs"}));
        let mut detector = NoProgressDetector::new(2);
        assert_eq!(detector.observe_batch([read.clone()], false), None);
        assert_eq!(detector.observe_batch([read.clone()], false), None);
        // Edit thành công xen vào reset streak dù fingerprint tool lặp.
        assert_eq!(detector.observe_batch([read.clone()], true), None);
        assert_eq!(detector.observe_batch([read.clone()], false), None);
        let note = detector
            .observe_batch([read.clone()], false)
            .expect("sau reset phải lặp lại đủ 2 bước mới trigger");
        assert!(note.contains("[no-progress] 2 consecutive steps"), "{note}");

        // Edit lỗi không phải tiến triển: cùng fingerprint cũ vẫn tăng streak.
        let mut failed_edit = NoProgressDetector::new(2);
        let edit = fp(
            "edit",
            json!({"path": "a.rs", "old_string": "x", "new_string": "y"}),
        );
        assert_eq!(failed_edit.observe_batch([edit.clone()], false), None);
        assert_eq!(failed_edit.observe_batch([edit.clone()], false), None);
        assert!(
            failed_edit
                .observe_batch([edit], false)
                .is_some_and(|text| text.contains("[no-progress]"))
        );
    }

    #[test]
    fn triggers_replan_then_escalation_then_stops() {
        let mut detector = NoProgressDetector::new(3);
        let read = fp("read_file", json!({"path": "a.rs"}));
        assert_eq!(detector.observe_batch([read.clone()], false), None);
        for _ in 0..2 {
            assert_eq!(detector.observe_batch([read.clone()], false), None);
        }
        let first = detector
            .observe_batch([read.clone()], false)
            .expect("trigger lần 1");
        assert!(
            first.contains("[no-progress] 3 consecutive steps"),
            "{first}"
        );
        for _ in 0..2 {
            assert_eq!(detector.observe_batch([read.clone()], false), None);
        }
        let second = detector
            .observe_batch([read.clone()], false)
            .expect("trigger lần 2");
        assert!(
            second.contains("[no-progress escalation] Still no progress after 6 steps"),
            "{second}"
        );
        for _ in 0..10 {
            assert_eq!(detector.observe_batch([read.clone()], false), None);
        }
    }
}
