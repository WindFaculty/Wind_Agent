//! Repetition guard thuần (M4 P2.5, A2 §3.6): phát hiện vòng lặp gọi tool
//! giống hệt hoặc lặp theo chu kỳ ngắn, không có trạng thái phiên. Vòng lặp
//! ở `loop_.rs` sẽ nối guard này vào (P4.3); module này chỉ quyết định
//! allow/warn/block trên `(tool, canonical args)`.
//!
//! Mặc định warn ở 3 lần giống hệt liên tiếp, block ở 5; chu kỳ period 2-3
//! lặp ít nhất 4 lần trong 12 fingerprint gần nhất cũng block. `run_probe`
//! và `run_tests` chỉ warn, không bao giờ block (chạy lại kiểm chứng là hợp
//! lệ); `submit` không được miễn. `todo_write` cũng không được miễn: gửi lại
//! đúng danh sách cũ không đổi gì (smoke run VM thật 2026-12-16: 14+ lần
//! liên tiếp cùng một danh sách, không bao giờ bị chặn).

use std::collections::VecDeque;

use serde_json::Value;

/// Env đặt ngưỡng block (M4 CT-10); `0` tắt guard.
pub const REPEAT_LIMIT_ENV: &str = "WINDAGENT_TOOL_REPEAT_LIMIT";
/// Ngưỡng block mặc định khi env không đặt/không hợp lệ.
pub const DEFAULT_BLOCK_LIMIT: usize = 5;
/// Số fingerprint giữ lại cho phát hiện chu kỳ.
const HISTORY_WINDOW: usize = 12;
/// Số lần lặp tối thiểu của một chu kỳ period 2-3 để block.
const CYCLE_MIN_REPEATS: usize = 4;

/// Tool chỉ bị warn, không block (overlap decision M4).
pub const WARN_ONLY_TOOLS: &[&str] = &["run_probe", "run_tests"];

#[must_use]
pub fn is_warn_only(tool: &str) -> bool {
    WARN_ONLY_TOOLS.contains(&tool)
}

/// Đọc ngưỡng block từ env: không đặt/không parse được -> mặc định 5.
#[must_use]
pub fn repeat_limit_from_env() -> usize {
    parse_repeat_limit(std::env::var(REPEAT_LIMIT_ENV).ok().as_deref())
}

#[must_use]
pub fn parse_repeat_limit(value: Option<&str>) -> usize {
    value
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_BLOCK_LIMIT)
}

/// JSON chuẩn hoá để fingerprint: khóa đối tượng sắp xếp đệ quy, các phần
/// tử mảng giữ nguyên thứ tự.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(left, _)| *left);
            let parts: Vec<String> = entries
                .iter()
                .map(|(key, item)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        canonical_json(item)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Fingerprint của một lời gọi: `tool:canonical-args`.
#[must_use]
pub fn fingerprint(tool: &str, args: &Value) -> String {
    format!("{tool}:{}", canonical_json(args))
}

/// Quyết định của guard cho một lời gọi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatDecision {
    Allow,
    /// Chạy lời gọi, kèm một Note nhắc model (đúng lúc chạm ngưỡng warn).
    Warn {
        tool: String,
        count: usize,
    },
    /// Không chạy lời gọi. `cycle` là tên tool của chu kỳ khi block vì chu
    /// kỳ, `None` khi block vì gọi giống hệt liên tiếp.
    Block {
        tool: String,
        count: usize,
        cycle: Option<Vec<String>>,
    },
}

impl RepeatDecision {
    #[must_use]
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }

    #[must_use]
    pub fn is_block(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    /// Text host gửi model: Note khi warn, lỗi khi block.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Allow => String::new(),
            Self::Warn { tool, count } => format!(
                "You have called `{tool}` with identical arguments {count} times. \
                 The previous result is unchanged; change the arguments or the tool."
            ),
            Self::Block {
                tool: _,
                cycle: Some(cycle),
                ..
            } => format!(
                "Repetition cycle detected: {}. Change approach now - do not repeat this cycle; \
                 the previous calls already returned their results.",
                cycle.join(" -> ")
            ),
            Self::Block { tool, .. } if tool == "todo_write" => {
                "Repetition limit reached for todo_write: you sent the identical list again \
                 and it was not applied. Every problem named in the last todo_write result \
                 still stands - fix those rows (e.g. add the `probe`/`expected` fields it asks for) \
                 or continue with another tool."
                    .to_string()
            }
            Self::Block { tool, .. } => format!(
                "Repetition limit reached for {tool} with identical arguments. \
                 Change the arguments or the tool - the previous call already returned its result."
            ),
        }
    }
}

/// Guard theo lượt: đếm fingerprint giống hệt liên tiếp và phát hiện chu kỳ
/// trong cửa sổ gần nhất. Reset khi fingerprint khác, khi một edit thành
/// công ([`RepeatGuard::reset`], loop gọi sau edit), và sau mỗi lần block.
#[derive(Debug, Clone)]
pub struct RepeatGuard {
    block_limit: usize,
    last_fingerprint: Option<String>,
    consecutive: usize,
    history: VecDeque<String>,
}

