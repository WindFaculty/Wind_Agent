//! Secret redaction for memory and lesson text (WP12).
//!
//! Learning must never persist a credential. Before any run output reaches a
//! lesson or a skill candidate it passes through [`SecretRedactor`], which is
//! deterministic and conservative: a known key prefix (`sk-live-…`, `ghp_…`,
//! `xoxb-…`, AWS/GCP/JWT shapes) is replaced whole, and a
//! `marker=value`/`marker: value` token (`token`, `password`, `api_key`,
//! `authorization`, `cookie`, …) keeps its marker but loses its value.

use serde::{Deserialize, Serialize};

/// The replacement marker for every redacted secret.
pub const REDACTED: &str = "[REDACTED]";

/// Known credential prefixes. Matching is case sensitive because these
/// prefixes are case sensitive in the wild.
const SECRET_PREFIXES: &[&str] = &[
    "sk-live-",
    "sk-test-",
    "sk-proj-",
    "sk-",
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "eyJ",
    "-----BEGIN",
];

/// Marker words that introduce a value which must not be persisted verbatim.
const SECRET_MARKERS: &[&str] = &[
    "token",
    "tokens",
    "secret",
    "secrets",
    "client_secret",
    "password",
    "passwd",
    "pwd",
    "authorization",
    "api_key",
    "apikey",
    "access_key",
    "secret_key",
    "private_key",
    "cookie",
    "session",
    "sessionid",
    "bearer",
    "credential",
    "credentials",
];

/// Result of one redaction pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redaction {
    /// The redacted text.
    pub text: String,
    /// Number of secret tokens that were replaced.
    pub redacted: usize,
    /// The distinct categories that were hit, sorted and deduplicated.
    pub categories: Vec<String>,
}

impl Redaction {
    /// A redaction that changed nothing.
    pub fn clean(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            redacted: 0,
            categories: Vec::new(),
        }
    }

    pub fn is_clean(&self) -> bool {
        self.redacted == 0
    }
}

/// Detects and redacts secret material in free text.
#[derive(Debug, Clone, Default)]
pub struct SecretRedactor {
    extra_prefixes: Vec<String>,
}

impl SecretRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a project-specific credential prefix (e.g. `wind_live_`).
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.extra_prefixes.push(prefix.into());
        self
    }

    /// Redact every secret-shaped token, preserving whitespace and punctuation.
    pub fn redact(&self, text: &str) -> Redaction {
        let mut output = String::with_capacity(text.len());
        let mut redacted = 0usize;
        let mut categories: Vec<String> = Vec::new();
        let mut pending_marker = false;
        let mut cursor = 0usize;

        for (start, token) in token_spans(text) {
            output.push_str(&text[cursor..start]);
            cursor = start + token.len();

            let (lead_end, core_end) = split_wrapping(token);
            let lead = &token[..lead_end];
            let core = &token[lead_end..core_end];
            let tail = &token[core_end..];

            if core.is_empty() {
                output.push_str(token);
                continue;
            }

            if pending_marker {
                output.push_str(lead);
                output.push_str(REDACTED);
                output.push_str(tail);
                redacted += 1;
                categories.push("marker-value".to_string());
                pending_marker = false;
                continue;
            }

            if let Some(separator) = assignment_separator(core) {
                let key = normalize(core[..separator].trim());
                let value = &core[separator + 1..];
                if is_marker(&key) || self.looks_secret(value) {
                    output.push_str(lead);
                    output.push_str(&core[..=separator]);
                    output.push_str(REDACTED);
                    output.push_str(tail);
                    redacted += 1;
                    categories.push(if is_marker(&key) {
                        "marker-assignment".to_string()
                    } else {
                        "prefix-assignment".to_string()
                    });
                    continue;
                }
            }

            let normalized = normalize(core);
            if is_marker(&normalized) {
                // A bare marker ("Authorization:") redacts the following token.
                pending_marker = true;
                output.push_str(token);
                continue;
            }

            if let Some(category) = self.secret_prefix(core) {
                output.push_str(lead);
                output.push_str(REDACTED);
                output.push_str(tail);
                redacted += 1;
                categories.push(category);
                continue;
            }

            output.push_str(token);
        }

        output.push_str(&text[cursor..]);
        categories.sort();
        categories.dedup();

        Redaction {
            text: output,
            redacted,
            categories,
        }
    }

    fn looks_secret(&self, value: &str) -> bool {
        self.secret_prefix(value).is_some()
    }

    fn secret_prefix(&self, value: &str) -> Option<String> {
        let value = value.trim_matches(|c: char| c == '"' || c == '\'');
        for prefix in SECRET_PREFIXES {
            if value.starts_with(prefix) {
                return Some(format!("prefix:{prefix}"));
            }
        }
        for prefix in &self.extra_prefixes {
            if value.starts_with(prefix.as_str()) {
                return Some(format!("prefix:{prefix}"));
            }
        }
        None
    }
}

