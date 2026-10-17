//! SQLite rows for the global asset library.
//!
//! The repository only reads and writes rows; it never commits and never
//! decides lifecycle. `AssetLibrary` owns the transaction boundaries, the file
//! policy and the JSON projections.

use rusqlite::OptionalExtension;
use wind_kernel::Timestamp;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct AssetRow {
    pub asset_id: String,
    pub name: String,
    pub asset_type: String,
    pub tags_json: String,
    pub current_version: u32,
    pub size: u64,
    pub content_hash: String,
    pub mime_type: Option<String>,
    pub storage_key: String,
    pub origin_path: Option<String>,
    pub dimensions_json: Option<String>,
    pub duration_sec: Option<f64>,
    pub metadata_json: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetVersionRow {
    pub asset_id: String,
    pub version: u32,
    pub content_hash: String,
    pub size: u64,
    pub mime_type: Option<String>,
    pub storage_key: String,
    pub note: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetRefRow {
    pub asset_id: String,
    pub consumer_kind: String,
    pub consumer_id: String,
    pub version: u32,
    pub pinned: bool,
    pub created_at: Timestamp,
}

const ASSET_COLUMNS: &str = "asset_id, name, asset_type, tags_json, current_version, size, \
                             content_hash, mime_type, storage_key, origin_path, dimensions_json, \
                             duration_sec, metadata_json, created_at, updated_at";
const VERSION_COLUMNS: &str = "asset_id, version, content_hash, size, mime_type, storage_key, \
                               note, created_at";
const REF_COLUMNS: &str = "asset_id, consumer_kind, consumer_id, version, pinned, created_at";

#[derive(Debug, Default, Clone, Copy)]
pub struct AssetRepository;

impl AssetRepository {
    pub fn insert_asset(&self, tx: &WriteTx<'_>, row: &AssetRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO assets(asset_id, name, asset_type, tags_json, current_version, size,
                                    content_hash, mime_type, storage_key, origin_path,
                                    dimensions_json, duration_sec, metadata_json, created_at,
                                    updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                rusqlite::params![
                    row.asset_id,
                    row.name,
                    row.asset_type,
                    row.tags_json,
                    row.current_version as i64,
                    row.size as i64,
                    row.content_hash,
                    row.mime_type,
                    row.storage_key,
                    row.origin_path,
                    row.dimensions_json,
                    row.duration_sec,
                    row.metadata_json,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn insert_version(
        &self,
        tx: &WriteTx<'_>,
        row: &AssetVersionRow,
    ) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO asset_versions(asset_id, version, content_hash, size, mime_type,
                                            storage_key, note, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.asset_id,
                    row.version as i64,
                    row.content_hash,
                    row.size as i64,
                    row.mime_type,
                    row.storage_key,
                    row.note,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Point the asset at a new current version and refresh the file facts.
    /// `asset_id` with no row updates zero rows; the caller treats that as
    /// not-found rather than as success.
    pub fn update_current(&self, tx: &WriteTx<'_>, row: &AssetRow) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE assets
                 SET current_version = ?2, size = ?3, content_hash = ?4, mime_type = ?5,
                     storage_key = ?6, updated_at = ?7
                 WHERE asset_id = ?1",
                rusqlite::params![
                    row.asset_id,
                    row.current_version as i64,
                    row.size as i64,
                    row.content_hash,
                    row.mime_type,
                    row.storage_key,
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)
    }

    pub fn update_metadata(
        &self,
        tx: &WriteTx<'_>,
        asset_id: &str,
        name: &str,
        tags_json: &str,
        updated_at: Timestamp,
    ) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE assets SET name = ?2, tags_json = ?3, updated_at = ?4 WHERE asset_id = ?1",
                rusqlite::params![asset_id, name, tags_json, updated_at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)
    }

    /// Remove the asset and every row that names it. Files are the caller's
    /// decision and are never touched here.
    pub fn delete(&self, tx: &WriteTx<'_>, asset_id: &str) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "DELETE FROM asset_refs WHERE asset_id = ?1",
                rusqlite::params![asset_id],
            )
            .map_err(StorageError::from)?;
        tx.raw()
            .execute(
                "DELETE FROM asset_versions WHERE asset_id = ?1",
                rusqlite::params![asset_id],
            )
            .map_err(StorageError::from)?;
        tx.raw()
            .execute(
                "DELETE FROM assets WHERE asset_id = ?1",
                rusqlite::params![asset_id],
            )
            .map_err(StorageError::from)
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        asset_id: &str,
    ) -> Result<Option<AssetRow>, StorageError> {
        conn.raw()
            .query_row(
                &format!("SELECT {ASSET_COLUMNS} FROM assets WHERE asset_id = ?1"),
                rusqlite::params![asset_id],
                map_asset_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    /// Every asset, newest first. Filtering and sorting are the library's job:
    /// tag/search semantics over the JSON column are not expressible as a
    /// portable SQL predicate, and the library is not large enough for that to
    /// matter.
    pub fn list_all(&self, conn: &ReadConn<'_>) -> Result<Vec<AssetRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {ASSET_COLUMNS} FROM assets ORDER BY updated_at DESC, asset_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_asset_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_versions(
        &self,
        conn: &ReadConn<'_>,
        asset_id: &str,
    ) -> Result<Vec<AssetVersionRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {VERSION_COLUMNS} FROM asset_versions WHERE asset_id = ?1
                 ORDER BY version DESC"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![asset_id], map_version_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_refs(
        &self,
        conn: &ReadConn<'_>,
        asset_id: &str,
    ) -> Result<Vec<AssetRefRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {REF_COLUMNS} FROM asset_refs WHERE asset_id = ?1
                 ORDER BY consumer_kind, consumer_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![asset_id], map_ref_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_all_refs(&self, conn: &ReadConn<'_>) -> Result<Vec<AssetRefRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {REF_COLUMNS} FROM asset_refs ORDER BY consumer_kind, consumer_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_ref_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn next_version(
        &self,
        conn: &ReadConn<'_>,
        asset_id: &str,
    ) -> Result<Option<u32>, StorageError> {
        let max: Option<i64> = conn
            .raw()
            .query_row(
                "SELECT MAX(version) FROM asset_versions WHERE asset_id = ?1",
                rusqlite::params![asset_id],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(max.map(|value| value as u32))
    }
}

fn map_asset_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<AssetRow, StorageError>> {
    let tags: String = row.get(3)?;
    let dimensions: Option<String> = row.get(10)?;
    let metadata: String = row.get(12)?;
    let created: String = row.get(13)?;
    let updated: String = row.get(14)?;
    Ok((|| {
        Ok(AssetRow {
            asset_id: row_str(row, 0)?,
            name: row_str(row, 1)?,
            asset_type: row_str(row, 2)?,
            tags_json: tags,
            current_version: row.get::<_, i64>(4)? as u32,
            size: row.get::<_, i64>(5)? as u64,
            content_hash: row_str(row, 6)?,
            mime_type: row.get(7)?,
            storage_key: row_str(row, 8)?,
            origin_path: row.get(9)?,
            dimensions_json: dimensions,
            duration_sec: row.get(11)?,
            metadata_json: metadata,
            created_at: parse_timestamp(created)?,
            updated_at: parse_timestamp(updated)?,
        })
    })())
}

fn map_version_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<AssetVersionRow, StorageError>> {
    let created: String = row.get(7)?;
    Ok((|| {
        Ok(AssetVersionRow {
            asset_id: row_str(row, 0)?,
            version: row.get::<_, i64>(1)? as u32,
            content_hash: row_str(row, 2)?,
            size: row.get::<_, i64>(3)? as u64,
            mime_type: row.get(4)?,
            storage_key: row_str(row, 5)?,
            note: row.get(6)?,
            created_at: parse_timestamp(created)?,
        })
    })())
}

fn map_ref_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<AssetRefRow, StorageError>> {
    let created: String = row.get(5)?;
    Ok((|| {
        Ok(AssetRefRow {
            asset_id: row_str(row, 0)?,
            consumer_kind: row_str(row, 1)?,
            consumer_id: row_str(row, 2)?,
            version: row.get::<_, i64>(3)? as u32,
            pinned: row.get::<_, i64>(4)? != 0,
            created_at: parse_timestamp(created)?,
        })
    })())
}

fn row_str(row: &rusqlite::Row<'_>, index: usize) -> Result<String, StorageError> {
    row.get::<_, String>(index).map_err(StorageError::from)
}

fn parse_timestamp(value: String) -> Result<Timestamp, StorageError> {
    Timestamp::parse(&value).map_err(|error| StorageError::Corrupt(error.to_string()))
}
