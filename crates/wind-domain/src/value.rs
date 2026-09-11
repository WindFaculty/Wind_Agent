//! Core value objects shared by every layer (G00-03).

use crate::error::DomainError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use time::format_description::well_known::Rfc3339;
use time::UtcOffset;

/// Current command/event schema version (`schema_version = 1`).
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// Current Rust <-> Python IPC protocol version (`protocol_version = 1`).
pub const CURRENT_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaVersion(u32);

impl SchemaVersion {
    pub const CURRENT: Self = Self(CURRENT_SCHEMA_VERSION);

    pub fn new(value: u32) -> Result<Self, DomainError> {
        if value == 0 {
            return Err(DomainError::Validation {
                field: "schema_version".to_string(),
                reason: "must be >= 1".to_string(),
            });
        }
        Ok(Self(value))
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub const fn is_current(self) -> bool {
        self.0 == CURRENT_SCHEMA_VERSION
    }

    pub fn require_current(self) -> Result<Self, DomainError> {
        if self.is_current() {
            Ok(self)
        } else {
            Err(DomainError::Validation {
                field: "schema_version".to_string(),
                reason: format!(
                    "unsupported schema version {} (supported: {})",
                    self.0, CURRENT_SCHEMA_VERSION
                ),
            })
        }
    }
}

impl fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for SchemaVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0)
    }
}

impl<'de> Deserialize<'de> for SchemaVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolVersion(u32);

impl ProtocolVersion {
    pub const CURRENT: Self = Self(CURRENT_PROTOCOL_VERSION);

    pub fn new(value: u32) -> Result<Self, DomainError> {
        if value == 0 {
            return Err(DomainError::Validation {
                field: "protocol_version".to_string(),
                reason: "must be >= 1".to_string(),
            });
        }
        Ok(Self(value))
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub const fn is_current(self) -> bool {
        self.0 == CURRENT_PROTOCOL_VERSION
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0)
    }
}

impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// Optimistic concurrency version (0 = not yet versioned).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResourceVersion(u64);

impl ResourceVersion {
    pub const INITIAL: Self = Self(0);

    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for ResourceVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Idempotency key scoped to principal + workspace (protocol-v1 §12).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IdempotencyKey(String);

pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 256;

impl IdempotencyKey {
    pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into();
        if value.is_empty() || value.len() > MAX_IDEMPOTENCY_KEY_LEN {
            return Err(DomainError::Validation {
                field: "idempotency_key".to_string(),
                reason: format!("length must be 1..={MAX_IDEMPOTENCY_KEY_LEN}"),
            });
        }
        if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(DomainError::Validation {
                field: "idempotency_key".to_string(),
                reason: "must not contain whitespace or control characters".to_string(),
            });
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for IdempotencyKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IdempotencyKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// A model/tool capability name (e.g. `tools`, `streaming`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Capability(String);

impl Capability {
    pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into();
        if value.is_empty() || value.len() > 64 {
            return Err(DomainError::Validation {
                field: "capability".to_string(),
                reason: "length must be 1..=64".to_string(),
            });
        }
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
        {
            return Err(DomainError::Validation {
                field: "capability".to_string(),
                reason: "must be ASCII alphanumeric, '.', '_' or '-'".to_string(),
            });
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// UTC timestamp with canonical `...Z` serialization (protocol-v1 §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(time::OffsetDateTime);

impl Timestamp {
    pub fn from_unix_seconds(seconds: i64) -> Option<Self> {
        time::OffsetDateTime::from_unix_timestamp(seconds)
            .ok()
            .map(|dt| Self(dt.to_offset(UtcOffset::UTC)))
    }

    pub fn now_utc() -> Self {
        Self(time::OffsetDateTime::now_utc())
    }

    pub fn parse(value: &str) -> Result<Self, DomainError> {
        let dt = time::OffsetDateTime::parse(value, &Rfc3339).map_err(|err| {
            DomainError::Validation {
                field: "timestamp".to_string(),
                reason: format!("invalid RFC3339 timestamp {value:?}: {err}"),
            }
        })?;
        Ok(Self(dt.to_offset(UtcOffset::UTC)))
    }

    pub fn plus_seconds(self, seconds: i64) -> Option<Self> {
        self.0
            .checked_add(time::Duration::seconds(seconds))
            .map(|dt| Self(dt.to_offset(UtcOffset::UTC)))
    }

    pub fn plus_millis(self, millis: i64) -> Option<Self> {
        self.0
            .checked_add(time::Duration::milliseconds(millis))
            .map(|dt| Self(dt.to_offset(UtcOffset::UTC)))
    }

    pub const fn unix_seconds(self) -> i64 {
        self.0.unix_timestamp()
    }

    /// Canonical serialization: `YYYY-MM-DDTHH:MM:SS[.fff...]Z`.
    pub fn to_rfc3339_utc(self) -> String {
        let dt = self.0.to_offset(UtcOffset::UTC);
        let nanos = dt.nanosecond();
        if nanos == 0 {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                dt.year(),
                dt.month() as u8,
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        } else {
            let frac = format!("{nanos:09}");
            let frac = frac.trim_end_matches('0');
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{frac}Z",
                dt.year(),
                dt.month() as u8,
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        }
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339_utc())
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_rfc3339_utc())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_version_current_only() {
        assert!(SchemaVersion::CURRENT.is_current());
        assert!(SchemaVersion::new(2).unwrap().require_current().is_err());
        assert!(SchemaVersion::new(0).is_err());
    }

    #[test]
    fn timestamp_roundtrip_and_canonical_z() {
        let ts = Timestamp::parse("2026-09-11T10:00:00Z").unwrap();
        assert_eq!(ts.to_rfc3339_utc(), "2026-09-11T10:00:00Z");
        let with_frac = Timestamp::parse("2026-09-11T10:00:00.500Z").unwrap();
        assert_eq!(with_frac.to_rfc3339_utc(), "2026-09-11T10:00:00.5Z");
        let offset = Timestamp::parse("2026-09-11T12:00:00+02:00").unwrap();
        assert_eq!(offset.to_rfc3339_utc(), "2026-09-11T10:00:00Z");
        assert!(Timestamp::parse("11/09/2026").is_err());
    }

    #[test]
    fn timestamp_advance_is_deterministic() {
        let ts = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let later = ts.plus_seconds(90).unwrap();
        assert_eq!(later.unix_seconds() - ts.unix_seconds(), 90);
    }

    #[test]
    fn idempotency_key_validation() {
        assert!(IdempotencyKey::new("idem_9f2a7c41").is_ok());
        assert!(IdempotencyKey::new("").is_err());
        assert!(IdempotencyKey::new("bad key").is_err());
    }
}
