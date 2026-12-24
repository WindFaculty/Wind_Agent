//! Reading the JSON that GitHub sends, whether polled or delivered.

use serde_json::Value;

pub(crate) fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

pub(crate) fn nested_string(value: &Value, outer: &str, inner: &str) -> Option<String> {
    value
        .get(outer)
        .and_then(|nested| string_field(nested, inner))
}

pub(crate) fn id_string(value: &Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

pub(crate) fn failed_conclusion(conclusion: &str) -> bool {
    matches!(
        conclusion.to_ascii_lowercase().as_str(),
        "failure" | "cancelled" | "timed_out" | "startup_failure"
    )
}

/// Whether the text names `login` with an `@`, or anybody when `login` is
/// absent.
pub(crate) fn contains_mention(text: &str, login: Option<&str>) -> bool {
    let lower = text.to_ascii_lowercase();
    let Some(login) = login else {
        let bytes = lower.as_bytes();
        return bytes.iter().enumerate().any(|(index, byte)| {
            *byte == b'@' && bytes.get(index + 1).is_some_and(u8::is_ascii_alphanumeric)
        });
    };
    let needle = format!("@{}", login.to_ascii_lowercase());
    lower.match_indices(&needle).any(|(start, _)| {
        lower[start + needle.len()..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
    })
}

#[cfg(test)]
mod tests {
    use super::contains_mention;

    #[test]
    fn a_mention_ends_where_the_login_ends() {
        assert!(contains_mention("ping @alice.", Some("alice")));
        assert!(contains_mention("@alicex and @Alice", Some("alice")));
        assert!(!contains_mention("ping @alicex", Some("alice")));
        assert!(!contains_mention("ping @alice-b", Some("alice")));
        assert!(contains_mention("cc @bob", None));
        assert!(!contains_mention("a @ b", None));
    }
}
