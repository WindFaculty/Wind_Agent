//! What may be written: secrets are cut out before text reaches the disk or a
//! model, and every text has a size limit.

use windagent_memory_api::MemoryEntry;
use windagent_redaction::redact_secrets;
use windagent_text::estimate_tokens;

/// Per-file on-disk token cap for `MEMORY.md` (DES-G5-204).
pub const MAX_MEMORY_FILE_TOKENS: u64 = 2_500;
/// Evidence quote cap in characters (DES-G5-205).
pub const MAX_EVIDENCE_CHARS: usize = 500;

/// Filters memory entry text through the secret redactor (SEC-G5-006, DES-G5-011).
/// Returns `None` when empty or when nothing meaningful remains after redaction.
#[must_use]
pub fn filter_memory_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (clean, changed) = redact_secrets(trimmed);
    let clean_trimmed = clean.trim();
    if clean_trimmed.is_empty() {
        return None;
    }
    if changed {
        let residual = clean_trimmed.replace("[REDACTED]", "");
        if !residual.chars().any(char::is_alphanumeric) {
            return None;
        }
    }
    Some(clean_trimmed.to_string())
}

/// Filters evidence quote through the secret redactor (DES-G5-011, DES-G5-205):
/// drops evidence (`None`) when it contains any secret, otherwise caps at 500 chars.
#[must_use]
pub fn filter_memory_evidence(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (clean, changed) = redact_secrets(trimmed);
    if changed {
        return None;
    }
    Some(truncate_chars_plain(&clean, MAX_EVIDENCE_CHARS))
}

/// Redacts secrets from `MEMORY.md` content and enforces the 2,500-token per-file cap.
#[must_use]
pub fn filter_memory_markdown(raw: &str) -> String {
    let (clean, _) = redact_secrets(raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    truncate_to_tokens(trimmed, MAX_MEMORY_FILE_TOKENS)
}

/// Renders a deterministic `MEMORY.md` from `entries`, prioritizing most recently
/// updated entries and capping at [`MAX_MEMORY_FILE_TOKENS`].
#[must_use]
pub fn render_memory_markdown(entries: &[MemoryEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    // Only order references. Evidence and the rest of each record stay in
    // the store, even when a large history contributes just a few bullets.
    let mut ordered: Vec<_> = entries.iter().collect();
    ordered.sort_unstable_by(|a, b| {
        b.updated_ms
            .get()
            .cmp(&a.updated_ms.get())
            .then_with(|| b.id.cmp(&a.id))
    });
    let mut out = String::new();
    for entry in ordered {
        if let Some(clean) = filter_memory_text(&entry.text) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("- ");
            out.push_str(&clean.replace('\n', " "));
            // Include the first overflowing line so truncate_to_tokens can
            // choose a line boundary and mark the omitted suffix as before.
            if estimate_tokens(out.len() as u64) > MAX_MEMORY_FILE_TOKENS {
                break;
            }
        }
    }
    filter_memory_markdown(&out)
}

/// Truncates `text` so `estimate_tokens(result.len() as u64) <= max_tokens`.
#[must_use]
pub fn truncate_to_tokens(text: &str, max_tokens: u64) -> String {
    if max_tokens == 0 || text.is_empty() {
        return String::new();
    }
    if estimate_tokens(text.len() as u64) <= max_tokens {
        return text.to_string();
    }
    let max_bytes = usize::try_from(max_tokens.saturating_mul(7) / 2).unwrap_or(usize::MAX);
    if max_bytes == 0 {
        return String::new();
    }
    const ELLIPSIS: &str = "\n…";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(newline_idx) = text[..end].rfind('\n')
        && newline_idx >= budget / 2
    {
        end = newline_idx;
    }
    let body = text[..end].trim_end();
    let mut out = if body.is_empty() {
        let mut fallback_end = budget.min(text.len());
        while fallback_end > 0 && !text.is_char_boundary(fallback_end) {
            fallback_end -= 1;
        }
        text[..fallback_end].to_string()
    } else {
        format!("{body}{ELLIPSIS}")
    };
    while estimate_tokens(out.len() as u64) > max_tokens && !out.is_empty() {
        out.pop();
    }
    out
}

pub(crate) fn normalize_whitespace_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

pub(crate) fn normalize_memory_text(text: &str) -> String {
    normalize_whitespace_lower(text)
        .trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '-' | '!' | '?'))
        .to_string()
}

pub(crate) fn truncate_chars_plain(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_filter_drops_and_redacts_keys_and_clears_secret_evidence() {
        assert_eq!(filter_memory_text("sk-1234567890abcdef"), None);
        assert_eq!(filter_memory_text("ghp_1234567890abcdef"), None);
        assert_eq!(filter_memory_text("AKIAIOSFODNN7EXAMPLE"), None);

        let mixed = filter_memory_text("Use token sk-1234567890abcdef in dev").unwrap();
        assert!(!mixed.contains("sk-1234567890abcdef"));
        assert!(mixed.contains("[REDACTED]"));

        assert_eq!(
            filter_memory_evidence("my key is AKIAIOSFODNN7EXAMPLE"),
            None
        );
        assert!(filter_memory_evidence("Use 4-space indentation").is_some());
    }
}
