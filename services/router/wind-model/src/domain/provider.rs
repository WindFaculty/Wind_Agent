//! Multi-instance-ready provider vocabulary (P05).
//!
//! Core code only sees provider identity and instance identity. Provider
//! brands (OpenRouter, Google, Groq, Mistral, KiraAI) live in catalog data and
//! in adapters, never in core logic.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

macro_rules! define_string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Construct from any identifier value. Validation of configured
            /// identifiers stays at the configuration boundary.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(Self(String::deserialize(deserializer)?))
            }
        }
    };
}

define_string_id!(
    /// Stable provider identity (`openrouter`, `scripted`, ...). A provider is
    /// not an account, endpoint or credential.
    ProviderId
);

define_string_id!(
    /// Internal catalog model identity (stable; used in persisted metadata).
    ModelId
);

define_string_id!(
    /// One configured provider instance (account/endpoint/credential tuple).
    ProviderInstanceId
);

/// Provider health as observed by a future monitor; contract vocabulary only
/// at P05, no probing is implemented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderHealth {
    /// No observation exists yet; never treat as healthy.
    Unknown,
    Healthy,
    Degraded,
    Unavailable,
}
