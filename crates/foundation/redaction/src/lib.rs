mod print;

use std::sync::{OnceLock, RwLock};

pub use print::{SecretPrint, announce_prints, register_print};

const REDACTED: &str = "[REDACTED]";

/// Shortest value the process-wide registry accepts.
pub const MIN_REGISTERED_SECRET_LEN: usize = 8;

/// Process-wide registry of secret values (API keys, tokens) that must never
/// appear in logs, events or audit records.
static REGISTERED_SECRETS: OnceLock<RwLock<Vec<String>>> = OnceLock::new();

fn registered_secrets() -> &'static RwLock<Vec<String>> {
    REGISTERED_SECRETS.get_or_init(|| RwLock::new(Vec::new()))
}

/// Registers an exact secret value so every later redaction masks it anywhere
/// in a string. Values shorter than [`MIN_REGISTERED_SECRET_LEN`] characters are
/// ignored (they would mask ordinary text); duplicates are kept once.
pub fn register_secret(secret: &str) {
    if secret.trim().chars().count() < MIN_REGISTERED_SECRET_LEN {
        return;
    }
    let mut secrets = registered_secrets()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !secrets.iter().any(|known| known == secret) {
        secrets.push(secret.to_string());
        print::announce(secret);
    }
}

fn known_secrets(extra: &[&str]) -> Vec<String> {
    let mut secrets = registered_secrets()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    secrets.extend(
        extra
            .iter()
            .filter(|secret| !secret.is_empty())
            .map(|secret| (*secret).to_string()),
    );
    // Longer values first so a secret that contains another is masked whole.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    secrets
}

pub fn redact_secrets(input: &str) -> (String, bool) {
    redact_with_known(input, &[])
}

/// Masks only exact values registered with [`register_secret`] or
/// [`register_print`], leaving
/// pattern-like text (for example an opaque approval token) intact. Event logs
/// use this so registered keys never reach disk without breaking tokens the UI
/// must replay.
pub fn redact_registered_secrets(input: &str) -> (String, bool) {
    let mut current = input.to_string();
    let mut changed = false;
    for secret in known_secrets(&[]) {
        if current.contains(&secret) {
            current = current.replace(&secret, REDACTED);
            changed = true;
        }
    }
    changed |= print::mask_prints(&mut current);
    (current, changed)
}

pub fn redact_with_known(input: &str, known: &[&str]) -> (String, bool) {
    let mut current = input.to_string();
    let mut changed = false;

    for secret in known_secrets(known) {
        if current.contains(&secret) {
            current = current.replace(&secret, REDACTED);
            changed = true;
        }
    }

    changed |= print::mask_prints(&mut current);

    let (next, pem_changed) = redact_pem_blocks(&current);
    current = next;
    changed |= pem_changed;

    let (next, bearer_changed) = redact_bearer_tokens(&current);
    current = next;
    changed |= bearer_changed;

    let (next, prefix_changed) = redact_prefixed_tokens(&current);
    current = next;
    changed |= prefix_changed;

    let (next, kv_changed) = redact_key_value_secrets(&current);
    current = next;
    changed |= kv_changed;

    let (next, json_changed) = redact_json_field_secrets(&current);
    current = next;
    changed |= json_changed;

    (current, changed)
}

fn redact_pem_blocks(input: &str) -> (String, bool) {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    let mut changed = false;
    while let Some(start) = rest.find("-----BEGIN ") {
        output.push_str(&rest[..start]);
        let after_begin = &rest[start..];
        if let Some(hdr_end) = after_begin.find("PRIVATE KEY-----") {
            let search_from = hdr_end + "PRIVATE KEY-----".len();
            if let Some(end_rel) = after_begin[search_from..].find("-----END ") {
                let end_start = search_from + end_rel;
                if let Some(tail_rel) = after_begin[end_start..].find("-----") {
                    let after_dash = &after_begin[end_start + tail_rel + 5..];
                    if let Some(final_dash) = after_dash.find("-----") {
                        let block_len = end_start + tail_rel + 5 + final_dash + 5;
                        output.push_str(REDACTED);
                        rest = &after_begin[block_len..];
                        changed = true;
                        continue;
                    }
                }
            }
        }
        output.push_str("-----BEGIN ");
        rest = &rest[start + "-----BEGIN ".len()..];
    }
    output.push_str(rest);
    (output, changed)
}

fn redact_bearer_tokens(input: &str) -> (String, bool) {
    let lower = input.to_ascii_lowercase();
    let needle = "bearer ";
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while let Some(rel) = lower[cursor..].find(needle) {
        let idx = cursor + rel;
        let boundary_ok = idx == 0
            || !input.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && input.as_bytes()[idx - 1] != b'_';
        if !boundary_ok {
            output.push_str(&input[cursor..idx + needle.len()]);
            cursor = idx + needle.len();
            continue;
        }
        let token_start = idx + needle.len();
        let bytes = input.as_bytes();
        let mut token_end = token_start;
        while token_end < bytes.len() && is_token_char(bytes[token_end]) {
            token_end += 1;
        }
        if token_end > token_start {
            output.push_str(&input[cursor..token_start]);
            output.push_str(REDACTED);
            cursor = token_end;
            changed = true;
        } else {
            output.push_str(&input[cursor..token_start]);
            cursor = token_start;
        }
    }
    output.push_str(&input[cursor..]);
    (output, changed)
}

