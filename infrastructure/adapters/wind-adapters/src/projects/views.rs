//! Renderer-facing output views.
//!
//! These types are what the Tauri commands return, so their JSON field names
//! are part of the frozen frontend contract in `shared/types/projects.ts`:
//! camelCase, and timestamps are Unix milliseconds. `status` is serialized
//! lowercase because the TS `OutputStatus` union is `"ready" | "exporting" |
//! "failed"`; the database keeps the uppercase spelling.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wind_platform::database::StorageError;

use super::error::ProjectError;
use super::repository::OutputRow;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputSummaryView {
    pub id: String,
    pub title: String,
    pub episode: Option<String>,
    pub film_id: Option<String>,
    /// Returned verbatim from the row. No producer exists yet, so a stored
    /// value is whatever Wave B wrote; `null` is "no poster", never a blank
    /// string.
    pub poster_url: Option<String>,
    pub duration_sec: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub rendered_at: i64,
    pub version: u32,
    /// `null` while the render is still exporting: unknown is not 0.
    pub size_bytes: Option<u64>,
    pub container: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDetailView {
    #[serde(flatten)]
    pub summary: OutputSummaryView,
    /// The path the player resolves (`null` = no render available).
    pub video_url: Option<String>,
    /// Always `null` today: the films table does not exist (desktop/03).
    pub film_source_title: Option<String>,
    /// Absolute path of the delivered file; the source of both export actions.
    pub output_location: String,
    pub created_at: i64,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenReport {
    pub opened: bool,
}

/// `{ jobId }` — the frozen `ExportJob` response. Copy and reveal complete
/// synchronously; the id is an idempotent receipt, not a queue handle (there
/// is no export queue in this branch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    pub job_id: String,
}

impl OutputSummaryView {
    pub fn from_row(row: &OutputRow) -> Result<Self, ProjectError> {
        Ok(Self {
            id: row.output_id.clone(),
            title: row.title.clone(),
            episode: row.episode.clone(),
            film_id: row.film_id.clone(),
            poster_url: row.poster_path.clone(),
            duration_sec: row.duration_sec,
            width: row.width,
            height: row.height,
            fps: row.fps,
            rendered_at: row.rendered_at.unix_millis(),
            version: row.version,
            size_bytes: row.size_bytes,
            container: row.container.clone(),
            status: row.status.to_ascii_lowercase(),
        })
    }
}

impl OutputDetailView {
    pub fn from_row(row: &OutputRow) -> Result<Self, ProjectError> {
        Ok(Self {
            summary: OutputSummaryView::from_row(row)?,
            video_url: row.video_path.clone(),
            film_source_title: None,
            output_location: row.output_location.clone(),
            created_at: row.created_at.unix_millis(),
            metadata: parse_json::<BTreeMap<String, String>>(&row.metadata_json, "metadata_json")?,
        })
    }
}

/// Decode a JSON text column. A malformed column is a corrupt row, never a
/// silently empty bag: the UI would render "no metadata" for a database fault.
pub(crate) fn parse_json<T: for<'de> Deserialize<'de>>(
    raw: &str,
    field: &str,
) -> Result<T, ProjectError> {
    serde_json::from_str(raw).map_err(|error| {
        ProjectError::Storage(StorageError::Corrupt(format!(
            "invalid {field} value in database: {error}"
        )))
    })
}
