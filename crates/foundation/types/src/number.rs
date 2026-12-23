//! Integers that survive the trip through JavaScript.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};

/// Integer that JavaScript represents exactly (at most 2^53 - 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SafeU64(u64);

impl SafeU64 {
    pub const MAX: u64 = 9_007_199_254_740_991;

    /// Clamps to [`SafeU64::MAX`].
    #[must_use]
    pub const fn new(value: u64) -> Self {
        if value <= Self::MAX {
            Self(value)
        } else {
            Self(Self::MAX)
        }
    }

    /// Same as [`SafeU64::new`], for callers that want to say it out loud.
    #[must_use]
    pub const fn saturating(value: u64) -> Self {
        Self::new(value)
    }

    /// `None` when `value` exceeds [`SafeU64::MAX`].
    #[must_use]
    pub const fn try_new(value: u64) -> Option<Self> {
        if value <= Self::MAX {
            Some(Self(value))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u32> for SafeU64 {
    fn from(value: u32) -> Self {
        Self(value.into())
    }
}

impl<'de> Deserialize<'de> for SafeU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_new(u64::deserialize(deserializer)?)
            .ok_or_else(|| serde::de::Error::custom("integer exceeds 2^53 - 1"))
    }
}

impl JsonSchema for SafeU64 {
    fn schema_name() -> Cow<'static, str> {
        "SafeU64".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "integer", "minimum": 0, "maximum": Self::MAX })
    }
}

#[cfg(test)]
mod tests {
    use super::SafeU64;

    #[test]
    fn values_above_the_javascript_limit_are_refused_on_the_wire_and_clamped_in_code() {
        let largest: SafeU64 = serde_json::from_str("9007199254740991").unwrap();
        assert_eq!(largest.get(), SafeU64::MAX);
        assert!(serde_json::from_str::<SafeU64>("9007199254740992").is_err());
        assert_eq!(serde_json::to_string(&SafeU64::new(7)).unwrap(), "7");
        assert_eq!(SafeU64::new(u64::MAX).get(), SafeU64::MAX);
        assert_eq!(SafeU64::try_new(SafeU64::MAX + 1), None);
    }
}
