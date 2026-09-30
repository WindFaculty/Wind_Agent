//! Privacy: classification and redaction before a learner ever sees a bundle
//! (WA08.P1.T3).
//!
//! Memory must not persist secrets and a `SENSITIVE` source may never seed a
//! shared skill.
//!
//! ## What `redact` actually does
//!
//! Redaction is deterministic and line-oriented. [`redact`] splits on `\n` and,
//! per line, keeps scanning until the line yields no further match, replacing
//! each secret it finds with `[REDACTED]`:
//!
//! * `marker=value` / `marker: value` — only the *value* is replaced. Markers
//!   are `token`, `secret`, `password`, `passwd`, `authorization`, `api_key`,
//!   `apikey`, `access_key`, matched case-insensitively and with punctuation
//!   stripped, so `API-KEY=x` matches.
//! * A **bare** marker token — the *rest of the line* is replaced, because the
//!   function cannot tell where an unquoted value ends. This is the one place
//!   it deliberately over-redacts, and it ends that line.
//! * A token starting with a known credential prefix (`sk-`, `ghp_`, `AKIA`,
//!   `AIza`, `ya29.`, `eyJ`, …) even with **no marker at all** — this is why a
//!   bare `sk-live-…` or `AKIA…` does not survive. Prefix matching is case
//!   sensitive; marker matching is not.
//! * A `-----BEGIN` PEM opener — everything from the opener to the end of the
//!   whole text is replaced and the scan stops there.
//!
//! Every match on a line is handled, not just the first: a line carrying two
//! credentials loses both. That was not always so — the scan used to stop at
//! the first hit and copy the rest of the line verbatim, which is exactly the
//! shape an error message quoting a config line takes.
//!
//! Redaction is **not** a general secret scanner: it knows only the markers and
//! prefixes listed in this module. A value that matches neither is persisted
//! verbatim, so a secret in an unknown format is not caught here.
//!
//! The [`Redaction`] type's own doc, further down, describes the same
//! line-unsafe scope.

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

/// Prefix that opens a PEM block; the whole remainder of the text is secret.
const PEM_PREFIX: &str = "-----BEGIN";

/// Credential prefixes. A bare `sk-live-…` carries no `token=` marker, so
/// marker-only matching lets it straight into the bundle.
///
/// Ported from `runtime/wind-runtime/src/evolution/redaction.rs`
/// (`SECRET_PREFIXES`) so this crate is self-contained; wind-memory must not
/// depend on wind-runtime, so the list is duplicated on purpose rather than
/// imported. Matching is case sensitive because these prefixes are case
/// sensitive in the wild.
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
    PEM_PREFIX,
];

/// Result of one redaction pass.
///
/// Same *purpose* as `wind-runtime`'s `SecretRedactor`, but a different
/// implementation and a different type: this one is line-oriented and
/// line-unsafe (a bare marker redacts the rest of the line, a PEM opener
/// redacts the rest of the text), while the runtime redactor is token-oriented
/// and supports caller-supplied prefixes. They are deliberately not shared —
/// wind-memory must not depend on wind-runtime — so do not assume the two
/// produce identical output for identical input.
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
        // Scan the line in a loop rather than taking the first hit: a line can
        // carry more than one credential (`token=... password=...` is what an
        // error message quoting a config line looks like), and stopping at the
        // first one copied the rest of the line into the bundle verbatim.
        // `cursor` is the offset already emitted, and every branch advances it
        // by at least one byte, so the loop always terminates.
        let mut cursor = 0usize;
        loop {
            match classify_line(&line[cursor..]) {
                LineSecret::Marker { prefix_len } => {
                    // A bare marker has no value the function can point at, so
                    // it eats the rest of the line. That is terminal for this
                    // line by construction, not a resumption point.
                    output.push_str(&line[cursor..cursor + prefix_len]);
                    output.push_str("[REDACTED]");
                    changed += 1;
                    // Consumed the whole line, so the trailing copy of the
                    // remainder below must have nothing left to copy.
                    cursor = line.len();
                    break;
                }
                LineSecret::Assignment {
                    value_start,
                    value_end,
                }
                | LineSecret::Prefixed {
                    value_start,
                    value_end,
                } => {
                    output.push_str(&line[cursor..cursor + value_start]);
                    output.push_str("[REDACTED]");
                    cursor += value_end;
                    changed += 1;
                }
                LineSecret::PemFrom { value_start } => {
                    // Everything from the `-----BEGIN` marker onwards is inside
                    // the key block, so nothing after it may be persisted.
                    output.push_str(&line[cursor..cursor + value_start]);
                    output.push_str("[REDACTED]");
                    changed += 1;
                    return Redaction {
                        text: output,
                        redacted: changed,
                    };
                }
                LineSecret::None => break,
            }
        }
        output.push_str(&line[cursor..]);
        output.push_str(newline);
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
    /// A bare credential with a known prefix but no marker word.
    Prefixed {
        value_start: usize,
        value_end: usize,
    },
    /// A PEM block opener; the rest of the text is inside the key.
    PemFrom {
        value_start: usize,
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
        // The core is the token without the punctuation that wraps it, so that
        // `note="sk-live-…"` still matches on the credential itself.
        let (core_start, core_end) = core_span(token);
        let core = &token[core_start..core_end];
        if SECRET_MARKERS.contains(&normalize(core).as_str()) {
            return LineSecret::Marker { prefix_len: end };
        }
        if let Some(prefix) = secret_prefix(core) {
            return if prefix == PEM_PREFIX {
                LineSecret::PemFrom {
                    value_start: start + core_start,
                }
            } else {
                LineSecret::Prefixed {
                    value_start: start + core_start,
                    value_end: start + core_end,
                }
            };
        }
        start = end;
    }
    LineSecret::None
}

