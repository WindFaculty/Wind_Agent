//! Privacy: classification and redaction before a learner ever sees a bundle
//! (WA08.P1.T3).
//!
//! Memory must not persist secrets and a `SENSITIVE` source may never seed a
//! shared skill. Redaction is deterministic and conservative: a marker
//! (`token`, `secret`, `password`, `authorization`, `api_key`) followed by a
//! value is replaced with `[REDACTED]`.

use serde::{Deserialize, Serialize};

wind_kernel::string_enum!(
    /// How widely a bundle's content may be reused.
    Classification {
        Public => "PUBLIC",
        Internal => "INTERNAL",
        Sensitive => "SENSITIVE",
    }
);

impl Classification {
    /// Only `Public` and `Internal` may feed a shareable artifact.
    pub const fn is_shareable(self) -> bool {
        !matches!(self, Classification::Sensitive)
    }

    /// The most restrictive classification wins when merging.
    pub fn strictest(self, other: Classification) -> Classification {
        use Classification::*;
        match (self, other) {
            (Sensitive, _) | (_, Sensitive) => Sensitive,
            (Internal, _) | (_, Internal) => Internal,
            _ => Public,
        }
    }
}

/// Markers that introduce a value which must never be persisted verbatim.
const SECRET_MARKERS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "api_key",
    "apikey",
    "access_key",
];

/// Result of one redaction pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redaction {
    pub text: String,
    /// Number of marker values that were replaced.
    pub redacted: usize,
}

impl Redaction {
    pub fn clean(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            redacted: 0,
        }
    }
}

/// Redact marker/value pairs from free text.
pub fn redact(text: &str) -> Redaction {
    let mut changed = 0usize;
    let mut output = String::with_capacity(text.len());
    for raw_line in text.split_inclusive('\n') {
        let newline = if raw_line.ends_with('\n') { "\n" } else { "" };
        let line = raw_line.trim_end_matches('\n');
        match classify_line(line) {
            LineSecret::Marker { prefix_len } => {
                output.push_str(&line[..prefix_len]);
                output.push_str("[REDACTED]");
                output.push_str(newline);
                changed += 1;
            }
            LineSecret::Assignment {
                value_start,
                value_end,
            } => {
                output.push_str(&line[..value_start]);
                output.push_str("[REDACTED]");
                output.push_str(&line[value_end..]);
                output.push_str(newline);
                changed += 1;
            }
            LineSecret::None => output.push_str(raw_line),
        }
    }

    Redaction {
        text: output,
        redacted: changed,
    }
}

enum LineSecret {
    None,
    /// A marker token starts a secret; the line tail is redacted.
    Marker {
        prefix_len: usize,
    },
    /// A `marker=value`/`marker: value` token; only the value is redacted.
    Assignment {
        value_start: usize,
        value_end: usize,
    },
}

fn classify_line(line: &str) -> LineSecret {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
        if start >= bytes.len() {
            break;
        }
        let mut end = start;
        while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        let token = &line[start..end];
        if let Some((_marker_end, value_start)) = assignment(token) {
            return LineSecret::Assignment {
                value_start: start + value_start,
                value_end: end,
            };
        }
        let needle = token
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
            .to_ascii_lowercase();
        if SECRET_MARKERS.contains(&needle.as_str()) {
            return LineSecret::Marker { prefix_len: end };
        }
        start = end;
    }
    LineSecret::None
}

/// For a token like `api_key=value`, return `(marker_end, value_start)`.
fn assignment(token: &str) -> Option<(usize, usize)> {
    let separator = token.find('=').or_else(|| token.find(':'))?;
    if separator == 0 || separator + 1 >= token.len() {
        return None;
    }
    let marker = &token[..separator];
    let value = &token[separator + 1..];
    if value.is_empty() {
        return None;
    }
    let needle = marker
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
        .to_ascii_lowercase();
    if SECRET_MARKERS.contains(&needle.as_str()) {
        Some((separator, separator + 1))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_is_not_shareable() {
        assert!(Classification::Public.is_shareable());
        assert!(Classification::Internal.is_shareable());
        assert!(!Classification::Sensitive.is_shareable());
    }

    #[test]
    fn merging_takes_the_strictest_classification() {
        assert_eq!(
            Classification::Public.strictest(Classification::Internal),
            Classification::Internal
        );
        assert_eq!(
            Classification::Internal.strictest(Classification::Sensitive),
            Classification::Sensitive
        );
    }

    #[test]
    fn bearer_tokens_and_assignments_are_redacted() {
        let result = redact("Authorization: Bearer sk-abcdef1234567890");
        assert!(result.redacted >= 1);
        assert!(!result.text.contains("sk-abcdef1234567890"));

        let result = redact("api_key=topsecret");
        assert_eq!(result.text, "api_key=[REDACTED]");
        assert_eq!(result.redacted, 1);

        let clean = redact("plain diagnostics only");
        assert_eq!(clean.redacted, 0);
        assert_eq!(clean.text, "plain diagnostics only");
    }
}
