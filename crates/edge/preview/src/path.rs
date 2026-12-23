use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

const KEPT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A relative `/` path that means the same to every layer that reads it.
pub(crate) fn is_safe(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && !is_encoded(path)
        && path.split('/').all(is_safe_segment)
}

pub(crate) fn encode(path: &str) -> String {
    path.split('/')
        .map(|segment| utf8_percent_encode(segment, KEPT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Decodes a request path once. `None` when it is not a safe path afterwards.
pub(crate) fn decode(raw: &str) -> Option<String> {
    let path = percent_decode_str(raw).decode_utf8().ok()?.into_owned();
    is_safe(&path).then_some(path)
}

/// Still holds a `%XX`, which something further down might decode again.
fn is_encoded(path: &str) -> bool {
    path.as_bytes()
        .windows(3)
        .any(|w| w[0] == b'%' && w[1].is_ascii_hexdigit() && w[2].is_ascii_hexdigit())
}

fn is_safe_segment(segment: &str) -> bool {
    // Windows drops trailing dots and spaces, so `.env.` would open `.env`.
    // This also refuses `.`, `..` and the empty segments of absolute paths.
    !segment.is_empty() && !segment.ends_with(['.', ' ']) && !is_device(segment)
}

fn is_device(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or_default();
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|digit| {
            let mut chars = digit.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_could_mean_something_else() {
        for bad in [
            "",
            "/etc/passwd",
            "a//b",
            "a/",
            ".",
            "..",
            "a/../b",
            "a\\b",
            "C:/x",
            "a:stream",
            "a\0b",
            "a%2e%2e",
            ".env.",
            "secret ",
            "CON",
            "con.txt",
            "dir/NUL",
            "com1.css",
            "LPT¹",
            "aux .html",
        ] {
            assert!(!is_safe(bad), "{bad:?}");
        }
        for good in [
            "a.html",
            "a/b/c.css",
            ".well/x",
            "ảnh chụp.png",
            "100%.txt",
            "console.js",
            "com.js",
        ] {
            assert!(is_safe(good), "{good:?}");
        }
    }

    #[test]
    fn a_path_is_decoded_once() {
        assert_eq!(decode("a%20b/c.png").as_deref(), Some("a b/c.png"));
        assert_eq!(decode("%2e%2e/x"), None);
        assert_eq!(decode("..%2Fx"), None);
        assert_eq!(decode("%252e%252e"), None);
        assert_eq!(decode("%2Fetc"), None);
        assert_eq!(decode("%ff"), None);
    }
}