/// Byte span of the token's core: leading/trailing punctuation stripped.
///
/// `-` is deliberately neither leading nor trailing punctuation, so that
/// `-----BEGIN` keeps its dashes and still matches [`PEM_PREFIX`].
fn core_span(token: &str) -> (usize, usize) {
    const LEAD: &[char] = &[
        '"', '\'', '`', '(', '[', '{', '<', ',', ';', '|', '=', ':', '#',
    ];
    const TAIL: &[char] = &[
        '"', '\'', '`', ')', ']', '}', '>', ',', ';', '.', '!', '?', '|', ':', '#',
    ];
    let mut core_start = 0usize;
    for (offset, ch) in token.char_indices() {
        if LEAD.contains(&ch) {
            core_start = offset + ch.len_utf8();
        } else {
            break;
        }
    }
    let mut core_end = token.len();
    while core_end > core_start {
        let ch = token[..core_end].chars().next_back().unwrap();
        if TAIL.contains(&ch) {
            core_end -= ch.len_utf8();
        } else {
            break;
        }
    }
    (core_start, core_end.max(core_start))
}

/// Lowercase and strip everything that is not alphanumeric or `_`.
fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric() || *ch == '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// The known credential prefix this value starts with, if any.
fn secret_prefix(value: &str) -> Option<&'static str> {
    SECRET_PREFIXES
        .iter()
        .copied()
        .find(|prefix| value.starts_with(prefix))
}

