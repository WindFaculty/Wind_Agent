//! Reads what a finished hook says and what that means for the event.

use serde::Deserialize;
use windagent_extension_api::HookOutcome;
use windagent_platform::supervisor::{ShortLivedOutput, ShortLivedStatus, SupervisorError};
use windagent_redaction::redact_secrets;

use super::hook::{HookEvent, NormalizedHook};

/// Maximum characters kept in a hook summary (DES-G5-003).
const HOOK_SUMMARY_MAX_CHARS: usize = 200;

/// Maximum bytes kept for combined `additionalContext` across hooks of one event
/// (matches the loop inline ceiling `INLINE_TOOL_LIMIT` = 16 KiB, DES-G5-110).
const HOOK_ADDITIONAL_CONTEXT_MAX_BYTES: usize = 16 * 1024;

/// What the hooks of one event decided together.
#[derive(Debug, Clone, Default)]
pub struct HookAnswer {
    pub blocked: Option<String>,
    pub additional_context: Option<String>,
    pub stop_reason: Option<String>,
}

/// What one hook did, before it is reported.
pub(super) struct Finished {
    pub outcome: HookOutcome,
    pub exit_code: Option<u64>,
    pub duration_ms: u64,
    pub summary: Option<String>,
    /// The hooks after this one do not run.
    pub last: bool,
}

#[derive(Debug, Default, Deserialize)]
struct HookStdoutPayload {
    #[serde(default)]
    decision: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(rename = "additionalContext", alias = "additional_context", default)]
    additional_context: Option<String>,
    #[serde(rename = "continue", default)]
    continue_run: Option<bool>,
    #[serde(rename = "stopReason", alias = "stop_reason", default)]
    stop_reason: Option<String>,
    #[serde(rename = "hookSpecificOutput", default)]
    hook_specific_output: Option<HookSpecificOutput>,
}

#[derive(Debug, Default, Deserialize)]
struct HookSpecificOutput {
    #[serde(rename = "additionalContext", alias = "additional_context", default)]
    additional_context: Option<String>,
}

impl HookAnswer {
    /// Adds the result of one hook to the answer.
    pub(super) fn take(
        &mut self,
        event: HookEvent,
        hook: &NormalizedHook,
        run: Result<ShortLivedOutput, SupervisorError>,
        timeout_secs: u64,
    ) -> Finished {
        let output = match run {
            Ok(output) => output,
            Err(error) => {
                let message = redact_secrets(&format!("Không chạy được hook: {error}")).0;
                return self.failed(event, hook, HookOutcome::Error, None, 0, message);
            }
        };
        let duration_ms = u64::try_from(output.duration.as_millis()).unwrap_or(u64::MAX);
        let stderr = output.stderr_tail.trim();
        match output.status {
            ShortLivedStatus::TimedOut => {
                let message = if stderr.is_empty() {
                    format!("Hook quá thời gian chờ ({timeout_secs}s).")
                } else {
                    format!("Hook quá thời gian chờ ({timeout_secs}s): {stderr}")
                };
                let message = redact_secrets(&message).0;
                self.failed(
                    event,
                    hook,
                    HookOutcome::Timeout,
                    None,
                    duration_ms,
                    message,
                )
            }
            ShortLivedStatus::Cancelled => Finished {
                outcome: HookOutcome::Error,
                exit_code: None,
                duration_ms,
                summary: Some("Hook bị hủy.".to_string()),
                last: true,
            },
            ShortLivedStatus::Exited { code: 2 } => {
                let reason = said(stderr, || "Hook đã chặn thao tác (exit 2).".to_string());
                self.refused(event, 2, duration_ms, reason)
            }
            ShortLivedStatus::Exited { code: 0 } => {
                self.succeeded(event, hook, output.stdout.trim(), duration_ms)
            }
            ShortLivedStatus::Exited { code } => {
                let reason = said(stderr, || format!("Hook thoát với mã lỗi {code}."));
                let exit_code = Some(u64::from(code as u32));
                self.failed(
                    event,
                    hook,
                    HookOutcome::Error,
                    exit_code,
                    duration_ms,
                    reason,
                )
            }
        }
    }

