//! `BlenderAssetManifest`: the durable provenance record of one normalized and
//! exported asset revision.
//!
//! It binds the source asset, the pinned Blender version, the `.blend`
//! revisions, every produced artifact with its SHA-256, the scene inspection
//! report, the interchange exports and the AC20 effect classification. It can
//! never claim completion while an AC20 defect is open.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::BlenderError;
use crate::hash::sha256_file;
use crate::scene::SceneInspectionReport;

/// Current manifest schema version.
pub const BLENDER_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// What role one manifest file plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlenderFileRole {
    /// The original asset imported into Blender (GLB/OBJ/FBX).
    SourceAsset,
    /// A saved `.blend` revision.
    BlendRevision,
    /// A scene inspection JSON report.
    Inspection,
    /// A rendered thumbnail.
    Thumbnail,
    /// An interchange export (GLB/FBX).
    Export,
}

impl BlenderFileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            BlenderFileRole::SourceAsset => "source_asset",
            BlenderFileRole::BlendRevision => "blend_revision",
            BlenderFileRole::Inspection => "inspection",
            BlenderFileRole::Thumbnail => "thumbnail",
            BlenderFileRole::Export => "export",
        }
    }
}

/// One produced file with its integrity checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlenderArtifact {
    pub role: BlenderFileRole,
    /// Forward-slash relative path under the manifest root.
    pub relative_path: String,
    pub sha256: String,
    pub bytes: u64,
    /// Interchange format label (`glb`/`fbx`), when the role is `Export`.
    #[serde(default)]
    pub format: Option<String>,
}

impl BlenderArtifact {
    /// Re-hash the on-disk bytes and compare with the recorded checksum.
    pub fn verify(&self, root: &Path) -> Result<(), BlenderError> {
        let path = root.join(&self.relative_path);
        if !path.is_file() {
            return Err(BlenderError::Io {
                message: format!("artifact {} is missing on disk", path.display()),
            });
        }
        let actual = sha256_file(&path)?;
        if actual == self.sha256 {
            Ok(())
        } else {
            Err(BlenderError::Io {
                message: format!(
                    "artifact {} failed integrity: expected {} found {actual}",
                    self.relative_path, self.sha256
                ),
            })
        }
    }
}

/// One saved `.blend` revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendRevision {
    pub revision: u32,
    pub relative_path: String,
    pub sha256: String,
    pub created_at_ms: i64,
}

/// Provenance of the source asset this manifest normalizes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAsset {
    /// `meshy`, `local`, `fixture`, ...
    pub provider: String,
    pub name: String,
    pub relative_path: String,
    pub sha256: String,
}

/// The complete Blender asset manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlenderAssetManifest {
    pub schema_version: u32,
    pub asset_id: String,
    pub operation_id: String,
    /// Pinned Blender version, e.g. `4.5.12 LTS`.
    pub blender_version: String,
    pub source: SourceAsset,
    pub blend_revisions: Vec<BlendRevision>,
    pub artifacts: Vec<BlenderArtifact>,
    pub inspection: SceneInspectionReport,
    /// `glb`, `fbx`, ... exported for Unreal.
    pub exchange_formats: Vec<String>,
    /// AC20: whether the asset may be reported as complete.
    pub complete: bool,
    /// AC20: blocking defects; non-empty implies `complete == false`.
    pub defects: Vec<String>,
    pub created_at_ms: i64,
}

impl BlenderAssetManifest {
    /// Re-verify every artifact's SHA-256 against the on-disk bytes.
    pub fn verify_artifacts(&self, root: &Path) -> Result<(), BlenderError> {
        for artifact in &self.artifacts {
            artifact.verify(root)?;
        }
        Ok(())
    }

    /// The export artifact for one format, if present.
    pub fn export(&self, format: &str) -> Option<&BlenderArtifact> {
        self.artifacts.iter().find(|artifact| {
            artifact.role == BlenderFileRole::Export && artifact.format.as_deref() == Some(format)
        })
    }

    /// The latest blend revision.
    pub fn latest_revision(&self) -> Option<&BlendRevision> {
        self.blend_revisions
            .iter()
            .max_by_key(|revision| revision.revision)
    }

    /// AC20: completion is refused while any defect is open. This method is the
    /// single place the invariant is re-checked, so a caller cannot flip the
    /// field by hand and still pass.
    pub fn is_complete(&self) -> bool {
        self.complete && self.defects.is_empty()
    }
}

/// Build a file record by hashing `path` and relating it to `root`.
pub fn artifact_for(
    root: &Path,
    path: &Path,
    role: BlenderFileRole,
    format: Option<String>,
) -> Result<BlenderArtifact, BlenderError> {
    let relative = relative_path(root, path)?;
    let sha256 = sha256_file(path)?;
    let bytes = std::fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|error| BlenderError::Io {
            message: format!("cannot stat {}: {error}", path.display()),
        })?;
    Ok(BlenderArtifact {
        role,
        relative_path: relative,
        sha256,
        bytes,
        format,
    })
}

/// Forward-slash relative path of `path` under `root`.
pub fn relative_path(root: &Path, path: &Path) -> Result<String, BlenderError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| BlenderError::Io {
            message: format!(
                "{} is not under the manifest root {}",
                path.display(),
                root.display()
            ),
        })?;
    Ok(relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_with_defects_is_never_complete() {
        let manifest = BlenderAssetManifest {
            schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
            asset_id: "asset_1".to_string(),
            operation_id: "op_1".to_string(),
            blender_version: "4.5.12 LTS".to_string(),
            source: SourceAsset {
                provider: "local".to_string(),
                name: "cube.glb".to_string(),
                relative_path: "source/cube.glb".to_string(),
                sha256: "0".to_string(),
            },
            blend_revisions: vec![],
            artifacts: vec![],
            inspection: SceneInspectionReport::empty(),
            exchange_formats: vec![],
            complete: true,
            defects: vec!["texture missing".to_string()],
            created_at_ms: 1,
        };
        assert!(!manifest.is_complete());
    }

    #[test]
    fn relative_paths_use_forward_slashes() {
        let root = Path::new("C:/work");
        let path = Path::new("C:/work/assets/cube.glb");
        assert_eq!(relative_path(root, path).unwrap(), "assets/cube.glb");
    }
}