fn redact_prefixed_tokens(input: &str) -> (String, bool) {
    let prefixes = [
        "sk-",
        "nvapi-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "AIza",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "glpat-",
        "hf_",
    ];
    let mut current = input.to_string();
    let mut changed = false;

    for prefix in prefixes {
        let mut output = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while let Some(rel) = current[cursor..].find(prefix) {
            let idx = cursor + rel;
            let boundary_ok = idx == 0 || {
                let prev = current.as_bytes()[idx - 1];
                !prev.is_ascii_alphanumeric() && !matches!(prev, b'_' | b'-')
            };
            let mut end = idx + prefix.len();
            while end < current.len() && is_token_char(current.as_bytes()[end]) {
                end += 1;
            }
            let suffix_len = end - (idx + prefix.len());
            if boundary_ok && suffix_len >= 6 {
                output.push_str(&current[cursor..idx]);
                output.push_str(REDACTED);
                cursor = end;
                changed = true;
            } else {
                output.push_str(&current[cursor..idx + prefix.len()]);
                cursor = idx + prefix.len();
            }
        }
        output.push_str(&current[cursor..]);
        current = output;
    }
    (current, changed)
}

fn redact_key_value_secrets(input: &str) -> (String, bool) {
    let lower = input.to_ascii_lowercase();
    let keys = [
        "aws_secret_access_key",
        "aws_access_key_id",
        "client_secret",
        "access_token",
        "auth_token",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "secret",
        "token",
    ];
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < input.len() {
        let next = keys
            .iter()
            .filter_map(|k| lower[cursor..].find(k).map(|pos| (cursor + pos, *k)))
            .min_by_key(|(pos, key)| (*pos, std::cmp::Reverse(key.len())));
        let Some((idx, key)) = next else {
            output.push_str(&input[cursor..]);
            break;
        };
        let bytes = input.as_bytes();
        let after_key = idx + key.len();
        let before_ok =
            idx == 0 || (!bytes[idx - 1].is_ascii_alphanumeric() && bytes[idx - 1] != b'_');
        if !before_ok {
            output.push_str(&input[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        let mut sep = after_key;
        while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
            sep += 1;
        }
        if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
            sep += 1;
            while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t' | b'"' | b'\'') {
                sep += 1;
            }
            let mut val_end = sep;
            while val_end < bytes.len() && is_token_char(bytes[val_end]) {
                val_end += 1;
            }
            if val_end > sep {
                output.push_str(&input[cursor..sep]);
                output.push_str(REDACTED);
                cursor = val_end;
                changed = true;
                continue;
            }
        }
        output.push_str(&input[cursor..after_key]);
        cursor = after_key;
    }

    (output, changed)
}

fn redact_json_field_secrets(input: &str) -> (String, bool) {
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < input.len() {
        let Some(open_rel) = input[cursor..].find('"') else {
            output.push_str(&input[cursor..]);
            break;
        };
        let open = cursor + open_rel;
        let Some(close_rel) = string_end(&input[open + 1..]) else {
            output.push_str(&input[cursor..]);
            break;
        };
        let close = open + 1 + close_rel;
        if !is_secret_field_name(&input[open + 1..close]) {
            output.push_str(&input[cursor..=close]);
            cursor = close + 1;
            continue;
        }

        let after_key = close + 1;
        let mut colon = after_key;
        while colon < input.len() && input.as_bytes()[colon].is_ascii_whitespace() {
            colon += 1;
        }
        if colon >= input.len() || input.as_bytes()[colon] != b':' {
            output.push_str(&input[cursor..after_key]);
            cursor = after_key;
            continue;
        }

        let mut value_start = colon + 1;
        while value_start < input.len() && input.as_bytes()[value_start].is_ascii_whitespace() {
            value_start += 1;
        }
        output.push_str(&input[cursor..value_start]);

        if value_start < input.len() && input.as_bytes()[value_start] == b'"' {
            let Some(value_end_rel) = string_end(&input[value_start + 1..]) else {
                output.push_str(&input[value_start..]);
                break;
            };
            let value_end = value_start + 1 + value_end_rel;
            if value_end > value_start + 1 {
                output.push_str("\"[REDACTED]\"");
                changed = true;
            } else {
                output.push_str(&input[value_start..=value_end]);
            }
            cursor = value_end + 1;
        } else {
            let mut end = value_start;
            while end < input.len()
                && !matches!(
                    input.as_bytes()[end],
                    b',' | b'}' | b']' | b'"' | b'\n' | b'\r'
                )
            {
                end += 1;
            }
            let mut trimmed = end;
            while trimmed > value_start && input.as_bytes()[trimmed - 1].is_ascii_whitespace() {
                trimmed -= 1;
            }
            if trimmed > value_start {
                output.push_str(REDACTED);
                changed = true;
            }
            output.push_str(&input[trimmed..end]);
            cursor = end;
        }
    }

    (output, changed)
}

