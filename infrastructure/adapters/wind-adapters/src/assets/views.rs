//! Renderer-facing asset views.
//!
//! These types are the API the Tauri commands return, so their JSON field
//! names are part of the frontend contract in `shared/types/assets.ts` — all
//! camelCase, and timestamps are Unix milliseconds, matching what the frozen
//! feature types declare. Everything else in the control plane is snake_case;
//! this is the one domain whose TS contract predates it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wind_platform::database::StorageError;

use super::error::AssetError;
use super::repository::{AssetRefRow, AssetRow, AssetVersionRow};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetSummaryView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub asset_type: String,
    pub tags: Vec<String>,
    pub version: u32,
    /// No thumbnail producer exists yet; `null` is "not available", and the UI
    /// renders the type glyph instead of pretending to have an image.
    pub preview_url: Option<String>,
    pub size_bytes: Option<u64>,
    pub updated_at: i64,
    pub used_by_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionsView {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetFormatView {
    pub mime_type: String,
    /// `null` because the import path does not probe media headers. The UI
    /// renders "unknown", never 0.
    pub dimensions: Option<DimensionsView>,
    pub duration_sec: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetPinView {
    pub consumer: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDetailView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub asset_type: String,
    pub tags: Vec<String>,
    pub version: u32,
    pub preview_url: Option<String>,
    pub size_bytes: Option<u64>,
    pub updated_at: i64,
    pub used_by_count: u64,
    /// Absolute path of the library's copy, not the import source. The source
    /// is kept in `metadata["source"]`.
    pub location: String,
    pub hash: String,
    pub created_at: i64,
    pub format: AssetFormatView,
    pub metadata: BTreeMap<String, String>,
    /// One entry per consumer pin: a film cut against v3 stays on v3 after the
    /// asset moves to v4.
    pub pins: Vec<AssetPinView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVersionView {
    pub version: u32,
    pub created_at: i64,
    pub hash: String,
    pub size_bytes: Option<u64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetUsageView {
    pub kind: String,
    pub id: String,
    /// The consumer's display name. Until the film/project tables exist the
    /// ref row is all there is, so the id is the honest name.
    pub name: String,
    pub version: u32,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDeleteReport {
    pub deleted: bool,
    pub files_removed: bool,
    pub files_kept: bool,
    pub note: String,
}

impl AssetSummaryView {
    pub fn from_row(row: &AssetRow, used_by: u64) -> Result<Self, AssetError> {
        Ok(Self {
            id: row.asset_id.clone(),
            name: row.name.clone(),
            asset_type: row.asset_type.clone(),
            tags: parse_json::<Vec<String>>(&row.tags_json, "tags_json")?,
            version: row.current_version,
            preview_url: None,
            size_bytes: Some(row.size),
            updated_at: row.updated_at.unix_millis(),
            used_by_count: used_by,
        })
    }
}

impl AssetDetailView {
    pub fn from_parts(
        row: &AssetRow,
        refs: &[AssetRefRow],
        location: String,
    ) -> Result<Self, AssetError> {
        let summary = AssetSummaryView::from_row(row, refs.len() as u64)?;
        let dimensions = match row.dimensions_json.as_deref() {
            Some(raw) => Some(parse_json::<DimensionsView>(raw, "dimensions_json")?),
            None => None,
        };
        Ok(Self {
            id: summary.id,
            name: summary.name,
            asset_type: summary.asset_type,
            tags: summary.tags,
            version: summary.version,
            preview_url: summary.preview_url,
            size_bytes: summary.size_bytes,
            updated_at: summary.updated_at,
            used_by_count: summary.used_by_count,
            location,
            hash: row.content_hash.clone(),
            created_at: row.created_at.unix_millis(),
            format: AssetFormatView {
                mime_type: row
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_string()),
                dimensions,
                duration_sec: row.duration_sec,
            },
            metadata: parse_json::<BTreeMap<String, String>>(&row.metadata_json, "metadata_json")?,
            pins: refs
                .iter()
                .filter(|entry| entry.pinned)
                .map(|entry| AssetPinView {
                    consumer: entry.consumer_id.clone(),
                    version: entry.version,
                })
                .collect(),
        })
    }
}

impl From<&AssetVersionRow> for AssetVersionView {
    fn from(row: &AssetVersionRow) -> Self {
        Self {
            version: row.version,
            created_at: row.created_at.unix_millis(),
            hash: row.content_hash.clone(),
            size_bytes: Some(row.size),
            note: row.note.clone(),
        }
    }
}

impl From<&AssetRefRow> for AssetUsageView {
    fn from(row: &AssetRefRow) -> Self {
        Self {
            kind: row.consumer_kind.clone(),
            id: row.consumer_id.clone(),
            name: row.consumer_id.clone(),
            version: row.version,
            pinned: row.pinned,
        }
    }
}

/// Decode a JSON text column. A malformed column is a corrupt row, never a
/// silently empty list: the UI would render "no tags" for a database fault.
pub(crate) fn parse_json<T: for<'de> Deserialize<'de>>(
    raw: &str,
    field: &str,
) -> Result<T, AssetError> {
    serde_json::from_str(raw).map_err(|error| {
        AssetError::Storage(StorageError::Corrupt(format!(
            "invalid {field} value in database: {error}"
        )))
    })
}
