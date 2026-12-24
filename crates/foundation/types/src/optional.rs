//! Deserialiser for optional fields on the wire: absent is allowed, `null` is not.
//!
//! Use it together with `#[serde(default, skip_serializing_if = "Option::is_none",
//! deserialize_with = "optional::deserialize")]`.

use serde::{Deserialize, Deserializer};

pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    match Option::<T>::deserialize(deserializer)? {
        Some(value) => Ok(Some(value)),
        None => Err(serde::de::Error::custom(
            "optional field must be omitted, not null",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "super::deserialize")]
        value: Option<String>,
    }

    #[test]
    fn an_absent_field_is_fine_and_null_is_not() {
        let absent: Sample = serde_json::from_str("{}").unwrap();
        assert!(absent.value.is_none());
        let present: Sample = serde_json::from_str(r#"{"value":"x"}"#).unwrap();
        assert_eq!(present.value.as_deref(), Some("x"));
        assert!(serde_json::from_str::<Sample>(r#"{"value":null}"#).is_err());
    }
}
