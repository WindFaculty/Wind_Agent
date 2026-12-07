const REDACTED: &str = "[REDACTED]";

pub fn redact_secrets(input: &str) -> (String, bool) {
    redact_with_known(input, &[])
}

pub fn redact_with_known(input: &str, known: &[&str]) -> (String, bool) {
    let mut current = input.to_string();
    let mut changed = false;

    for secret in known {
        if !secret.is_empty() && current.contains(secret) {
            current = current.replace(secret, REDACTED);
            changed = true;
        }
    }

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
    let prefixes = ["sk-", "ghp_", "github_pat_"];
    let mut current = input.to_string();
    let mut changed = false;

    for prefix in prefixes {
        let mut output = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while let Some(rel) = current[cursor..].find(prefix) {
            let idx = cursor + rel;
            let boundary_ok = idx == 0 || !is_token_char(current.as_bytes()[idx - 1]);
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
    let keys = ["api_key", "api-key", "apikey"];
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < input.len() {
        let next = keys
            .iter()
            .filter_map(|k| lower[cursor..].find(k).map(|pos| (cursor + pos, *k)))
            .min_by_key(|(pos, _)| *pos);
        let Some((idx, key)) = next else {
            output.push_str(&input[cursor..]);
            break;
        };
        let after_key = idx + key.len();
        let bytes = input.as_bytes();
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

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_bearer_pem_and_known_secrets() {
        let raw =
            "auth Bearer secret.jwt.token and sk-proj-1234567890abcdef and api_key=my_secret_99";
        let (clean, changed) = redact_secrets(raw);
        assert!(changed);
        assert!(!clean.contains("secret.jwt.token"));
        assert!(!clean.contains("sk-proj-1234567890abcdef"));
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
}
