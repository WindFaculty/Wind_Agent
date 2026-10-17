//! Film artifact attachment and accepted artifact kinds.

use super::error::FilmError;
use super::repository::{ArtifactRow, FilmRepository};
use super::studio::{AttachArtifactRequest, FilmStudio};
use super::views::StageArtifactView;

/// The artifact kinds migration 0018 admits. A test asserts this set matches
/// the schema's CHECK constraint.
pub const ARTIFACT_KINDS: [&str; 9] = [
    "story",
    "script",
    "storyboard",
    "asset",
    "render",
    "audio",
    "timeline",
    "doc",
    "other",
];

impl FilmStudio {
    /// Attach recorded segment(s) to one stage, transactionally, and return
    /// the stage's artifacts read back from the database.
    ///
    /// Every row is validated against the 0018 schema before a transaction
    /// opens, so a bad request attaches nothing.
    pub fn attach_artifacts(
        &self,
        film_id: &str,
        stage_id: &str,
        requests: Vec<AttachArtifactRequest>,
    ) -> Result<Vec<StageArtifactView>, FilmError> {
        self.require_film(film_id)?;
        if requests.is_empty() {
            return Err(FilmError::Invalid(
                "at least one artifact is required".to_string(),
            ));
        }
        let id = film_id.to_string();
        let stages = self
            .storage
            .read(move |conn| FilmRepository.list_stages(conn, &id))?;
        if !stages.iter().any(|row| row.stage_id == stage_id) {
            return Err(FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.to_string(),
            });
        }
        let now = self.clock.now();
        let mut rows = Vec::with_capacity(requests.len());
        for request in requests {
            let kind = request.kind.trim().to_string();
            if !ARTIFACT_KINDS.contains(&kind.as_str()) {
                return Err(FilmError::Invalid(format!(
                    "artifact kind {kind:?} is not one of {}",
                    ARTIFACT_KINDS.join(", ")
                )));
            }
            let label = request.label.trim();
            if label.is_empty() {
                return Err(FilmError::Invalid(
                    "artifact label must not be blank".to_string(),
                ));
            }
            let location = request.location.trim();
            if location.is_empty() {
                return Err(FilmError::Invalid(
                    "artifact location must not be blank".to_string(),
                ));
            }
            let version = request.version.unwrap_or(1);
            if version == 0 {
                return Err(FilmError::Invalid(
                    "artifact version must be >= 1".to_string(),
                ));
            }
            if request.size_bytes.is_some_and(|size| size < 0) {
                return Err(FilmError::Invalid(
                    "artifact sizeBytes must be >= 0".to_string(),
                ));
            }
            rows.push(ArtifactRow {
                artifact_id: self.next_id("art"),
                film_id: film_id.to_string(),
                stage_id: stage_id.to_string(),
                kind,
                label: label.to_string(),
                location: location.to_string(),
                version,
                size_bytes: request.size_bytes,
                created_at: now,
            });
        }
        self.storage.commit(move |tx| {
            for row in &rows {
                FilmRepository.insert_artifact(tx, row)?;
            }
            Ok(())
        })?;
        self.artifacts(film_id, Some(stage_id))
    }
}
