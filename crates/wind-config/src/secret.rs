//! Secret policy for configuration files (G01-04 §12, CONFIG-007).
//!
//! Policy: configuration files MUST NOT contain credentials. Sensitive keys and
//! values that look like credentials are rejected before parsing/validation, so
//! a mistyped secret can never reach a running process.

const SENSITIVE_KEY_PATTERNS: &[&str] = &[
    "api_key",
    "apikey",
    "client_secret",
    "secret",
    "password",
    "passwd",
    "token",
    "authorization",
    "credential",
    "private_key",
    "access_key",
    "refresh_token",
];

const SECRET_VALUE_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "gsk_",
    "ghp_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "Bearer ",
];

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key.trim_matches('"').to_ascii_lowercase();
    let normalized = normalized.replace(['-', ' '], "_");
    SENSITIVE_KEY_PATTERNS
        .iter()
        .any(|pattern| normalized == *pattern || normalized.ends_with(&format!("_{pattern}")))
}

fn looks_like_secret_value(value: &str) -> bool {
    SECRET_VALUE_PREFIXES
        .iter()
        .any(|prefix| value.starts_with(prefix))
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Returns `Ok(())` when no secret material is found.
pub fn detect_toml_secrets(text: &str) -> Result<(), (String, String)> {
    for (index, line) in text.lines().enumerate() {
        let trimmed = strip_comment(line).trim();
        if trimmed.is_empty() || trimmed.starts_with('[') {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let key = trimmed[..eq].trim();
            if is_sensitive_key(key) {
                return Err((
                    key.to_string(),
                    format!(
                        "sensitive key is not allowed in configuration (line {})",
                        index + 1
                    ),
                ));
            }
        }
    }

    if let Ok(value) = text.parse::<toml::Value>() {
        let mut found = None;
        walk_value(&value, "", &mut found);
        if let Some((path, reason)) = found {
            return Err((path, reason));
        }
    }
    Ok(())
}

fn walk_value(value: &toml::Value, path: &str, found: &mut Option<(String, String)>) {
    if found.is_some() {
        return;
    }
    match value {
        toml::Value::String(raw) => {
            if looks_like_secret_value(raw) {
                *found = Some((
                    path.to_string(),
                    "value looks like a credential; secrets must live in the secret store"
                        .to_string(),
                ));
            }
        }
        toml::Value::Table(table) => {
            for (key, child) in table {
                if is_sensitive_key(key) {
                    *found = Some((
                        if path.is_empty() {
                            key.clone()
                        } else {
                            format!("{path}.{key}")
                        },
                        "sensitive key is not allowed in configuration".to_string(),
                    ));
                    return;
                }
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                walk_value(child, &child_path, found);
            }
        }
        toml::Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                walk_value(child, &format!("{path}[{index}]"), found);
            }
        }
        _ => {}
    }
}
