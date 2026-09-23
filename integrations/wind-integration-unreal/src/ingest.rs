//! Ingest WP10 Blender and WP09 Meshy manifests into an Unreal project layout
//! (WP11.2).
//!
//! The cinematic content layout is
//! `/Game/Cinematics/Shots/<shot_id>/{Meshes,Textures,Materials}`. Ingest maps
//! every mesh, texture and material and refuses to report `complete` when a
//! texture is missing or the upstream manifest already carries a defect — the
//! same no-false-completion rule AC20 enforces for Blender.

use serde::{Deserialize, Serialize};

use wind_integration_blender::{BlenderAssetManifest, BlenderFileRole};
use wind_integration_meshy::{AssetFileRole, AssetManifest};

use crate::error::UnrealError;

/// Root of the cinematic content tree in the Unreal project.
pub const CINEMATIC_CONTENT_ROOT: &str = "/Game/Cinematics/Shots";

/// The kind of Unreal asset an ingest produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrealAssetKind {
    StaticMesh,
    SkeletalMesh,
    Texture,
    Material,
}

impl UnrealAssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UnrealAssetKind::StaticMesh => "static_mesh",
            UnrealAssetKind::SkeletalMesh => "skeletal_mesh",
            UnrealAssetKind::Texture => "texture",
            UnrealAssetKind::Material => "material",
        }
    }
}

/// One asset placed in the Unreal project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealAssetRef {
    pub unreal_path: String,
    pub kind: UnrealAssetKind,
    /// The upstream asset id (`asset_id` / Blender object name).
    pub source_asset_id: String,
    /// SHA-256 of the source file, when known.
    pub sha256: String,
    pub bytes: u64,
}

/// One material and the textures bound to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialBinding {
    pub unreal_path: String,
    pub name: String,
    pub textures: Vec<String>,
}

/// The result of ingesting one shot's assets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotAssetImport {
    pub shot_id: String,
    pub asset_id: String,
    pub provider: String,
    /// Chosen interchange format (`glb`/`fbx`).
    pub interchange: String,
    pub source_sha256: String,
    pub assets: Vec<UnrealAssetRef>,
    pub materials: Vec<MaterialBinding>,
    pub complete: bool,
    pub defects: Vec<String>,
}

impl ShotAssetImport {
    /// AC20-style refusal: never report an incomplete ingest as ready.
    pub fn require_complete(&self) -> Result<(), UnrealError> {
        if self.complete && self.defects.is_empty() {
            Ok(())
        } else {
            Err(UnrealError::IncompleteAsset(format!(
                "{}: {}",
                self.shot_id,
                self.defects.join("; ")
            )))
        }
    }

    pub fn assets_of(&self, kind: UnrealAssetKind) -> Vec<&UnrealAssetRef> {
        self.assets
            .iter()
            .filter(|asset| asset.kind == kind)
            .collect()
    }

    pub fn unreal_paths(&self) -> Vec<String> {
        self.assets
            .iter()
            .map(|asset| asset.unreal_path.clone())
            .collect()
    }
}

fn shot_root(content_root: &str, shot_id: &str) -> String {
    format!("{}/{shot_id}", content_root.trim_end_matches('/'))
}