/// For a token like `api_key=value`, return `(marker_end, value_start)`.
///
/// A key that is not itself a marker still hides its value when that value is
/// credential-shaped (`key: sk-live-…`).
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
    if SECRET_MARKERS.contains(&normalize(marker).as_str()) {
        return Some((separator, separator + 1));
    }
    let (core_start, core_end) = core_span(value);
    if secret_prefix(&value[core_start..core_end]).is_some() {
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
    fn a_bare_credential_without_a_marker_word_is_redacted() {
        // A provider key carries no `token=`/`secret=` marker, so marker-only
        // matching lets it straight through into the bundle.
        let cases = [
            (
                "calling provider with sk-live-12345abc now",
                "sk-live-12345abc",
            ),
            ("AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
            (
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
                "eyJhbGciOiJIUzI1NiJ9",
            ),
            (
                "ghp_deadbeefdeadbeefdeadbeef",
                "ghp_deadbeefdeadbeefdeadbeef",
            ),
            ("xoxb-1234-5678-abcdef", "xoxb-1234-5678-abcdef"),
            ("AIzaSyD-0123456789abcdefghijklmnop", "AIzaSyD-0123456789"),
        ];
        for (text, secret) in cases {
            let result = redact(text);
            assert!(result.redacted >= 1, "not redacted: {text}");
            assert!(!result.text.contains(secret), "secret survived: {text}");
            assert!(result.text.contains("[REDACTED]"), "no replacement: {text}");
        }
    }

    #[test]
    fn a_line_carrying_two_secrets_loses_both() {
        // One pass per line was enough only while every line held at most one
        // secret. A model that logs two credentials in one sentence — which is
        // exactly what an error message quoting a config line looks like — put
        // the second straight into the bundle, because the redaction stopped at
        // the first hit and copied the rest of the line verbatim.
        let cases: [(&str, &[&str]); 4] = [
            ("token=abc123 password=hunter2", &["abc123", "hunter2"]),
            (
                "sk-live-aaa and AKIAIOSFODNN7EXAMPLE",
                &["sk-live-aaa", "AKIAIOSFODNN7EXAMPLE"],
            ),
            (
                "api_key=one secret=two token=three",
                &["one", "two", "three"],
            ),
            (
                "Authorization: Bearer sk-aaa password: bbb",
                &["sk-aaa", "bbb"],
            ),
        ];
        for (text, secrets) in cases {
            let result = redact(text);
            for secret in secrets {
                assert!(
                    !result.text.contains(secret),
                    "a second secret survived: {text} -> {}",
                    result.text
                );
            }
        }
    }

    #[test]
    fn redaction_does_not_spin_on_text_with_no_secret() {
        // The loop that handles several secrets per line must still terminate
        // on input it cannot classify.
        for text in ["", " ", "nothing to see here", "=,,,", "  \t  "] {
            let result = redact(text);
            assert_eq!(result.redacted, 0, "false positive: {text:?}");
        }
    }

    #[test]
    fn a_pem_private_key_block_is_redacted_whole() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nsecretbody\n-----END RSA PRIVATE KEY-----\n";
        let result = redact(pem);
        assert!(
            !result.text.contains("MIIEowIBAAKCAQEA"),
            "key body survived"
        );
        assert!(!result.text.contains("secretbody"), "key body survived");
    }

    #[test]
    fn a_secret_shaped_assignment_value_is_redacted_without_a_marker_key() {
        let result = redact("key: sk-live-12345abc");
        assert!(!result.text.contains("sk-live-12345abc"));
        let quoted = redact("note=\"AKIAIOSFODNN7EXAMPLE\"");
        assert!(!quoted.text.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(quoted.text.contains("[REDACTED]"));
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

    /// Pins the line-unsafe scope the module doc promises: a bare marker takes
    /// the rest of the line, because `redact` cannot see where the value ends.
    #[test]
    fn a_bare_marker_redacts_the_rest_of_its_line() {
        let result = redact("token abc123 and more words");
        assert_eq!(result.text, "token[REDACTED]");
        assert_eq!(result.redacted, 1);

        // The next line is untouched, so the blast radius is one line.
        let two_lines = redact("token abc123\nplain diagnostics only\n");
        assert_eq!(two_lines.text, "token[REDACTED]\nplain diagnostics only\n");
    }

    /// Pins the text-wide scope: a PEM opener stops the scan and everything
    /// after it is dropped, including the rest of that line.
    #[test]
    fn a_pem_opener_drops_everything_after_it_and_stops_the_scan() {
        let text = "keep this\n-----BEGIN RSA PRIVATE KEY-----\nsecretbody\ntrailing notes\n";
        let result = redact(text);
        assert_eq!(result.text, "keep this\n[REDACTED]");
        assert_eq!(result.redacted, 1);
        assert!(!result.text.contains("trailing notes"));
    }

    /// Markers are matched after lowercasing and stripping punctuation; the
    /// credential *prefixes* are case sensitive and are not.
    #[test]
    fn marker_matching_ignores_case_and_punctuation() {
        assert_eq!(redact("API-KEY=topsecret").text, "API-KEY=[REDACTED]");
        assert_eq!(redact("api_key=topsecret").text, "api_key=[REDACTED]");
        // The bare-marker branch also swallows the separating space, because it
        // keeps `line[..end_of_token]` and nothing after it.
        assert_eq!(redact("ACCESS_KEY: hunter2").text, "ACCESS_KEY:[REDACTED]");
    }
}
