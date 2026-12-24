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

/// Số lời gọi `run_command` liên tiếp không cho thông tin mới thì nhắc.
const NO_NEWS_LIMIT: usize = 6;
const NO_NEWS_MAX_NOTES: u8 = 2;
const NO_NEWS_TEXT: &str = "[no-progress] Your last 6 commands told you nothing new: each printed only text already in the command or output you had already seen. Call the tool you actually meant to call, or report what is blocking you.";

/// Chuỗi lệnh không cho thông tin mới (vd. `echo go` lặp với chữ khác nhau,
/// lọt qua [`NoProgressDetector`] vì args khác). Chỉ nhắc, không chặn.
#[derive(Debug, Default)]
pub struct NoNewsStreak {
    /// Output đã thấy kể từ lần sửa tệp gần nhất.
    seen: HashSet<[u8; 16]>,
    streak: usize,
    notes: u8,
    /// Đã nhắc cho chuỗi đang chạy; chỉ nhắc tiếp sau khi chuỗi bị ngắt.
    noted: bool,
}

impl NoNewsStreak {
    /// Ghi nhận một lời gọi theo đúng thứ tự; `command` là lệnh của
    /// `run_command`, `result` là text kết quả.
    pub fn observe(
        &mut self,
        tool: &str,
        command: Option<&str>,
        result: &str,
        is_error: bool,
    ) -> Option<&'static str> {
        if is_successful_edit_tool(tool, is_error) {
            self.seen.clear();
            return self.interrupt();
        }
        let Some(command) = command.filter(|_| tool == "run_command") else {
            return self.interrupt();
        };
        let result = crate::loop_::untrusted::strip_untrusted(result);
        if is_error || !result.starts_with("exit code: 0") {
            return self.interrupt();
        }
        let body = result
            .split_once("--- output ---\n")
            .map_or("", |(_, body)| body)
            .trim();
        // Lệnh im lặng (mkdir, cp, sed -i) hoặc ghi tệp là việc thật và có
        // thể đổi output của lệnh sau.
        if body.is_empty() || redirects_to_file(command) {
            self.seen.clear();
            return self.interrupt();
        }
        let mut key = [0u8; 16];
        key.copy_from_slice(&Sha256::digest(body.as_bytes())[..16]);
        let repeated = !self.seen.insert(key);
        let echoed = body.lines().all(|line| command.contains(line.trim()));
        if !repeated && !echoed {
            return self.interrupt();
        }
        self.streak = self.streak.saturating_add(1);
        if self.streak < NO_NEWS_LIMIT || self.noted || self.notes >= NO_NEWS_MAX_NOTES {
            return None;
        }
        self.noted = true;
        self.notes += 1;
        Some(NO_NEWS_TEXT)
    }

    fn interrupt(&mut self) -> Option<&'static str> {
        self.streak = 0;
        self.noted = false;
        None
    }
}

/// Lệnh có `>`/`>>` ngoài dấu nháy vào một tệp thật (bỏ `2>&1`, `/dev/null`).
fn redirects_to_file(command: &str) -> bool {
    let mut quote = None;
    let mut chars = command.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(character),
            (None, '\\') => {
                chars.next();
            }
            (None, '>') => {
                let target = command[index + 1..]
                    .trim_start_matches(['>', '|'])
                    .trim_start();
                let discards = ["&", "/dev/null", "$null", "NUL", "nul"]
                    .iter()
                    .any(|sink| target.starts_with(sink));
                if !discards {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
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

#[cfg(test)]
mod no_news_tests {
    use super::*;

    fn run(streak: &mut NoNewsStreak, command: &str, output: &str) -> bool {
        let result = format!("exit code: 0; 0.1s; 3 byte\n--- output ---\n{output}");
        streak
            .observe("run_command", Some(command), &result, false)
            .is_some()
    }

    #[test]
    fn varied_echoes_get_one_note_per_chain_and_two_per_turn() {
        let mut streak = NoNewsStreak::default();
        let mut notes = Vec::new();
        for chain in 0..3 {
            for index in 0..12 {
                let word = format!("go {chain} {index}");
                if run(&mut streak, &format!("echo \"{word}\""), &word) {
                    notes.push((chain, index));
                }
            }
            streak.observe("read_file", None, "text", false);
        }
        assert_eq!(notes, vec![(0, 5), (1, 5)]);
    }

    #[test]
    fn silent_and_writing_commands_are_work() {
        let mut streak = NoNewsStreak::default();
        for index in 0..12 {
            assert!(!run(&mut streak, &format!("mkdir d{index}"), ""));
            assert!(!run(&mut streak, "echo x > f && echo x", "x"));
        }
        assert!(redirects_to_file("cat >> a.txt <<'EOF'"));
        assert!(!redirects_to_file("cargo test 2>&1"));
        assert!(!redirects_to_file("ls >/dev/null 2>/dev/null"));
        assert!(!redirects_to_file("python -c \"print(2 > 1)\""));
    }

    #[test]
    fn rerunning_tests_after_an_edit_or_bash_change_is_news() {
        let mut streak = NoNewsStreak::default();
        for index in 0..12 {
            assert!(!run(&mut streak, "cargo test", "2 passed"));
            if index % 2 == 0 {
                streak.observe("edit", None, "ok", false);
            } else {
                assert!(!run(&mut streak, "sed -i s/a/b/ src.rs", ""));
            }
        }
        // Không sửa gì: lần chạy thứ 2..7 cho đúng output cũ.
        let notes: Vec<bool> = (0..7)
            .map(|_| run(&mut streak, "cargo test", "2 passed"))
            .collect();
        assert_eq!(notes, [false, false, false, false, false, false, true]);
    }
}
