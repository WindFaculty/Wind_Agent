//! Level Sequence truth: shots, camera cuts and pinned revisions (WP11.3).
//!
//! A `LevelSequenceRevision` is written once. Editing a shot never mutates a
//! stored revision: it creates a child revision with `parent_revision` set, so
//! the exact sequence a render was produced from stays reproducible.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::checksum::sha256_hex;
use crate::error::UnrealError;
use crate::render::FrameRange;

/// The pilot's default cinematic frame rate.
pub const CINEMATIC_FPS: u32 = 60;

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// A camera/actor transform in Unreal world units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub location: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Transform {
    pub fn identity() -> Self {
        Self {
            location: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

/// One camera cut: a camera and the frame range it is active for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCut {
    /// Zero-based cut index in the sequence.
    pub index: u32,
    pub camera_name: String,
    pub focal_length_mm: f32,
    #[serde(default = "default_aperture")]
    pub aperture: f32,
    pub transform: Transform,
    /// Inclusive first frame.
    pub start_frame: u32,
    /// Inclusive last frame.
    pub end_frame: u32,
}

fn default_aperture() -> f32 {
    2.8
}

impl CameraCut {
    pub fn duration_frames(&self) -> u32 {
        self.end_frame.saturating_sub(self.start_frame) + 1
    }

    pub fn frame_range(&self) -> FrameRange {
        FrameRange {
            start: self.start_frame,
            end: self.end_frame,
        }
    }

    pub fn validate(&self) -> Result<(), UnrealError> {
        if self.camera_name.trim().is_empty() {
            return Err(UnrealError::Invalid(
                "camera cut has no camera name".to_string(),
            ));
        }
        if self.focal_length_mm <= 0.0 {
            return Err(UnrealError::Invalid(format!(
                "camera {} has a non-positive focal length",
                self.camera_name
            )));
        }
        if self.end_frame < self.start_frame {
            return Err(UnrealError::Invalid(format!(
                "camera {} ends before it starts",
                self.camera_name
            )));
        }
        Ok(())
    }
}

/// A lighting preset applied to the sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightingPreset {
    pub name: String,
    pub intensity: f32,
    pub color: [f32; 3],
}

/// One dialogue/audio track span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueTrack {
    pub track: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub text: String,
}

/// One shot: a camera cut plus the assets it renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotDefinition {
    pub shot_id: String,
    pub camera: CameraCut,
    pub fps: u32,
    /// Unreal content paths consumed by this shot.
    pub assets: Vec<String>,
}

impl ShotDefinition {
    pub fn new(
        shot_id: impl Into<String>,
        camera: CameraCut,
        fps: u32,
        assets: Vec<String>,
    ) -> Result<Self, UnrealError> {
        let shot = Self {
            shot_id: shot_id.into(),
            camera,
            fps,
            assets,
        };
        shot.validate()?;
        Ok(shot)
    }

    pub fn validate(&self) -> Result<(), UnrealError> {
        if self.shot_id.trim().is_empty() {
            return Err(UnrealError::Invalid("shot has no id".to_string()));
        }
        if self.fps == 0 {
            return Err(UnrealError::Invalid(format!(
                "shot {} has zero fps",
                self.shot_id
            )));
        }
        self.camera.validate()
    }

    pub fn frame_range(&self) -> FrameRange {
        self.camera.frame_range()
    }

    pub fn duration_frames(&self) -> u32 {
        self.camera.duration_frames()
    }

    pub fn duration_seconds(&self) -> f64 {
        f64::from(self.duration_frames()) / f64::from(self.fps)
    }
}

/// A pinned revision of a Level Sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LevelSequenceRevision {
    pub sequence_id: String,
    pub revision: u32,
    pub parent_revision: Option<u32>,
    pub fps: u32,
    pub shots: Vec<ShotDefinition>,
    pub lighting: Vec<LightingPreset>,
    pub dialogue: Vec<DialogueTrack>,
    pub created_at_ms: i64,
}

