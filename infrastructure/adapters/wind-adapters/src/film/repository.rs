//! SQLite rows for the Film Studio core.
//!
//! The repository only reads and writes rows; it never commits and never
//! decides lifecycle. `FilmStudio` owns transaction boundaries, pipeline
//! position bookkeeping and the JSON projections.

use rusqlite::OptionalExtension;
use wind_kernel::Timestamp;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct FilmRow {
    pub film_id: String,
    pub title: String,
    pub episode: Option<String>,
    pub description: String,
    pub duration_target_sec: u32,
    pub director_agent: Option<String>,
    pub render_status: String,
    pub edit_status: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StageRow {
    pub stage_id: String,
    pub film_id: String,
    pub position: u32,
    pub key: String,
    pub label: String,
    pub state: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub dependencies_json: String,
    pub retry_count: u32,
    pub review_status: String,
    pub reviewer: Option<String>,
    pub review_note: Option<String>,
    pub review_at: Option<Timestamp>,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArtifactRow {
    pub artifact_id: String,
    pub film_id: String,
    pub stage_id: String,
    pub kind: String,
    pub label: String,
    pub location: String,
    pub version: u32,
    pub size_bytes: Option<i64>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneRow {
    pub scene_id: String,
    pub film_id: String,
    pub position: u32,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub time_of_day: String,
    pub status: String,
    pub asset_ids_json: String,
    pub thumbnail_url: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShotRow {
    pub shot_id: String,
    pub film_id: String,
    pub scene_id: String,
    pub position: u32,
    pub label: String,
    pub description: String,
    pub camera_move: String,
    pub lens_mm: u32,
    pub frame_rate: u32,
    pub resolution: String,
    pub angle: String,
    pub duration_sec: f64,
    pub take_count: u32,
    pub selected_take: Option<u32>,
    pub status: String,
    pub render_url: Option<String>,
    pub preview_url: Option<String>,
    pub character_ids_json: String,
    pub environment_asset_id: Option<String>,
    pub lighting_preset: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CharacterRow {
    pub character_id: String,
    pub film_id: String,
    pub name: String,
    pub role: String,
    pub description: String,
    pub asset_id: Option<String>,
    pub thumbnail_url: Option<String>,
    pub voice: Option<String>,
    pub scenes_json: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelRow {
    pub panel_id: String,
    pub film_id: String,
    pub scene_id: String,
    pub shot_id: Option<String>,
    pub position: u32,
    pub caption: String,
    pub camera: String,
    pub notes: String,
    pub image_url: Option<String>,
    pub state: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentRow {
    pub film_id: String,
    pub doc_kind: String,
    pub doc_json: String,
    pub updated_at: Timestamp,
}

const FILM_COLUMNS: &str = "film_id, title, episode, description, duration_target_sec, \
                            director_agent, render_status, edit_status, created_at, updated_at";
const STAGE_COLUMNS: &str =
    "stage_id, film_id, position, key, label, state, agent_id, agent_name, \
                             dependencies_json, retry_count, review_status, reviewer, review_note, \
                             review_at, updated_at";
const ARTIFACT_COLUMNS: &str =
    "artifact_id, film_id, stage_id, kind, label, location, version, size_bytes, created_at";
const SCENE_COLUMNS: &str = "scene_id, film_id, position, slug, title, description, location, \
                             time_of_day, status, asset_ids_json, thumbnail_url, created_at, \
                             updated_at";
const SHOT_COLUMNS: &str =
    "shot_id, film_id, scene_id, position, label, description, camera_move, \
                            lens_mm, frame_rate, resolution, angle, duration_sec, take_count, \
                            selected_take, status, render_url, preview_url, character_ids_json, \
                            environment_asset_id, lighting_preset, created_at, updated_at";
const CHARACTER_COLUMNS: &str = "character_id, film_id, name, role, description, asset_id, \
                                 thumbnail_url, voice, scenes_json, created_at, updated_at";
const PANEL_COLUMNS: &str = "panel_id, film_id, scene_id, shot_id, position, caption, camera, \
                             notes, image_url, state, created_at, updated_at";

#[derive(Debug, Default, Clone, Copy)]
pub struct FilmRepository;

impl FilmRepository {
    /* ------------------------------------------------------------- films -- */

    pub fn insert_film(&self, tx: &WriteTx<'_>, row: &FilmRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO film_projects(film_id, title, episode, description,
                                           duration_target_sec, director_agent, render_status,
                                           edit_status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.film_id,
                    row.title,
                    row.episode,
                    row.description,
                    row.duration_target_sec as i64,
                    row.director_agent,
                    row.render_status,
                    row.edit_status,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get_film(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Option<FilmRow>, StorageError> {
        conn.raw()
            .query_row(
                &format!("SELECT {FILM_COLUMNS} FROM film_projects WHERE film_id = ?1"),
                rusqlite::params![film_id],
                map_film_row,
            )
            .optional()
            .map_err(StorageError::from)
    }

    pub fn list_films(&self, conn: &ReadConn<'_>) -> Result<Vec<FilmRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {FILM_COLUMNS} FROM film_projects ORDER BY updated_at DESC, film_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_film_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* ------------------------------------------------------------ stages -- */

    pub fn insert_stage(&self, tx: &WriteTx<'_>, row: &StageRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO production_stages(stage_id, film_id, position, key, label, state,
                                               agent_id, agent_name, dependencies_json, retry_count,
                                               review_status, reviewer, review_note, review_at,
                                               updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                rusqlite::params![
                    row.stage_id,
                    row.film_id,
                    row.position as i64,
                    row.key,
                    row.label,
                    row.state,
                    row.agent_id,
                    row.agent_name,
                    row.dependencies_json,
                    row.retry_count as i64,
                    row.review_status,
                    row.reviewer,
                    row.review_note,
                    row.review_at.map(|at| at.to_rfc3339_utc()),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Rewrite every mutable column of one stage. Used by all seven pipeline
    /// operations after `FilmStudio` computed the next row.
    pub fn update_stage(&self, tx: &WriteTx<'_>, row: &StageRow) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE production_stages
                 SET position = ?2, key = ?3, label = ?4, state = ?5, agent_id = ?6,
                     agent_name = ?7, dependencies_json = ?8, retry_count = ?9,
                     review_status = ?10, reviewer = ?11, review_note = ?12, review_at = ?13,
                     updated_at = ?14
                 WHERE stage_id = ?1",
                rusqlite::params![
                    row.stage_id,
                    row.position as i64,
                    row.key,
                    row.label,
                    row.state,
                    row.agent_id,
                    row.agent_name,
                    row.dependencies_json,
                    row.retry_count as i64,
                    row.review_status,
                    row.reviewer,
                    row.review_note,
                    row.review_at.map(|at| at.to_rfc3339_utc()),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)
    }

    pub fn set_stage_position(
        &self,
        tx: &WriteTx<'_>,
        stage_id: &str,
        position: u32,
    ) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE production_stages SET position = ?2 WHERE stage_id = ?1",
                rusqlite::params![stage_id, position as i64],
            )
            .map_err(StorageError::from)
    }

    pub fn delete_stage(&self, tx: &WriteTx<'_>, stage_id: &str) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "DELETE FROM production_stages WHERE stage_id = ?1",
                rusqlite::params![stage_id],
            )
            .map_err(StorageError::from)
    }

    pub fn list_stages(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<StageRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {STAGE_COLUMNS} FROM production_stages WHERE film_id = ?1
                 ORDER BY position, stage_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_stage_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /// Every stage in every film, ordered for the list projection (one query
    /// instead of N per project).
    pub fn list_all_stages(&self, conn: &ReadConn<'_>) -> Result<Vec<StageRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {STAGE_COLUMNS} FROM production_stages ORDER BY film_id, position"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_stage_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn get_stage(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
        stage_id: &str,
    ) -> Result<Option<StageRow>, StorageError> {
        conn.raw()
            .query_row(
                &format!(
                    "SELECT {STAGE_COLUMNS} FROM production_stages
                     WHERE film_id = ?1 AND stage_id = ?2"
                ),
                rusqlite::params![film_id, stage_id],
                map_stage_row,
            )
            .optional()
            .map_err(StorageError::from)
    }

    /* --------------------------------------------------------- artifacts -- */

    pub fn insert_artifact(&self, tx: &WriteTx<'_>, row: &ArtifactRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO stage_artifacts(artifact_id, film_id, stage_id, kind, label,
                                             location, version, size_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    row.artifact_id,
                    row.film_id,
                    row.stage_id,
                    row.kind,
                    row.label,
                    row.location,
                    row.version as i64,
                    row.size_bytes,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn delete_stage_artifacts(
        &self,
        tx: &WriteTx<'_>,
        stage_id: &str,
    ) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "DELETE FROM stage_artifacts WHERE stage_id = ?1",
                rusqlite::params![stage_id],
            )
            .map_err(StorageError::from)
    }

    pub fn list_artifacts(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<ArtifactRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {ARTIFACT_COLUMNS} FROM stage_artifacts WHERE film_id = ?1
                 ORDER BY created_at, artifact_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_artifact_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn list_artifacts_for_stage(
        &self,
        conn: &ReadConn<'_>,
        stage_id: &str,
    ) -> Result<Vec<ArtifactRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {ARTIFACT_COLUMNS} FROM stage_artifacts WHERE stage_id = ?1
                 ORDER BY created_at, artifact_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![stage_id], map_artifact_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* ------------------------------------------------------------ scenes -- */

    pub fn insert_scene(&self, tx: &WriteTx<'_>, row: &SceneRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO scenes(scene_id, film_id, position, slug, title, description,
                                    location, time_of_day, status, asset_ids_json, thumbnail_url,
                                    created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                rusqlite::params![
                    row.scene_id,
                    row.film_id,
                    row.position as i64,
                    row.slug,
                    row.title,
                    row.description,
                    row.location,
                    row.time_of_day,
                    row.status,
                    row.asset_ids_json,
                    row.thumbnail_url,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_scenes(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<SceneRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {SCENE_COLUMNS} FROM scenes WHERE film_id = ?1 ORDER BY position, scene_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_scene_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn list_all_scenes(&self, conn: &ReadConn<'_>) -> Result<Vec<SceneRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {SCENE_COLUMNS} FROM scenes ORDER BY film_id, position"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_scene_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* ------------------------------------------------------------- shots -- */

    pub fn insert_shot(&self, tx: &WriteTx<'_>, row: &ShotRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO shots(shot_id, film_id, scene_id, position, label, description,
                                   camera_move, lens_mm, frame_rate, resolution, angle, duration_sec,
                                   take_count, selected_take, status, render_url, preview_url,
                                   character_ids_json, environment_asset_id, lighting_preset,
                                   created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, ?18, ?19, ?20, ?21, ?22)",
                rusqlite::params![
                    row.shot_id,
                    row.film_id,
                    row.scene_id,
                    row.position as i64,
                    row.label,
                    row.description,
                    row.camera_move,
                    row.lens_mm as i64,
                    row.frame_rate as i64,
                    row.resolution,
                    row.angle,
                    row.duration_sec,
                    row.take_count as i64,
                    row.selected_take.map(|take| take as i64),
                    row.status,
                    row.render_url,
                    row.preview_url,
                    row.character_ids_json,
                    row.environment_asset_id,
                    row.lighting_preset,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// `scene_id = None` reads every shot of the film; a filter is an exact
    /// scene, not a prefix.
    pub fn list_shots(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
        scene_id: Option<&str>,
    ) -> Result<Vec<ShotRow>, StorageError> {
        match scene_id {
            Some(scene) => {
                let mut statement = conn
                    .raw()
                    .prepare(&format!(
                        "SELECT {SHOT_COLUMNS} FROM shots WHERE film_id = ?1 AND scene_id = ?2
                         ORDER BY position, shot_id"
                    ))
                    .map_err(StorageError::from)?;
                let rows = statement
                    .query_map(rusqlite::params![film_id, scene], map_shot_row)
                    .map_err(StorageError::from)?;
                collect(rows)
            }
            None => {
                let mut statement = conn
                    .raw()
                    .prepare(&format!(
                        "SELECT {SHOT_COLUMNS} FROM shots WHERE film_id = ?1
                         ORDER BY scene_id, position, shot_id"
                    ))
                    .map_err(StorageError::from)?;
                let rows = statement
                    .query_map(rusqlite::params![film_id], map_shot_row)
                    .map_err(StorageError::from)?;
                collect(rows)
            }
        }
    }

    pub fn list_all_shots(&self, conn: &ReadConn<'_>) -> Result<Vec<ShotRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {SHOT_COLUMNS} FROM shots ORDER BY film_id, scene_id, position"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_shot_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* -------------------------------------------------------- characters -- */

    pub fn insert_character(
        &self,
        tx: &WriteTx<'_>,
        row: &CharacterRow,
    ) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO characters(character_id, film_id, name, role, description, asset_id,
                                        thumbnail_url, voice, scenes_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    row.character_id,
                    row.film_id,
                    row.name,
                    row.role,
                    row.description,
                    row.asset_id,
                    row.thumbnail_url,
                    row.voice,
                    row.scenes_json,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_characters(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<CharacterRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {CHARACTER_COLUMNS} FROM characters WHERE film_id = ?1 ORDER BY name, character_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_character_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn list_all_characters(
        &self,
        conn: &ReadConn<'_>,
    ) -> Result<Vec<CharacterRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {CHARACTER_COLUMNS} FROM characters ORDER BY film_id, name"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_character_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* ------------------------------------------------ storyboard panels --- */

    pub fn insert_panel(&self, tx: &WriteTx<'_>, row: &PanelRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO storyboard_panels(panel_id, film_id, scene_id, shot_id, position,
                                               caption, camera, notes, image_url, state, created_at,
                                               updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                rusqlite::params![
                    row.panel_id,
                    row.film_id,
                    row.scene_id,
                    row.shot_id,
                    row.position as i64,
                    row.caption,
                    row.camera,
                    row.notes,
                    row.image_url,
                    row.state,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_panels(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<PanelRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {PANEL_COLUMNS} FROM storyboard_panels WHERE film_id = ?1
                 ORDER BY position, panel_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_panel_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* --------------------------------------------------------- documents -- */

    pub fn get_document(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
        doc_kind: &str,
    ) -> Result<Option<DocumentRow>, StorageError> {
        conn.raw()
            .query_row(
                "SELECT film_id, doc_kind, doc_json, updated_at FROM film_documents
                 WHERE film_id = ?1 AND doc_kind = ?2",
                rusqlite::params![film_id, doc_kind],
                map_document_row,
            )
            .optional()
            .map_err(StorageError::from)
    }

    pub fn upsert_document(&self, tx: &WriteTx<'_>, row: &DocumentRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO film_documents(film_id, doc_kind, doc_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(film_id, doc_kind)
                 DO UPDATE SET doc_json = excluded.doc_json, updated_at = excluded.updated_at",
                rusqlite::params![
                    row.film_id,
                    row.doc_kind,
                    row.doc_json,
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }
}

/* ------------------------------------------------------------------ mappers -- */

fn collect<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> Result<Vec<T>, StorageError> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)?);
    }
    Ok(out)
}

fn map_film_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FilmRow> {
    Ok(FilmRow {
        film_id: row.get(0)?,
        title: row.get(1)?,
        episode: row.get(2)?,
        description: row.get(3)?,
        duration_target_sec: row.get::<_, i64>(4)? as u32,
        director_agent: row.get(5)?,
        render_status: row.get(6)?,
        edit_status: row.get(7)?,
        created_at: parse_timestamp(row.get(8)?)?,
        updated_at: parse_timestamp(row.get(9)?)?,
    })
}

fn map_stage_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StageRow> {
    Ok(StageRow {
        stage_id: row.get(0)?,
        film_id: row.get(1)?,
        position: row.get::<_, i64>(2)? as u32,
        key: row.get(3)?,
        label: row.get(4)?,
        state: row.get(5)?,
        agent_id: row.get(6)?,
        agent_name: row.get(7)?,
        dependencies_json: row.get(8)?,
        retry_count: row.get::<_, i64>(9)? as u32,
        review_status: row.get(10)?,
        reviewer: row.get(11)?,
        review_note: row.get(12)?,
        review_at: row
            .get::<_, Option<String>>(13)?
            .map(parse_timestamp)
            .transpose()?,
        updated_at: parse_timestamp(row.get(14)?)?,
    })
}

fn map_artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRow> {
    Ok(ArtifactRow {
        artifact_id: row.get(0)?,
        film_id: row.get(1)?,
        stage_id: row.get(2)?,
        kind: row.get(3)?,
        label: row.get(4)?,
        location: row.get(5)?,
        version: row.get::<_, i64>(6)? as u32,
        size_bytes: row.get(7)?,
        created_at: parse_timestamp(row.get(8)?)?,
    })
}

fn map_scene_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SceneRow> {
    Ok(SceneRow {
        scene_id: row.get(0)?,
        film_id: row.get(1)?,
        position: row.get::<_, i64>(2)? as u32,
        slug: row.get(3)?,
        title: row.get(4)?,
        description: row.get(5)?,
        location: row.get(6)?,
        time_of_day: row.get(7)?,
        status: row.get(8)?,
        asset_ids_json: row.get(9)?,
        thumbnail_url: row.get(10)?,
        created_at: parse_timestamp(row.get(11)?)?,
        updated_at: parse_timestamp(row.get(12)?)?,
    })
}

fn map_shot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ShotRow> {
    Ok(ShotRow {
        shot_id: row.get(0)?,
        film_id: row.get(1)?,
        scene_id: row.get(2)?,
        position: row.get::<_, i64>(3)? as u32,
        label: row.get(4)?,
        description: row.get(5)?,
        camera_move: row.get(6)?,
        lens_mm: row.get::<_, i64>(7)? as u32,
        frame_rate: row.get::<_, i64>(8)? as u32,
        resolution: row.get(9)?,
        angle: row.get(10)?,
        duration_sec: row.get(11)?,
        take_count: row.get::<_, i64>(12)? as u32,
        selected_take: row.get::<_, Option<i64>>(13)?.map(|take| take as u32),
        status: row.get(14)?,
        render_url: row.get(15)?,
        preview_url: row.get(16)?,
        character_ids_json: row.get(17)?,
        environment_asset_id: row.get(18)?,
        lighting_preset: row.get(19)?,
        created_at: parse_timestamp(row.get(20)?)?,
        updated_at: parse_timestamp(row.get(21)?)?,
    })
}

fn map_character_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CharacterRow> {
    Ok(CharacterRow {
        character_id: row.get(0)?,
        film_id: row.get(1)?,
        name: row.get(2)?,
        role: row.get(3)?,
        description: row.get(4)?,
        asset_id: row.get(5)?,
        thumbnail_url: row.get(6)?,
        voice: row.get(7)?,
        scenes_json: row.get(8)?,
        created_at: parse_timestamp(row.get(9)?)?,
        updated_at: parse_timestamp(row.get(10)?)?,
    })
}

fn map_panel_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PanelRow> {
    Ok(PanelRow {
        panel_id: row.get(0)?,
        film_id: row.get(1)?,
        scene_id: row.get(2)?,
        shot_id: row.get(3)?,
        position: row.get::<_, i64>(4)? as u32,
        caption: row.get(5)?,
        camera: row.get(6)?,
        notes: row.get(7)?,
        image_url: row.get(8)?,
        state: row.get(9)?,
        created_at: parse_timestamp(row.get(10)?)?,
        updated_at: parse_timestamp(row.get(11)?)?,
    })
}

fn map_document_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DocumentRow> {
    Ok(DocumentRow {
        film_id: row.get(0)?,
        doc_kind: row.get(1)?,
        doc_json: row.get(2)?,
        updated_at: parse_timestamp(row.get(3)?)?,
    })
}

fn parse_timestamp(value: String) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}
