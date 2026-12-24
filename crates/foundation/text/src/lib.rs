//! Small work on text that goes to a model or comes back from one.

mod base64;

pub use base64::{decode_base64, encode_base64};
use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of a content.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Rough size of a text in tokens, `ceil(utf8_bytes / 3.5)`.
#[must_use]
pub fn estimate_tokens(bytes: u64) -> u64 {
    bytes.saturating_mul(2).saturating_add(6) / 7
}

/// Truncates to at most `max` characters (Unicode scalar values) with an
/// ellipsis marker when clipped.
#[must_use]
pub fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Truncates text in the middle keeping `head_percent` of the limit at the
/// start and the rest at the end, with an explicit omission marker.
#[must_use]
pub fn truncate_middle(text: &str, limit: usize, head_percent: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let total_chars = text.chars().count();
    if total_chars <= limit {
        return (text.to_string(), false);
    }
    let head_chars = limit.saturating_mul(head_percent.clamp(1, 99)) / 100;
    let tail_chars = limit.saturating_sub(head_chars);
    let omitted = total_chars.saturating_sub(head_chars + tail_chars);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total_chars.saturating_sub(tail_chars))
        .collect();
    (
        format!("{head}\n[... {omitted} characters omitted ...]\n{tail}"),
        true,
    )
}

/// The first `limit` bytes, cut on a character boundary, and whether anything
/// was cut.
#[must_use]
pub fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Extracts the first JSON array from a model reply: prefers fenced code
/// blocks (```` ```json ```` / ```` ``` ````) and falls back to scanning for a
/// balanced top-level array, respecting strings and escapes. Tolerant of text
/// around the block; returns `None` when no valid array exists.
#[must_use]
pub fn extract_json_array(text: &str) -> Option<Vec<serde_json::Value>> {
    let mut candidates: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let end = after.find("```")?;
        let block = &after[..end];
        let trimmed = block.trim_start();
        let body = trimmed
            .strip_prefix("json")
            .or_else(|| trimmed.strip_prefix("JSON"))
            .unwrap_or(trimmed)
            .trim();
        candidates.push(body.to_string());
        rest = &after[end + 3..];
    }
    candidates.push(text.to_string());
    for candidate in candidates {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate.trim())
            && let serde_json::Value::Array(items) = value
        {
            return Some(items);
        }
    }
    // Scan for a balanced top-level array inside free text.
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'[' {
            let mut depth = 0i32;
            let mut in_string = false;
            let mut escaped = false;
            let mut end = None;
            for (offset, &byte) in bytes[index..].iter().enumerate() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        in_string = false;
                    }
                    continue;
                }
                match byte {
                    b'"' => in_string = true,
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(index + offset + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = end
                && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text[index..end])
                && let serde_json::Value::Array(items) = value
            {
                return Some(items);
            }
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_middle_keeps_head_and_tail_with_marker() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        let (short, truncated) = truncate_middle(text, 100, 65);
        assert!(!truncated);
        assert_eq!(short, text);
        let (long, truncated) = truncate_middle(text, 10, 65);
        assert!(truncated);
        assert!(long.contains("characters omitted"));
        assert!(long.starts_with("abcde"));
        assert!(long.ends_with("wxyz"));
    }

    #[test]
    fn truncate_middle_is_char_boundary_safe_for_unicode() {
        let text = "Tiếng Việt có dấu — rất dài để cắt giữa an toàn";
        let (long, truncated) = truncate_middle(text, 16, 50);
        assert!(truncated);
        assert!(long.contains("characters omitted"));
    }

    #[test]
    fn extract_json_array_prefers_fences_and_scans_free_text() {
        assert_eq!(
            extract_json_array("note\n```json\n[{\"a\":1}]\n```").map(|items| items.len()),
            Some(1)
        );
        assert_eq!(
            extract_json_array("prefix [1, 2] suffix").map(|items| items.len()),
            Some(2)
        );
        assert!(extract_json_array("no array here").is_none());
        assert!(extract_json_array("```json\n{\"not\":\"array\"}\n```").is_none());
        assert_eq!(extract_json_array("[]").map(|items| items.len()), Some(0));
    }

    #[test]
    fn clip_chars_respects_char_boundaries() {
        assert_eq!(clip_chars("abc", 5), "abc");
        assert_eq!(clip_chars("abcdef", 4), "abc…");
        assert_eq!(clip_chars("ngắn gọn", 4), "ngắ…");
    }
}