impl LevelSequenceRevision {
    pub fn new(
        sequence_id: impl Into<String>,
        revision: u32,
        fps: u32,
        shots: Vec<ShotDefinition>,
        lighting: Vec<LightingPreset>,
        dialogue: Vec<DialogueTrack>,
        created_at_ms: i64,
    ) -> Result<Self, UnrealError> {
        let revision = Self {
            sequence_id: sequence_id.into(),
            revision,
            parent_revision: None,
            fps,
            shots,
            lighting,
            dialogue,
            created_at_ms,
        };
        revision.validate()?;
        Ok(revision)
    }

    pub fn validate(&self) -> Result<(), UnrealError> {
        if self.sequence_id.trim().is_empty() {
            return Err(UnrealError::Invalid("sequence has no id".to_string()));
        }
        if self.revision == 0 {
            return Err(UnrealError::Invalid(
                "sequence revision must be >= 1".to_string(),
            ));
        }
        if self.fps == 0 {
            return Err(UnrealError::Invalid("sequence has zero fps".to_string()));
        }
        if self.shots.is_empty() {
            return Err(UnrealError::Invalid("sequence has no shots".to_string()));
        }
        let mut previous_end = 0u32;
        for (index, shot) in self.shots.iter().enumerate() {
            shot.validate()?;
            if index > 0 && shot.frame_range().start <= previous_end {
                return Err(UnrealError::Invalid(format!(
                    "shot {} overlaps the previous shot",
                    shot.shot_id
                )));
            }
            previous_end = shot.frame_range().end;
        }
        Ok(())
    }

    pub fn shot(&self, shot_id: &str) -> Option<&ShotDefinition> {
        self.shots.iter().find(|shot| shot.shot_id == shot_id)
    }

    pub fn camera_cuts(&self) -> Vec<&CameraCut> {
        let mut cuts: Vec<&CameraCut> = self.shots.iter().map(|shot| &shot.camera).collect();
        cuts.sort_by_key(|cut| cut.start_frame);
        cuts
    }

    pub fn total_frames(&self) -> u32 {
        self.shots.iter().map(ShotDefinition::duration_frames).sum()
    }

    pub fn total_duration_seconds(&self) -> f64 {
        self.shots
            .iter()
            .map(ShotDefinition::duration_seconds)
            .sum()
    }

    /// Stable identity of the exact revision (canonical JSON SHA-256).
    pub fn sha256(&self) -> Result<String, UnrealError> {
        let json =
            serde_json::to_string(self).map_err(|error| UnrealError::Invalid(error.to_string()))?;
        Ok(sha256_hex(json.as_bytes()))
    }

    /// Build the next revision from an explicit shot/lighting/dialogue change.
    pub fn next_revision(
        &self,
        shots: Vec<ShotDefinition>,
        lighting: Vec<LightingPreset>,
        dialogue: Vec<DialogueTrack>,
        at_ms: i64,
    ) -> Result<Self, UnrealError> {
        Self::new(
            self.sequence_id.clone(),
            self.revision + 1,
            self.fps,
            shots,
            lighting,
            dialogue,
            at_ms,
        )
        .map(|mut next| {
            next.parent_revision = Some(self.revision);
            next
        })
    }
}

/// A sequence that pins one revision at a time and never edits it in place.
#[derive(Debug, Clone)]
pub struct LevelSequence {
    sequence_id: String,
    pinned: u32,
    revisions: BTreeMap<u32, LevelSequenceRevision>,
}

impl LevelSequence {
    /// Open a sequence with an initial revision, which becomes pinned.
    pub fn new(initial: LevelSequenceRevision) -> Result<Self, UnrealError> {
        initial.validate()?;
        let pinned = initial.revision;
        let sequence_id = initial.sequence_id.clone();
        let mut revisions = BTreeMap::new();
        revisions.insert(pinned, initial);
        Ok(Self {
            sequence_id,
            pinned,
            revisions,
        })
    }

    pub fn sequence_id(&self) -> &str {
        &self.sequence_id
    }

    pub fn pinned_revision(&self) -> u32 {
        self.pinned
    }

    pub fn pinned(&self) -> &LevelSequenceRevision {
        self.revisions
            .get(&self.pinned)
            .expect("the pinned revision is always present")
    }

    pub fn revision(&self, revision: u32) -> Option<&LevelSequenceRevision> {
        self.revisions.get(&revision)
    }

