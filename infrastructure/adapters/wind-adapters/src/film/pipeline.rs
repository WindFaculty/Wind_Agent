//! The seven Director pipeline operations (desktop/03-film-core).
//!
//! Pure computation of the next pipeline: `FilmStudio` owns the transaction and
//! writes whatever `apply_operation` returns. Nothing here touches storage, so
//! the state machine is testable on rows alone.

use serde::Deserialize;
use wind_kernel::Timestamp;

use super::error::FilmError;
use super::repository::{ArtifactRow, StageRow};
use super::studio::FilmStudio;
use super::views::json;

/// The seven Director operations. Wire shape mirrors the frozen TS union in
/// `shared/types/film.ts`: internally tagged by `kind` (snake_case), fields
/// camelCase.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineOperation {
    Add {
        #[serde(rename = "afterId")]
        after_id: Option<String>,
        stage: NewStageRequest,
    },
    Remove {
        #[serde(rename = "stageId")]
        stage_id: String,
    },
    Reorder {
        #[serde(rename = "stageId")]
        stage_id: String,
        #[serde(rename = "afterId")]
        after_id: Option<String>,
    },
    Assign {
        #[serde(rename = "stageId")]
        stage_id: String,
        #[serde(rename = "agentId")]
        agent_id: Option<String>,
    },
    Retry {
        #[serde(rename = "stageId")]
        stage_id: String,
    },
    RequestRevision {
        #[serde(rename = "stageId")]
        stage_id: String,
        note: String,
    },
    Advance {
        #[serde(rename = "stageId")]
        stage_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewStageRequest {
    pub key: String,
    pub label: String,
}

pub(crate) struct StageMutation {
    pub(crate) ordered: Vec<StageRow>,
    pub(crate) added: Vec<StageRow>,
    pub(crate) removed: Vec<String>,
    pub(crate) artifacts: Vec<ArtifactRow>,
}

/// Pure computation of the next pipeline. `FilmStudio` writes the result in one
/// transaction; nothing here touches storage.
pub(crate) fn apply_operation(
    studio: &FilmStudio,
    film_id: &str,
    stages: &[StageRow],
    existing_artifacts: &[ArtifactRow],
    operation: PipelineOperation,
    now: Timestamp,
) -> Result<StageMutation, FilmError> {
    let mut ordered: Vec<StageRow> = stages.to_vec();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut artifacts = Vec::new();
    let index_of = |list: &[StageRow], stage_id: &str| {
        list.iter().position(|stage| stage.stage_id == stage_id)
    };

    match operation {
        PipelineOperation::Add { after_id, stage } => {
            let key = stage.key.trim();
            let label = stage.label.trim();
            if key.is_empty() || label.is_empty() {
                return Err(FilmError::Invalid(
                    "a new stage needs a non-empty key and label".to_string(),
                ));
            }
            let after = match after_id {
                Some(after_id) => {
                    let index = index_of(&ordered, &after_id).ok_or_else(|| {
                        FilmError::Invalid(format!(
                            "insert after stage {after_id} which is not in film {film_id}"
                        ))
                    })?;
                    Some(index)
                }
                None => None,
            };
            let dependencies = after
                .and_then(|index| ordered.get(index))
                .map(|stage| vec![stage.key.clone()])
                .unwrap_or_default();
            let row = StageRow {
                stage_id: studio.next_id("stage"),
                film_id: film_id.to_string(),
                position: 1,
                key: key.to_string(),
                label: label.to_string(),
                state: "PENDING".to_string(),
                agent_id: None,
                agent_name: None,
                dependencies_json: json(&dependencies),
                retry_count: 0,
                review_status: "none".to_string(),
                reviewer: None,
                review_note: None,
                review_at: None,
                updated_at: now,
            };
            ordered.insert(after.map(|index| index + 1).unwrap_or(0), row.clone());
            added.push(row);
        }
        PipelineOperation::Remove { stage_id } => {
            let index = index_of(&ordered, &stage_id).ok_or_else(|| FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.clone(),
            })?;
            ordered.remove(index);
            removed.push(stage_id);
        }
        PipelineOperation::Reorder { stage_id, after_id } => {
            let index = index_of(&ordered, &stage_id).ok_or_else(|| FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.clone(),
            })?;
            if after_id.as_deref() == Some(stage_id.as_str()) {
                return Err(FilmError::Invalid(
                    "cannot reorder a stage after itself".to_string(),
                ));
            }
            let moving = ordered.remove(index);
            let target = match after_id {
                Some(after_id) => {
                    let index = index_of(&ordered, &after_id).ok_or_else(|| {
                        FilmError::Invalid(format!(
                            "move after stage {after_id} which is not in film {film_id}"
                        ))
                    })?;
                    index + 1
                }
                None => 0,
            };
            ordered.insert(target, moving);
        }
        PipelineOperation::Assign { stage_id, agent_id } => {
            let stage = stage_mut(&mut ordered, film_id, &stage_id)?;
            stage.agent_id = agent_id.filter(|value| !value.trim().is_empty());
            // The canon name when the id belongs to the Director registry, the
            // id itself for a caller-supplied agent this core cannot name.
            stage.agent_name = stage.agent_id.as_deref().map(super::roles::agent_name);
            stage.updated_at = now;
        }
        PipelineOperation::Retry { stage_id } => {
            let stage = stage_mut(&mut ordered, film_id, &stage_id)?;
            stage.retry_count += 1;
            stage.state = "RUNNING".to_string();
            stage.updated_at = now;
        }
        PipelineOperation::RequestRevision { stage_id, note } => {
            let note = note.trim();
            if note.is_empty() {
                return Err(FilmError::Invalid(
                    "a revision request needs a non-empty note".to_string(),
                ));
            }
            let stage = stage_mut(&mut ordered, film_id, &stage_id)?;
            stage.review_status = "revision_requested".to_string();
            stage.reviewer = Some(super::studio::DIRECTOR_ACTOR.to_string());
            stage.review_note = Some(note.to_string());
            stage.review_at = Some(now);
            stage.updated_at = now;
        }
        PipelineOperation::Advance { stage_id } => {
            let index = index_of(&ordered, &stage_id).ok_or_else(|| FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.clone(),
            })?;
            let previous = ordered[index].state.clone();
            let next_state = match previous.as_str() {
                "PENDING" => "READY",
                "READY" => "RUNNING",
                "RUNNING" => "REVIEW",
                "REVIEW" => "DONE",
                "FAILED" => "RUNNING",
                "SKIPPED" => "PENDING",
                // DONE is a fixpoint: a replayed advance changes nothing (and
                // must not declare a second output).
                _ => "DONE",
            };
            let stage = &mut ordered[index];
            stage.state = next_state.to_string();
            stage.updated_at = now;
            if next_state == "REVIEW" {
                stage.review_status = "requested".to_string();
                stage.reviewer = Some(super::studio::DIRECTOR_ACTOR.to_string());
                stage.review_at = Some(now);
            }
            if previous == "REVIEW" {
                stage.review_status = "approved".to_string();
                stage.reviewer = Some(super::studio::DIRECTOR_ACTOR.to_string());
                stage.review_at = Some(now);
                // A stage that reached DONE declares one output artifact per
                // revision cycle; the row is bookkeeping (logical URI), never a
                // produced file. `retry` moves a stage back to RUNNING, so a
                // second cycle legitimately declares v2.
                let version = existing_artifacts
                    .iter()
                    .filter(|artifact| artifact.stage_id == stage.stage_id)
                    .count() as u32
                    + 1
                    + artifacts
                        .iter()
                        .filter(|artifact: &&ArtifactRow| artifact.stage_id == stage.stage_id)
                        .count() as u32;
                artifacts.push(declared_output(studio, film_id, stage, version, now));
            }
        }
    }

    for (index, stage) in ordered.iter_mut().enumerate() {
        stage.position = index as u32 + 1;
    }
    Ok(StageMutation {
        ordered,
        added,
        removed,
        artifacts,
    })
}

