//! Provider key format validation.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    DoubledPaste,
    BadFormat,
}

impl KeyError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::DoubledPaste => "doubled_paste",
            Self::BadFormat => "bad_format",
        }
    }
}

/// Trims the value and applies the provider's format rule. `Ok` is the value
/// to store; `Err` means the host must delete it.
pub fn normalise_key(provider: &str, raw: &str) -> Result<String, KeyError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(KeyError::BadFormat);
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes.len().is_multiple_of(2) {
        let (first, second) = bytes.split_at(bytes.len() / 2);
        if first == second {
            return Err(KeyError::DoubledPaste);
        }
    }
    let valid = match provider {
        "gemini" => {
            value.len() == 39
                && value.starts_with("AIza")
                && value[4..]
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        }
        "openrouter" => value.starts_with("sk-or-"),
        "nvidia" => value.starts_with("nvapi-"),
        "exa" => is_uuid(value),
        _ => true,
    };
    if valid {
        Ok(value.to_string())
    } else {
        Err(KeyError::BadFormat)
    }
}

fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_before_applying_the_format_rule() {
        let key = format!("AIza{}", "a".repeat(35));
        assert_eq!(normalise_key("gemini", &format!("  {key}\n")), Ok(key));
    }

    #[test]
    fn rejects_a_doubled_paste_even_when_each_half_is_valid() {
        let half = "nvapi-abc";
        assert_eq!(
            normalise_key("nvidia", &format!("{half}{half}")),
            Err(KeyError::DoubledPaste)
        );
    }

    #[test]
    fn applies_provider_prefixes_and_exa_uuid_shape() {
        assert!(normalise_key("openrouter", "sk-or-v1-123").is_ok());
        assert_eq!(
            normalise_key("openrouter", "sk-123"),
            Err(KeyError::BadFormat)
        );
        assert!(normalise_key("nvidia", "nvapi-1").is_ok());
        assert_eq!(normalise_key("nvidia", "1-nvapi"), Err(KeyError::BadFormat));
        assert!(normalise_key("exa", "123e4567-e89b-12d3-a456-426614174000").is_ok());
        assert_eq!(
            normalise_key("exa", "123e4567e89b12d3a456426614174000"),
            Err(KeyError::BadFormat)
        );
        assert!(normalise_key("openai", "anything at all").is_ok());
        assert_eq!(normalise_key("openai", "  "), Err(KeyError::BadFormat));
    }

    #[test]
    fn gemini_requires_exactly_ai_za_plus_35() {
        assert!(normalise_key("gemini", &format!("AIza{}", "b".repeat(35))).is_ok());
        assert_eq!(
            normalise_key("gemini", &format!("AIza{}", "b".repeat(34))),
            Err(KeyError::BadFormat)
        );
        assert_eq!(
            normalise_key("gemini", &format!("AIzb{}", "b".repeat(35))),
            Err(KeyError::BadFormat)
        );
    }
}