    pub fn revisions(&self) -> impl Iterator<Item = &LevelSequenceRevision> {
        self.revisions.values()
    }

    /// Pin an existing revision without modifying it.
    pub fn pin(&mut self, revision: u32) -> Result<(), UnrealError> {
        if self.revisions.contains_key(&revision) {
            self.pinned = revision;
            Ok(())
        } else {
            Err(UnrealError::Invalid(format!(
                "sequence {} has no revision {revision}",
                self.sequence_id
            )))
        }
    }

    /// Create and pin a child revision built by `mutate` from the pinned one.
    pub fn revise_with(
        &mut self,
        at_ms: i64,
        mutate: impl FnOnce(&mut LevelSequenceRevision),
    ) -> Result<u32, UnrealError> {
        let mut next = self.pinned().clone();
        next.parent_revision = Some(self.pinned);
        next.revision = self.pinned + 1;
        next.created_at_ms = at_ms;
        mutate(&mut next);
        next.validate()?;
        let number = next.revision;
        self.revisions.insert(number, next);
        self.pinned = number;
        Ok(number)
    }

    /// Refuse an in-place edit of a pinned revision, by construction.
    pub fn mutate_pinned(
        &mut self,
        _mutate: impl FnOnce(&mut LevelSequenceRevision),
    ) -> Result<(), UnrealError> {
        Err(UnrealError::FrozenRevision {
            revision: self.pinned,
            reason: "a pinned revision is immutable; create a child revision".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(index: u32, name: &str, start: u32, end: u32, focal: f32) -> CameraCut {
        CameraCut {
            index,
            camera_name: name.to_string(),
            focal_length_mm: focal,
            aperture: 2.8,
            transform: Transform::identity(),
            start_frame: start,
            end_frame: end,
        }
    }

    fn three_shot_revision() -> LevelSequenceRevision {
        let shots = vec![
            ShotDefinition::new("shot_01", camera(0, "CamA", 1, 30, 35.0), 60, vec![]).unwrap(),
            ShotDefinition::new("shot_02", camera(1, "CamB", 31, 90, 50.0), 60, vec![]).unwrap(),
            ShotDefinition::new("shot_03", camera(2, "CamC", 91, 120, 24.0), 60, vec![]).unwrap(),
        ];
        LevelSequenceRevision::new("seq_film", 1, 60, shots, vec![], vec![], 1).unwrap()
    }

    #[test]
    fn a_revision_round_trips_and_hashes_stably() {
        let revision = three_shot_revision();
        let json = serde_json::to_string(&revision).unwrap();
        let parsed: LevelSequenceRevision = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, revision);
        assert_eq!(parsed.sha256().unwrap(), revision.sha256().unwrap());
        assert_eq!(revision.camera_cuts().len(), 3);
        assert_eq!(revision.total_frames(), 120);
    }

    #[test]
    fn revising_never_mutates_the_pinned_revision() {
        let mut sequence = LevelSequence::new(three_shot_revision()).unwrap();
        let before = sequence.pinned().sha256().unwrap();
        let number = sequence
            .revise_with(2, |revision| {
                revision.shots[2].camera.focal_length_mm = 85.0;
            })
            .unwrap();
        assert_eq!(number, 2);
        assert_eq!(sequence.revision(1).unwrap().sha256().unwrap(), before);
        assert_eq!(
            sequence
                .revision(1)
                .unwrap()
                .shot("shot_03")
                .unwrap()
                .camera
                .focal_length_mm,
            24.0
        );
        assert_eq!(
            sequence
                .pinned()
                .shot("shot_03")
                .unwrap()
                .camera
                .focal_length_mm,
            85.0
        );
        assert_eq!(sequence.pinned().parent_revision, Some(1));
    }

    #[test]
    fn an_in_place_edit_of_a_pinned_revision_is_refused() {
        let mut sequence = LevelSequence::new(three_shot_revision()).unwrap();
        let error = sequence
            .mutate_pinned(|revision| revision.fps = 24)
            .unwrap_err();
        assert_eq!(error.code(), "UNREAL_FROZEN_REVISION");
        assert_eq!(sequence.pinned().fps, 60);
    }
}