fn stage_mut<'a>(
    stages: &'a mut [StageRow],
    film_id: &str,
    stage_id: &str,
) -> Result<&'a mut StageRow, FilmError> {
    let position = stages
        .iter()
        .position(|stage| stage.stage_id == stage_id)
        .ok_or_else(|| FilmError::StageNotFound {
            film_id: film_id.to_string(),
            stage_id: stage_id.to_string(),
        })?;
    Ok(&mut stages[position])
}

fn declared_output(
    studio: &FilmStudio,
    film_id: &str,
    stage: &StageRow,
    version: u32,
    now: Timestamp,
) -> ArtifactRow {
    let kind = match stage.key.as_str() {
        "story" => "story",
        "script" => "script",
        "storyboard" => "storyboard",
        "assets" => "asset",
        "scene_setup" | "shooting" | "final" => "render",
        "audio" => "audio",
        "edit" => "timeline",
        _ => "doc",
    };
    ArtifactRow {
        artifact_id: studio.next_id("artifact"),
        film_id: film_id.to_string(),
        stage_id: stage.stage_id.clone(),
        kind: kind.to_string(),
        label: format!("{} v{version}", stage.label),
        location: format!("film://{film_id}/{}/v{version}", stage.key),
        version,
        size_bytes: None,
        created_at: now,
    }
}
