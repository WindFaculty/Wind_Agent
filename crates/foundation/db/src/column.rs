//! How Rust values sit in columns: counts as INTEGER, enums as their bare wire
//! name, lists and objects as JSON text.

use rusqlite::types::Type;
use serde::Serialize;
use serde::de::DeserializeOwned;
use windagent_types::SafeU64;

use crate::DbResult;

pub fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// A negative number, which no count can be, reads as zero.
pub fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

pub fn opt_u64(value: Option<i64>) -> Option<u64> {
    value.map(to_u64)
}

pub fn to_safe(value: i64) -> SafeU64 {
    SafeU64::saturating(to_u64(value))
}

/// The wire name of an enum value, without JSON quotes.
pub fn enum_text<T: Serialize>(value: &T) -> DbResult<String> {
    Ok(serde_json::to_string(value)?.trim_matches('"').to_owned())
}

pub fn parse_enum<T: DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    parse_json(&format!("\"{text}\""))
}

pub fn parse_json<T: DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text)
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error)))
}

/// For a column whose damage must not hide the whole row.
pub fn json_or_default<T: DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}