/// Every non-whitespace run with its byte offset.
fn token_spans(text: &str) -> Vec<(usize, &str)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let start = index;
        while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        spans.push((start, &text[start..index]));
    }
    spans
}

/// Trim leading/trailing quote/bracket/punctuation wrappers that must be kept.
fn split_wrapping(token: &str) -> (usize, usize) {
    const LEAD: &[char] = &[
        '"', '\'', '`', '(', '[', '{', '<', ',', ';', '|', '=', ':', '#',
    ];
    const TAIL: &[char] = &[
        '"', '\'', '`', ')', ']', '}', '>', ',', ';', '.', '!', '?', '|', ':', '#',
    ];
    let mut lead_end = 0usize;
    for (offset, ch) in token.char_indices() {
        if LEAD.contains(&ch) {
            lead_end = offset + ch.len_utf8();
        } else {
            break;
        }
    }
    let mut core_end = token.len();
    while core_end > lead_end {
        let ch = token[..core_end].chars().next_back().unwrap();
        if TAIL.contains(&ch) {
            core_end -= ch.len_utf8();
        } else {
            break;
        }
    }
    if core_end < lead_end {
        core_end = lead_end;
    }
    (lead_end, core_end)
}

/// Byte index of the `=` or `:` separating a key from its value.
fn assignment_separator(core: &str) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, ch) in core.char_indices() {
        if ch == '=' || ch == ':' {
            best = Some(index);
            break;
        }
    }
    let separator = best?;
    // `Authorization:` (empty value) is handled as a bare marker instead.
    if separator == 0 || separator + 1 >= core.len() {
        return None;
    }
    Some(separator)
}

/// Lowercase and strip everything that is not alphanumeric or `_`.
fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric() || *ch == '_')
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_marker(normalized: &str) -> bool {
    SECRET_MARKERS.contains(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_provider_key_is_redacted() {
        let redactor = SecretRedactor::new();
        let result = redactor.redact("calling provider with sk-live-12345 now");
        assert!(!result.text.contains("sk-live-12345"));
        assert!(result.text.contains(REDACTED));
        assert_eq!(result.redacted, 1);
    }

    #[test]
    fn assignments_keep_the_marker_but_lose_the_value() {
        let redactor = SecretRedactor::new();
        let result = redactor.redact("api_key=topsecret token: abc123");
        assert!(!result.text.contains("topsecret"));
        assert!(!result.text.contains("abc123"));
        assert!(result.text.contains("api_key=[REDACTED]"));
        assert_eq!(result.redacted, 2);
    }

    #[test]
    fn bearer_headers_and_wrapped_tokens_are_redacted() {
        let redactor = SecretRedactor::new();
        let result = redactor.redact("Authorization: Bearer ghp_deadbeef");
        assert!(!result.text.contains("ghp_deadbeef"));
        assert!(result.text.contains(REDACTED));

        let quoted = redactor.redact("password=\"hunter2\",");
        assert!(!quoted.text.contains("hunter2"));
        assert!(quoted.text.contains(REDACTED));
    }

    #[test]
    fn clean_diagnostics_are_untouched() {
        let redactor = SecretRedactor::new();
        let text = "compiled in 1.2s with 0 warnings";
        assert_eq!(redactor.redact(text), Redaction::clean(text));
    }
}