/// Finds the closing quote of a JSON string body, skipping escaped quotes.
fn string_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// True when a JSON field name denotes a credential.
///
/// Matches the listed words at token boundaries so `max_tokens`/`tokens_used`
/// do not match while `access_token` and `x-api-key` do.
fn is_secret_field_name(key: &str) -> bool {
    const NEEDLES: [&str; 7] = [
        "api_key",
        "apikey",
        "authorization",
        "x-api-key",
        "token",
        "secret",
        "password",
    ];
    let key = key.to_ascii_lowercase();
    NEEDLES
        .iter()
        .any(|needle| contains_at_boundary(&key, needle))
}

fn contains_at_boundary(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = haystack[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_bearer_pem_and_known_secrets() {
        let raw = "auth Bearer secret.jwt.token and sk-proj-1234567890abcdef and nvapi-1234567890abcdef and api_key=my_secret_99";
        let (clean, changed) = redact_secrets(raw);
        assert!(changed);
        assert!(!clean.contains("secret.jwt.token"));
        assert!(!clean.contains("sk-proj-1234567890abcdef"));
        assert!(!clean.contains("nvapi-1234567890abcdef"));
        assert!(!clean.contains("my_secret_99"));
        assert!(clean.contains(REDACTED));

        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIBOgIBAAJBAL\n-----END RSA PRIVATE KEY-----";
        let (clean_pem, pem_changed) = redact_secrets(pem);
        assert!(pem_changed);
        assert_eq!(clean_pem, REDACTED);

        let (clean_known, known_changed) =
            redact_with_known("token=custom-raw-val", &["custom-raw-val"]);
        assert!(known_changed);
        assert_eq!(clean_known, "token=[REDACTED]");
    }

    #[test]
    fn masks_registered_secret_values_anywhere() {
        let secret = "registered-canary-9f3c2a";
        assert!(!redact_secrets("before").0.contains(secret));
        register_secret(secret);
        let raw = format!("prefix {secret} in the middle {secret} suffix");
        let (clean, changed) = redact_secrets(&raw);
        assert!(changed);
        assert!(!clean.contains(secret));
        assert_eq!(clean.matches(REDACTED).count(), 2);

        // Empty registrations are ignored rather than masking every string.
        register_secret("");
        assert_eq!(
            redact_secrets("plain text"),
            ("plain text".to_string(), false)
        );
        // Too-short values are ignored as well.
        register_secret("text");
        assert_eq!(
            redact_secrets("plain text"),
            ("plain text".to_string(), false)
        );
    }

    #[test]
    fn registered_only_redaction_keeps_opaque_tokens() {
        let secret = "wa-registered-canary-xyz";
        register_secret(secret);
        let raw = format!("value {secret} stays hidden; approval_token=0123456789abcdef");
        let (clean, changed) = redact_registered_secrets(&raw);
        assert!(changed);
        assert!(!clean.contains(secret));
        assert!(clean.contains("approval_token=0123456789abcdef"), "{clean}");
    }

    #[test]
    fn masks_json_fields_whose_name_denotes_a_credential() {
        let raw = concat!(
            r#"{"api_key":"sk-unknown-prefix","Authorization":"Basic abc123","#,
            r#""x-api-key":"raw-key","access_token":"raw-token","password":"p","#,
            r#""nested":{"secret_value":"s"},"max_tokens":123,"completion_tokens":7}"#
        );
        let (clean, changed) = redact_secrets(raw);
        assert!(changed);
        for leaked in [
            "sk-unknown-prefix",
            "Basic abc123",
            "raw-key",
            "raw-token",
            r#""p""#,
            r#""s""#,
        ] {
            assert!(!clean.contains(leaked), "leaked {leaked}: {clean}");
        }
        assert!(clean.contains(r#""max_tokens":123"#), "{clean}");
        assert!(clean.contains(r#""completion_tokens":7"#), "{clean}");
        assert!(clean.contains(r#""api_key":"[REDACTED]""#), "{clean}");

        let empty = r#"{"api_key":""}"#;
        assert_eq!(redact_secrets(empty), (empty.to_string(), false));
    }

    #[test]
    fn redacts_aws_github_and_password_patterns_without_breaking_opaque_tokens() {
        let raw = "ghp_1234567890abcdef AKIAIOSFODNN7EXAMPLE password=my_secret_pw approval_token=opaque123";
        let (clean, changed) = redact_secrets(raw);
        assert!(changed);
        assert!(!clean.contains("ghp_1234567890abcdef"), "{clean}");
        assert!(!clean.contains("AKIAIOSFODNN7EXAMPLE"), "{clean}");
        assert!(!clean.contains("my_secret_pw"), "{clean}");
        assert!(clean.contains("approval_token=opaque123"), "{clean}");
    }
}
