//! `UnrealSceneManifest`: the durable provenance record of one FILM-ACCEPT-01
//! render (WP11.6).
//!
//! It binds the brief digest, the Meshy asset/task provenance, the Blender file
//! hashes, the imported Unreal asset paths, the pinned Level Sequence revision,
//! every shot with its camera/frames/clip hash, the render settings and the
//! master MP4 SHA-256. It can never claim a master it cannot re-hash, and it
//! records how many paid upstream assets the render recreated (always zero).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::checksum::sha256_file;
use crate::error::UnrealError;
use crate::render::RenderSettings;
use crate::sequence::{now_ms, LevelSequenceRevision};

/// Current manifest schema version.
pub const UNREAL_SCENE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// One rendered shot as recorded in the scene manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotManifestEntry {
    pub shot_id: String,
    pub revision: u32,
    pub camera_name: String,
    pub focal_length_mm: f32,
    pub frame_start: u32,
    pub frame_end: u32,
    pub duration_frames: u32,
    /// Forward-slash relative path of the rendered clip.
    pub clip_path: String,
    pub clip_sha256: String,
}

impl ShotManifestEntry {
    /// Build an entry from a shot definition and its encoded clip.
    pub fn from_shot(
        shot: &crate::sequence::ShotDefinition,
        clip_path: impl Into<String>,
        clip_sha256: impl Into<String>,
    ) -> Self {
        Self {
            shot_id: shot.shot_id.clone(),
            revision: 1,
            camera_name: shot.camera.camera_name.clone(),
            focal_length_mm: shot.camera.focal_length_mm,
            frame_start: shot.camera.start_frame,
            frame_end: shot.camera.end_frame,
            duration_frames: shot.duration_frames(),
            clip_path: clip_path.into(),
            clip_sha256: clip_sha256.into(),
        }
    }
}

/// The complete Unreal cinematic scene manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealSceneManifest {
    pub schema_version: u32,
    pub scene_id: String,
    /// Digest of the approved brief/style reference.
    pub brief_digest: String,
    pub meshy_asset_ids: Vec<String>,
    pub meshy_task_ids: Vec<String>,
    pub blender_file_hashes: Vec<String>,
    pub unreal_asset_paths: Vec<String>,
    pub sequence_id: String,
    pub sequence_revision: u32,
    pub sequence_sha256: String,
    pub shots: Vec<ShotManifestEntry>,
    pub render_settings: RenderSettings,
    /// Forward-slash relative path of the master MP4 under the artifact root.
    pub master_path: String,
    pub master_sha256: String,
    pub master_duration_ms: u64,
    /// Paid upstream assets recreated during render (AC21: must be zero).
    pub asset_creations: usize,
    pub created_at_ms: i64,
}

impl UnrealSceneManifest {
    /// Re-hash the master MP4 on disk and compare with the recorded checksum.
    pub fn verify_master(&self, root: &Path) -> Result<(), UnrealError> {
        let path = root.join(&self.master_path);
        if !path.is_file() {
            return Err(UnrealError::Io {
                message: format!("master {} is missing on disk", path.display()),
            });
        }
        let actual = sha256_file(&path)?;
        if actual == self.master_sha256 {
            Ok(())
        } else {
            Err(UnrealError::Io {
                message: format!(
                    "master {} failed integrity: expected {} found {actual}",
                    self.master_path, self.master_sha256
                ),
            })
        }
    }

    /// Confirm the manifest describes the given pinned sequence revision.
    pub fn verify_sequence(&self, revision: &LevelSequenceRevision) -> Result<(), UnrealError> {
        if revision.revision != self.sequence_revision {
            return Err(UnrealError::Invalid(format!(
                "manifest pins revision {} but the sequence is at {}",
                self.sequence_revision, revision.revision
            )));
        }
        let actual = revision.sha256()?;
        if actual == self.sequence_sha256 {
            Ok(())
        } else {
            Err(UnrealError::Invalid(format!(
                "sequence hash mismatch: expected {} found {actual}",
                self.sequence_sha256
            )))
        }
    }

    /// AC21: no paid upstream asset may be recreated by the render path.
    pub fn recreated_no_paid_assets(&self) -> bool {
        self.asset_creations == 0
    }

    pub fn total_frames(&self) -> u32 {
        self.shots.iter().map(|shot| shot.duration_frames).sum()
    }

    pub fn created_now() -> i64 {
        now_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::{CameraCut, ShotDefinition, Transform};

    fn shot() -> ShotDefinition {
        ShotDefinition::new(
            "shot_01",
            CameraCut {
                index: 0,
                camera_name: "CamA".to_string(),
                focal_length_mm: 35.0,
                aperture: 2.8,
                transform: Transform::identity(),
                start_frame: 1,
                end_frame: 30,
            },
            60,
            vec![],
        )
        .unwrap()
    }

    #[test]
    fn a_manifest_entry_is_built_from_a_shot() {
        let entry = ShotManifestEntry::from_shot(&shot(), "clips/shot_01.mp4", "a".repeat(64));
        assert_eq!(entry.duration_frames, 30);
        assert_eq!(entry.frame_start, 1);
        assert_eq!(entry.frame_end, 30);
    }
}
