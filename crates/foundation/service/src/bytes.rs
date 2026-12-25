//! Bytes as base64 text, so that a message stays JSON without growing fourfold.
//!
//! [`Bytes`] is for a whole argument or result, and
//! `#[serde(with = "windagent_service::bytes")]` for a field.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub fn serialize<S: Serializer>(bytes: &[u8], to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&windagent_text::encode_base64(bytes))
}

pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
    windagent_text::decode_base64(&String::deserialize(from)?).map_err(D::Error::custom)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bytes(#[serde(with = "self")] pub Vec<u8>);

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::Bytes;

    #[test]
    fn bytes_travel_as_one_string() {
        let bytes = Bytes(vec![0, 255, 10, 13]);
        let text = serde_json::to_value(&bytes).expect("encode");
        assert_eq!(text, "AP8KDQ==");
        assert_eq!(serde_json::from_value::<Bytes>(text).ok(), Some(bytes));
        assert!(serde_json::from_value::<Bytes>("?".into()).is_err());
    }
}