/// Ingest a WP10 `BlenderAssetManifest` into the Unreal project layout.
pub fn ingest_shot_from_blender(
    shot_id: &str,
    manifest: &BlenderAssetManifest,
    content_root: &str,
) -> Result<ShotAssetImport, UnrealError> {
    let root = shot_root(content_root, shot_id);
    let mut assets = Vec::new();
    let mut defects = manifest.defects.clone();

    let (interchange, export_sha, export_bytes) = match manifest.export("glb") {
        Some(artifact) => ("glb".to_string(), artifact.sha256.clone(), artifact.bytes),
        None => match manifest.export("fbx") {
            Some(artifact) => ("fbx".to_string(), artifact.sha256.clone(), artifact.bytes),
            None => {
                defects.push("MISSING_EXPORT".to_string());
                (String::new(), manifest.source.sha256.clone(), 0)
            }
        },
    };

    for object in manifest.inspection.mesh_objects() {
        let kind = if object.kind.eq_ignore_ascii_case("MESH") {
            UnrealAssetKind::StaticMesh
        } else {
            UnrealAssetKind::SkeletalMesh
        };
        assets.push(UnrealAssetRef {
            unreal_path: format!("{root}/Meshes/{}", object.name),
            kind,
            source_asset_id: object.name.clone(),
            sha256: export_sha.clone(),
            bytes: export_bytes,
        });
    }
    if manifest.inspection.mesh_objects().is_empty() {
        defects.push("NO_MESH".to_string());
    }

    for texture in &manifest.inspection.textures {
        if texture.is_missing_on_disk() {
            defects.push(format!("MISSING_TEXTURE: {}", texture.name));
            continue;
        }
        assets.push(UnrealAssetRef {
            unreal_path: format!("{root}/Textures/{}", texture.name),
            kind: UnrealAssetKind::Texture,
            source_asset_id: texture.name.clone(),
            sha256: String::new(),
            bytes: 0,
        });
    }

    let mut materials = Vec::new();
    for material in &manifest.inspection.materials {
        let unreal_path = format!("{root}/Materials/{}", material.name);
        for texture in &material.textures {
            let present = assets.iter().any(|asset| {
                asset.kind == UnrealAssetKind::Texture && asset.source_asset_id == *texture
            });
            if !present {
                defects.push(format!(
                    "MISSING_MATERIAL_TEXTURE: {}.{texture}",
                    material.name
                ));
            }
        }
        materials.push(MaterialBinding {
            unreal_path,
            name: material.name.clone(),
            textures: material.textures.clone(),
        });
    }

    defects.sort();
    defects.dedup();
    Ok(ShotAssetImport {
        shot_id: shot_id.to_string(),
        asset_id: manifest.asset_id.clone(),
        provider: manifest.source.provider.clone(),
        interchange,
        source_sha256: manifest.source.sha256.clone(),
        complete: manifest.is_complete() && defects.is_empty(),
        assets,
        materials,
        defects,
    })
}

/// Ingest a WP09 Meshy `AssetManifest` model file into the Unreal project.
pub fn ingest_shot_from_meshy(
    shot_id: &str,
    manifest: &AssetManifest,
    content_root: &str,
) -> Result<ShotAssetImport, UnrealError> {
    let root = shot_root(content_root, shot_id);
    let mut assets = Vec::new();
    let mut defects = Vec::new();
    let mut source_sha = String::new();
    let mut export_bytes = 0u64;

    for file in &manifest.files {
        match file.role {
            AssetFileRole::Model => {
                assets.push(UnrealAssetRef {
                    unreal_path: format!("{root}/Meshes/{}", manifest.asset_id),
                    kind: UnrealAssetKind::StaticMesh,
                    source_asset_id: manifest.asset_id.clone(),
                    sha256: file.sha256.clone(),
                    bytes: file.bytes,
                });
                source_sha = file.sha256.clone();
                export_bytes = file.bytes;
            }
            AssetFileRole::Texture => assets.push(UnrealAssetRef {
                unreal_path: format!("{root}/Textures/{}", manifest.asset_id),
                kind: UnrealAssetKind::Texture,
                source_asset_id: manifest.asset_id.clone(),
                sha256: file.sha256.clone(),
                bytes: file.bytes,
            }),
            AssetFileRole::Thumbnail => {}
        }
    }
    if assets
        .iter()
        .all(|asset| asset.kind != UnrealAssetKind::StaticMesh)
    {
        defects.push("NO_MESH".to_string());
    }
    let _ = export_bytes;

    Ok(ShotAssetImport {
        shot_id: shot_id.to_string(),
        asset_id: manifest.asset_id.clone(),
        provider: manifest.provider.clone(),
        interchange: "meshy".to_string(),
        source_sha256: source_sha,
        assets,
        materials: Vec::new(),
        complete: defects.is_empty(),
        defects,
    })
}