impl Default for RepeatGuard {
    fn default() -> Self {
        Self::new(DEFAULT_BLOCK_LIMIT)
    }
}

impl RepeatGuard {
    #[must_use]
    pub fn new(block_limit: usize) -> Self {
        Self {
            block_limit,
            last_fingerprint: None,
            consecutive: 0,
            history: VecDeque::new(),
        }
    }

    /// Guard với ngưỡng đọc từ [`REPEAT_LIMIT_ENV`] lúc dựng.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(repeat_limit_from_env())
    }

    #[must_use]
    pub fn block_limit(&self) -> usize {
        self.block_limit
    }

    /// Ngưỡng warn: `block_limit - 2`, tối thiểu 1 (mặc định 5 -> warn 3).
    #[must_use]
    pub fn warn_threshold(&self) -> usize {
        self.block_limit.saturating_sub(2).max(1)
    }

    #[must_use]
    pub fn disabled(&self) -> bool {
        self.block_limit == 0
    }

    /// Xoá đếm liên tiếp và lịch sử chu kỳ. Loop gọi sau một edit thành công
    /// để việc sửa mở đường mới (A2 §3.6 reset-on-edit).
    pub fn reset(&mut self) {
        self.last_fingerprint = None;
        self.consecutive = 0;
        self.history.clear();
    }

    /// Ghi nhận một lời gọi sắp chạy và quyết định của guard.
    pub fn observe(&mut self, tool: &str, args: &Value) -> RepeatDecision {
        if self.disabled() {
            return RepeatDecision::Allow;
        }
        let current = fingerprint(tool, args);
        if self.last_fingerprint.as_deref() == Some(current.as_str()) {
            self.consecutive += 1;
        } else {
            self.consecutive = 1;
            self.last_fingerprint = Some(current.clone());
        }
        self.history.push_back(current);
        while self.history.len() > HISTORY_WINDOW {
            self.history.pop_front();
        }
        let count = self.consecutive;
        let warn_only = is_warn_only(tool);

        if count >= self.block_limit {
            if warn_only {
                // Warn-only tool: cảnh báo đúng một lần ở ngưỡng block thay
                // vì chặn, rồi chạy tiếp (gọi lại kiểm chứng là hợp lệ).
                return if count == self.block_limit {
                    RepeatDecision::Warn {
                        tool: tool.to_string(),
                        count,
                    }
                } else {
                    RepeatDecision::Allow
                };
            }
            self.reset();
            return RepeatDecision::Block {
                tool: tool.to_string(),
                count,
                cycle: None,
            };
        }

        if let Some(cycle) = self.detect_cycle() {
            if warn_only {
                // Reset lịch sử để cảnh báo chu kỳ không lặp mỗi bước.
                self.reset();
                return RepeatDecision::Warn {
                    tool: tool.to_string(),
                    count,
                };
            }
            self.reset();
            return RepeatDecision::Block {
                tool: tool.to_string(),
                count,
                cycle: Some(cycle),
            };
        }

        if count == self.warn_threshold() {
            return RepeatDecision::Warn {
                tool: tool.to_string(),
                count,
            };
        }
        RepeatDecision::Allow
    }

    /// Chu kỳ ở cuối lịch sử: period 2-3 lặp ít nhất
    /// [`CYCLE_MIN_REPEATS`] lần. Trả tên tool của một vòng chu kỳ.
    fn detect_cycle(&self) -> Option<Vec<String>> {
        let window: Vec<&String> = self.history.iter().collect();
        for period in 2..=3usize {
            let needed = period * CYCLE_MIN_REPEATS;
            if window.len() < needed {
                continue;
            }
            let suffix = &window[window.len() - needed..];
            let pattern = &suffix[..period];
            // pattern tự không suy biến thành chu kỳ nhỏ hơn còn period
            // này cũng là bội số: chấp nhận cả hai, message vẫn đúng.
            if suffix
                .iter()
                .zip(pattern.iter().cycle())
                .all(|(now, expected)| now == expected)
            {
                return Some(
                    pattern
                        .iter()
                        .filter_map(|fp| fp.split(':').next().map(str::to_string))
                        .collect(),
                );
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn repeat_guard_fingerprint_is_canonical() {
        let left = json!({"b": 1, "a": {"d": [1, 2], "c": true}});
        let right = json!({"a": {"c": true, "d": [1, 2]}, "b": 1});
        assert_eq!(
            fingerprint("read_file", &left),
            fingerprint("read_file", &right)
        );
        assert_eq!(
            fingerprint("read_file", &left),
            r#"read_file:{"a":{"c":true,"d":[1,2]},"b":1}"#
        );
        // Tool khác hoặc giá trị khác là fingerprint khác; thứ tự mảng
        // trong args là dữ liệu, không chuẩn hoá.
        assert_ne!(fingerprint("read_file", &left), fingerprint("grep", &left));
        assert_ne!(
            fingerprint("read_file", &json!({"path": "a", "paths": [1, 2]})),
            fingerprint("read_file", &json!({"path": "a", "paths": [2, 1]}))
        );
    }

    #[test]
    fn repeat_guard_cycle_detection() {
        let mut guard = RepeatGuard::new(5);
        let a = ("read_file", json!({"path": "a.rs"}));
        let b = ("grep", json!({"pattern": "x"}));
        let mut decisions = Vec::new();
        for _ in 0..4 {
            decisions.push(guard.observe(a.0, &a.1));
            decisions.push(guard.observe(b.0, &b.1));
        }
        // ABAB...: 7 lần đầu chạy (chu kỳ cần 4 vòng = 8 fingerprint),
        // lần thứ 8 bị block và nêu tên chu kỳ.
        assert!(decisions[..7].iter().all(|d| d.is_allow()), "{decisions:?}");
        let blocked = &decisions[7];
        assert!(blocked.is_block(), "{blocked:?}");
        assert!(
            blocked.message().contains("read_file -> grep"),
            "{}",
            blocked.message()
        );
        // Sau block guard reset: cùng lời gọi bắt đầu đếm lại từ đầu.
        assert!(guard.observe(a.0, &a.1).is_allow());
    }

    #[test]
    fn identical_calls_warn_at_3_and_block_at_5() {
        let mut guard = RepeatGuard::new(5);
        let args = json!({"path": "a.rs"});
        let seen: Vec<RepeatDecision> = (0..5).map(|_| guard.observe("read_file", &args)).collect();
        assert!(seen[0].is_allow() && seen[1].is_allow(), "{seen:?}");
        assert_eq!(
            seen[2],
            RepeatDecision::Warn {
                tool: "read_file".to_string(),
                count: 3
            }
        );
        assert!(seen[3].is_allow(), "warn chỉ ở đúng ngưỡng: {seen:?}");
        assert!(seen[4].is_block(), "{seen:?}");
        assert!(
            seen[4]
                .message()
                .contains("Repetition limit reached for read_file"),
            "{}",
            seen[4].message()
        );
        // Block xong reset: gọi lại cùng args được chạy.
        assert!(guard.observe("read_file", &args).is_allow());
    }

    #[test]
    fn edit_reset_and_different_call_restart_the_streak() {
        let mut guard = RepeatGuard::new(5);
        let args = json!({"path": "a.rs"});
        for _ in 0..3 {
            guard.observe("read_file", &args);
        }
        guard.reset(); // loop gọi sau edit thành công
        assert!(guard.observe("read_file", &args).is_allow());

        // Fingerprint khác mở streak mới dù chưa reset.
        guard.observe("read_file", &args);
        guard.observe("read_file", &args);
        assert!(guard.observe("grep", &json!({"pattern": "y"})).is_allow());
        assert!(guard.observe("read_file", &args).is_allow());
        assert!(guard.observe("read_file", &args).is_allow());
    }

    #[test]
    fn identical_todo_write_blocks_with_its_own_message() {
        let mut guard = RepeatGuard::new(5);
        let args = json!({"items": [{"id": "R1", "kind": "spec", "text": "x"}]});
        let seen: Vec<RepeatDecision> =
            (0..5).map(|_| guard.observe("todo_write", &args)).collect();
        assert!(matches!(seen[2], RepeatDecision::Warn { .. }), "{seen:?}");
        assert!(seen[4].is_block(), "{seen:?}");
        let message = seen[4].message();
        assert!(message.contains("todo_write"), "{message}");
        assert!(message.contains("`probe`/`expected`"), "{message}");
        // A changed list is a new streak and runs.
        let changed = json!({"items": [{"id": "R1", "kind": "spec", "text": "y"}]});
        assert!(guard.observe("todo_write", &changed).is_allow());
    }

    #[test]
    fn warn_only_tools_never_block_and_zero_disables() {
        for tool in WARN_ONLY_TOOLS {
            let mut guard = RepeatGuard::new(5);
            let args = json!({"path": "a.rs", "command": "cargo test"});
            let decisions: Vec<RepeatDecision> =
                (0..7).map(|_| guard.observe(tool, &args)).collect();
            assert!(
                decisions.iter().all(|d| !d.is_block()),
                "{tool} không được block: {decisions:?}"
            );
            assert!(
                decisions
                    .iter()
                    .any(|d| matches!(d, RepeatDecision::Warn { .. })),
                "{tool} phải warn: {decisions:?}"
            );
        }

        let mut off = RepeatGuard::new(0);
        for _ in 0..6 {
            assert!(
                off.observe("read_file", &json!({"path": "a.rs"}))
                    .is_allow()
            );
        }
        assert_eq!(parse_repeat_limit(None), 5);
        assert_eq!(parse_repeat_limit(Some("0")), 0);
        assert_eq!(parse_repeat_limit(Some("3")), 3);
        assert_eq!(parse_repeat_limit(Some("bogus")), 5);
    }
}