    /// The hook broke. It stops the action only when the user asked for that.
    fn failed(
        &mut self,
        event: HookEvent,
        hook: &NormalizedHook,
        outcome: HookOutcome,
        exit_code: Option<u64>,
        duration_ms: u64,
        message: String,
    ) -> Finished {
        let summary = redact_and_truncate_summary(&message);
        let last = hook.on_failure_block() && event.is_blockable();
        if last {
            self.blocked = Some(message);
        }
        Finished {
            outcome,
            exit_code,
            duration_ms,
            summary,
            last,
        }
    }

    /// The hook works and says no.
    fn refused(
        &mut self,
        event: HookEvent,
        exit_code: u64,
        duration_ms: u64,
        reason: String,
    ) -> Finished {
        let summary = redact_and_truncate_summary(&reason);
        if event.is_blockable() {
            self.blocked = Some(reason);
        } else if event == HookEvent::PostToolUse {
            self.add_context(&format!("[hook PostToolUse] {reason}"));
        }
        Finished {
            outcome: HookOutcome::Blocked,
            exit_code: Some(exit_code),
            duration_ms,
            summary,
            last: true,
        }
    }

    fn succeeded(
        &mut self,
        event: HookEvent,
        hook: &NormalizedHook,
        stdout: &str,
        duration_ms: u64,
    ) -> Finished {
        let ran = |summary, last| Finished {
            outcome: HookOutcome::Ran,
            exit_code: Some(0),
            duration_ms,
            summary,
            last,
        };
        if stdout.is_empty() {
            return ran(None, false);
        }
        let payload = match serde_json::from_str::<HookStdoutPayload>(stdout) {
            Ok(payload) => payload,
            Err(error) => {
                let message = redact_secrets(&format!(
                    "Hook thoát 0 nhưng stdout không phải JSON hợp lệ ({error}): {stdout}"
                ))
                .0;
                return self.failed(
                    event,
                    hook,
                    HookOutcome::Error,
                    Some(0),
                    duration_ms,
                    message,
                );
            }
        };
        let nested = payload
            .hook_specific_output
            .as_ref()
            .and_then(|output| output.additional_context.as_deref());
        for context in [payload.additional_context.as_deref(), nested]
            .into_iter()
            .flatten()
        {
            self.add_context(context);
        }

        let stops = payload.continue_run == Some(false);
        let blocks = payload
            .decision
            .as_deref()
            .is_some_and(|decision| decision.eq_ignore_ascii_case("block"));
        if blocks {
            let reason = payload
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("Hook đã chặn thao tác.");
            let reason = redact_secrets(reason).0;
            if stops {
                let stop = payload.stop_reason.as_deref().unwrap_or(&reason);
                self.stop_reason = Some(redact_secrets(stop).0);
            }
            return self.refused(event, 0, duration_ms, reason);
        }
        if stops {
            let stop = payload
                .stop_reason
                .as_deref()
                .or(payload.reason.as_deref())
                .unwrap_or("Hook yêu cầu dừng lượt.");
            let stop = redact_secrets(stop).0;
            let summary = redact_and_truncate_summary(&stop);
            self.stop_reason = Some(stop);
            return ran(summary, true);
        }
        ran(
            payload
                .reason
                .as_deref()
                .and_then(redact_and_truncate_summary),
            false,
        )
    }

    fn add_context(&mut self, extra: &str) {
        let mut combined = self.additional_context.take().unwrap_or_default();
        append_additional_context(&mut combined, extra);
        self.additional_context = Some(combined).filter(|text| !text.is_empty());
    }
}

/// What the hook wrote to stderr, or a sentence of ours when it wrote nothing.
fn said(stderr: &str, otherwise: impl FnOnce() -> String) -> String {
    let redacted = redact_secrets(stderr).0;
    match redacted.trim() {
        "" => otherwise(),
        text => text.to_string(),
    }
}

fn redact_and_truncate_summary(raw: &str) -> Option<String> {
    let (redacted, _) = redact_secrets(raw);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, HOOK_SUMMARY_MAX_CHARS))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

fn append_additional_context(target: &mut String, extra: &str) {
    let (clean, _) = redact_secrets(extra);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return;
    }
    if target.len() >= HOOK_ADDITIONAL_CONTEXT_MAX_BYTES {
        return;
    }
    if !target.is_empty() {
        target.push_str("\n\n");
    }
    let remaining = HOOK_ADDITIONAL_CONTEXT_MAX_BYTES.saturating_sub(target.len());
    if trimmed.len() <= remaining {
        target.push_str(trimmed);
    } else {
        let mut cut = remaining;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        target.push_str(&trimmed[..cut]);
    }
}