/// All export artifact SHA-256 hashes of a Blender manifest (provenance links).
pub fn blender_file_hashes(manifest: &BlenderAssetManifest) -> Vec<String> {
    let mut hashes = Vec::new();
    hashes.push(manifest.source.sha256.clone());
    for revision in &manifest.blend_revisions {
        hashes.push(revision.sha256.clone());
    }
    for artifact in &manifest.artifacts {
        if artifact.role == BlenderFileRole::Export {
            hashes.push(artifact.sha256.clone());
        }
    }
    hashes.retain(|hash| !hash.is_empty());
    hashes.sort();
    hashes.dedup();
    hashes
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_integration_blender::{
        BlenderArtifact, MaterialMetadata, ObjectMetadata, SceneInspectionReport, SourceAsset,
        TextureMetadata, BLENDER_MANIFEST_SCHEMA_VERSION,
    };

    fn manifest_with(texture_exists: bool) -> BlenderAssetManifest {
        BlenderAssetManifest {
            schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
            asset_id: "asset_hero".to_string(),
            operation_id: "op_1".to_string(),
            blender_version: "4.5.12 LTS".to_string(),
            source: SourceAsset {
                provider: "meshy".to_string(),
                name: "hero.glb".to_string(),
                relative_path: "hero.glb".to_string(),
                sha256: "a".repeat(64),
            },
            blend_revisions: Vec::new(),
            artifacts: vec![BlenderArtifact {
                role: BlenderFileRole::Export,
                relative_path: "hero.glb".to_string(),
                sha256: "b".repeat(64),
                bytes: 4096,
                format: Some("glb".to_string()),
            }],
            inspection: SceneInspectionReport {
                blender_version: "4.5.12 LTS".to_string(),
                objects: vec![ObjectMetadata {
                    name: "HeroBody".to_string(),
                    kind: "MESH".to_string(),
                    vertices: 24,
                    polygons: 12,
                    materials: vec!["HeroMat".to_string()],
                    scale: 1.0,
                    location: [0.0, 0.0, 0.5],
                    bounds: Some([[-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]]),
                }],
                materials: vec![MaterialMetadata {
                    name: "HeroMat".to_string(),
                    use_nodes: true,
                    textures: vec!["albedo".to_string()],
                }],
                textures: vec![TextureMetadata {
                    name: "albedo".to_string(),
                    filepath: "//textures/albedo.png".to_string(),
                    resolved_path: "C:/tmp/albedo.png".to_string(),
                    exists: texture_exists,
                    packed: false,
                    source: "FILE".to_string(),
                }],
                effects: Vec::new(),
                normalization: Default::default(),
            },
            exchange_formats: vec!["glb".to_string()],
            complete: true,
            defects: Vec::new(),
            created_at_ms: 1,
        }
    }

    #[test]
    fn a_healthy_blender_manifest_maps_every_asset() {
        let imported =
            ingest_shot_from_blender("shot_01", &manifest_with(true), CINEMATIC_CONTENT_ROOT)
                .unwrap();
        assert!(imported.complete);
        assert_eq!(imported.assets_of(UnrealAssetKind::StaticMesh).len(), 1);
        assert_eq!(imported.assets_of(UnrealAssetKind::Texture).len(), 1);
        assert_eq!(imported.materials.len(), 1);
        assert_eq!(
            imported.materials[0].unreal_path,
            "/Game/Cinematics/Shots/shot_01/Materials/HeroMat"
        );
    }

    #[test]
    fn a_missing_texture_refuses_completion() {
        let imported =
            ingest_shot_from_blender("shot_01", &manifest_with(false), CINEMATIC_CONTENT_ROOT)
                .unwrap();
        assert!(!imported.complete);
        assert!(imported
            .defects
            .iter()
            .any(|d| d.contains("MISSING_TEXTURE")));
        assert_eq!(
            imported.require_complete().unwrap_err().code(),
            "UNREAL_INCOMPLETE_ASSET"
        );
    }
}
