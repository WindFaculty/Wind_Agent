//! Pure submit-gate decisions shared by session, loop and submit tool.

use windagent_protocol::v3::SessionMode;

/// Env buộc một nudge submit khi model trả lời text trần (M4 CT-10; vòng
/// lặp đọc trường này ở P4.3).
pub const SUBMIT_REQUIRED_ENV: &str = "WINDAGENT_SUBMIT_REQUIRED";

/// Submit có bị buộc (nudge một lần khi trả lời text trần) không: env tường
/// minh thắng, không đặt thì chỉ Autonomous. P4.3 nối quyết định này vào
/// vòng lặp qua [`submit_nudge_due`].
#[must_use]
pub fn submit_required_for(mode: SessionMode, env: Option<&str>) -> bool {
    let default = mode == SessionMode::Autonomous;
    match env.map(|value| value.trim().to_ascii_lowercase()) {
        Some(value) if matches!(value.as_str(), "1" | "true" | "yes" | "on") => true,
        Some(value) if matches!(value.as_str(), "0" | "false" | "no" | "off") => false,
        _ => default,
    }
}

#[must_use]
pub fn submit_required(mode: SessionMode) -> bool {
    submit_required_for(mode, std::env::var(SUBMIT_REQUIRED_ENV).ok().as_deref())
}

/// Nudge text trần chỉ được gửi đúng một lần mỗi lượt.
#[must_use]
pub fn submit_nudge_due(required: bool, already_nudged: bool) -> bool {
    required && !already_nudged
}
