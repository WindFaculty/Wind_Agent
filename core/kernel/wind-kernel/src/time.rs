//! Time primitives: `Timestamp` (canonical UTC), the `Clock` port and the
//! in-process `SystemClock` (G00-03, protocol-v1 §1); moved to the kernel at P02.

use crate::error::DomainError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use time::format_description::well_known::Rfc3339;
use time::UtcOffset;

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

    /// Unix milliseconds.
    ///
    /// Needed wherever a duration must be measured rather than merely ordered:
    /// deriving a millisecond span from [`Self::unix_seconds`] truncates every
    /// sub-second interval to a whole number of seconds, so a 200 ms operation
    /// reports as 0. Saturates instead of overflowing at the extremes.
    pub const fn unix_millis(self) -> i64 {
        (self.0.unix_timestamp_nanos() / 1_000_000) as i64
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

/// Time source. Tests use the deterministic fake clock fixture.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// In-process system clock; deterministic tests should inject `Clock` instead
/// of relying on it.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now_utc()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
