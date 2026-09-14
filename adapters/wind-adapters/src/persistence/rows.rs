//! Row decoding helpers for the persistence adapters.

use rusqlite::Connection;
use wind_kernel::{IdError, Timestamp};
use wind_platform::database::StorageError;

pub(crate) type Result<T> = std::result::Result<T, StorageError>;

pub(crate) fn corrupt(field: &str, value: String) -> StorageError {
    StorageError::Corrupt(format!("invalid {field} value in database: {value:?}"))
}

pub(crate) fn parse_timestamp(value: String) -> Result<Timestamp> {
    Timestamp::parse(&value).map_err(|_| corrupt("timestamp", value))
}

pub(crate) fn parse_optional_timestamp(value: Option<String>) -> Result<Option<Timestamp>> {
    value.map(parse_timestamp).transpose()
}

pub(crate) fn state_parse<T>(
    value: String,
    parse: impl Fn(&str) -> Option<T>,
    field: &str,
) -> Result<T> {
    parse(&value).ok_or_else(|| corrupt(field, value))
}

pub(crate) fn parse_state<T>(
    value: String,
    parse: impl Fn(&str) -> Option<T>,
    field: &str,
) -> Result<T> {
    parse(&value).ok_or_else(|| corrupt(field, value))
}

pub(crate) fn parse_id<T>(
    value: String,
    new: impl Fn(String) -> std::result::Result<T, IdError>,
    field: &str,
) -> Result<T> {
    new(value).map_err(|error| corrupt(field, error.to_string()))
}

/// Verify a foreign key reference exists, returning a typed conflict when not.
pub fn require_foreign_key(
    connection: &Connection,
    table: &str,
    key: &str,
    value: &str,
) -> Result<()> {
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE {key} = ?1");
    let count: i64 = connection
        .query_row(&sql, rusqlite::params![value], |row| row.get(0))
        .map_err(StorageError::from)?;
    if count == 0 {
        Err(StorageError::Constraint(format!(
            "{table}.{key} does not reference an existing row: {value}"
        )))
    } else {
        Ok(())
    }
}
