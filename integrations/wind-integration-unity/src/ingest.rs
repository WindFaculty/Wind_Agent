//! Asset ingest into a Unity project with deterministic `.meta` GUIDs
//! (WP13.2).
//!
//! Assets from a WP10 `BlenderAssetManifest` or a WP09 Meshy `AssetManifest`
//! are copied under `Assets/...` and paired with a Unity `.meta` file. The GUID
//! is derived from the asset's SHA-256 content hash, so the same bytes always
//! map to the same GUID. When a `.meta` already exists its GUID is preserved
//! verbatim: a re-import or project reload never mints a new id and never
//! duplicates the asset.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use wind_integration_blender::BlenderAssetManifest;
use wind_integration_meshy::{AssetFileRole, AssetManifest};

use crate::error::UnityError;
use crate::manifest::UnityAssetEntry;

/// Default project-relative asset root for imported assets.
pub const UNITY_ASSET_ROOT: &str = "Assets/WindImported";

/// Unity `.meta` format version.
pub const META_FILE_FORMAT_VERSION: u32 = 2;

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Derive a stable 32-hex Unity GUID from a SHA-256 content hash.
pub fn guid_from_content_hash(content_sha256: &str) -> String {
    let hex: String = content_sha256
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_ascii_lowercase();
    if hex.len() >= 32 {
        hex[..32].to_string()
    } else {
        sha256_hex(content_sha256.as_bytes())[..32].to_string()
    }
}

/// Derive the deterministic GUID for an asset's bytes.
pub fn guid_for_bytes(bytes: &[u8]) -> String {
    guid_from_content_hash(&sha256_hex(bytes))
}

/// The Unity importer that owns one asset kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnityImporterKind {
    Model,
    Texture,
    Audio,
    Default,
}

impl UnityImporterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UnityImporterKind::Model => "model",
            UnityImporterKind::Texture => "texture",
            UnityImporterKind::Audio => "audio",
            UnityImporterKind::Default => "default",
        }
    }

    /// The importer block header written into the `.meta` file.
    pub fn meta_header(self) -> &'static str {
        match self {
            UnityImporterKind::Model => "ModelImporter",
            UnityImporterKind::Texture => "TextureImporter",
            UnityImporterKind::Audio => "AudioImporter",
            UnityImporterKind::Default => "DefaultImporter",
        }
    }

    pub fn serialized_version(self) -> u32 {
        match self {
            UnityImporterKind::Model => 22200,
            UnityImporterKind::Texture => 12,
            UnityImporterKind::Audio => 2,
            UnityImporterKind::Default => 1,
        }
    }

    /// The subdirectory under the asset root for this kind.
    pub fn subdirectory(self) -> &'static str {
        match self {
            UnityImporterKind::Model => "Models",
            UnityImporterKind::Texture => "Textures",
            UnityImporterKind::Audio => "Audio",
            UnityImporterKind::Default => "Misc",
        }
    }
}

/// Classify a file extension into an importer.
pub fn importer_for_extension(extension: &str) -> UnityImporterKind {
    match extension.to_ascii_lowercase().as_str() {
        "fbx" | "glb" | "gltf" | "obj" | "dae" | "blend" | "3ds" | "max" => {
            UnityImporterKind::Model
        }
        "png" | "jpg" | "jpeg" | "tga" | "exr" | "hdr" | "psd" | "bmp" | "tif" | "tiff" => {
            UnityImporterKind::Texture
        }
        "wav" | "mp3" | "ogg" | "aiff" | "aif" | "flac" => UnityImporterKind::Audio,
        _ => UnityImporterKind::Default,
    }
}

/// A rendered Unity `.meta` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityMetaFile {
    pub guid: String,
    pub importer: UnityImporterKind,
}

impl UnityMetaFile {
    pub fn new(guid: impl Into<String>, importer: UnityImporterKind) -> Self {
        Self {
            guid: guid.into(),
            importer,
        }
    }

    /// Render the stable YAML `.meta` body.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("fileFormatVersion: {META_FILE_FORMAT_VERSION}\n"));
        out.push_str(&format!("guid: {}\n", self.guid));
        out.push_str(&format!("{}:\n", self.importer.meta_header()));
        out.push_str(&format!(
            "  serializedVersion: {}\n",
            self.importer.serialized_version()
        ));
        out.push_str("  userData: \n");
        out.push_str("  assetBundleName: \n");
        out.push_str("  assetBundleVariant: \n");
        out
    }

    /// Parse a `.meta` body back into its GUID and importer.
    pub fn parse(text: &str) -> Result<Self, UnityError> {
        let mut guid = None;
        let mut importer = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("guid:") {
                guid = Some(rest.trim().to_string());
            } else {
                for kind in [
                    UnityImporterKind::Model,
                    UnityImporterKind::Texture,
                    UnityImporterKind::Audio,
                    UnityImporterKind::Default,
                ] {
                    if trimmed == format!("{}:", kind.meta_header()) {
                        importer = Some(kind);
                    }
                }
            }
        }
        match (guid, importer) {
            (Some(guid), Some(importer)) if guid.len() == 32 => Ok(Self { guid, importer }),
            (Some(_), None) => Err(UnityError::MetaConflict(
                "meta file has no importer block".to_string(),
            )),
            _ => Err(UnityError::MetaConflict(
                "meta file has no valid 32-hex guid".to_string(),
            )),
        }
    }
}

/// The result of ingesting one asset source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityAssetIngest {
    pub asset_id: String,
    pub provider: String,
    pub assets: Vec<UnityAssetEntry>,
    pub complete: bool,
    pub defects: Vec<String>,
}

impl UnityAssetIngest {
    /// Fail closed when any asset could not be placed.
    pub fn require_complete(&self) -> Result<(), UnityError> {
        if self.complete && self.defects.is_empty() {
            Ok(())
        } else {
            Err(UnityError::IngestIncomplete(format!(
                "{}: {}",
                self.asset_id,
                self.defects.join("; ")
            )))
        }
    }

    pub fn assets_of(&self, importer: UnityImporterKind) -> Vec<&UnityAssetEntry> {
        self.assets
            .iter()
            .filter(|asset| asset.importer == importer)
            .collect()
    }

    pub fn project_paths(&self) -> Vec<String> {
        self.assets
            .iter()
            .map(|asset| asset.project_path.clone())
            .collect()
    }
}

fn join_slash(left: &str, right: &str) -> String {
    format!("{}/{}", left.trim_end_matches('/'), right.trim_matches('/'))
}

fn file_name_of(relative: &str) -> String {
    Path::new(relative)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "asset".to_string())
}

fn absolute(project_root: &Path, project_path: &str) -> PathBuf {
    project_root.join(project_path.replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// Copy one asset into the project and write its preserved/deterministic meta.
pub fn place_asset(
    project_root: &Path,
    asset_root: &str,
    importer: UnityImporterKind,
    file_name: &str,
    bytes: &[u8],
    source: &str,
) -> Result<UnityAssetEntry, UnityError> {
    let project_path = join_slash(&join_slash(asset_root, importer.subdirectory()), file_name);
    let destination = absolute(project_root, &project_path);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| UnityError::Io(error.to_string()))?;
    }
    std::fs::write(&destination, bytes).map_err(|error| UnityError::Io(error.to_string()))?;

    let meta_path = format!("{project_path}.meta");
    let meta_absolute = absolute(project_root, &meta_path);
    let (guid, preserved) = if meta_absolute.is_file() {
        let text = std::fs::read_to_string(&meta_absolute)
            .map_err(|error| UnityError::Io(error.to_string()))?;
        (UnityMetaFile::parse(&text)?.guid, true)
    } else {
        (guid_for_bytes(bytes), false)
    };
    let meta = UnityMetaFile::new(guid.clone(), importer);
    std::fs::write(&meta_absolute, meta.render())
        .map_err(|error| UnityError::Io(error.to_string()))?;

    Ok(UnityAssetEntry {
        project_path,
        guid,
        sha256: sha256_hex(bytes),
        bytes: bytes.len() as u64,
        importer,
        source: source.to_string(),
        preserved,
    })
}

fn read_or_defect(path: &Path, code: &str, defects: &mut Vec<String>) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            defects.push(format!("{code}: {}", path.display()));
            None
        }
    }
}

/// Ingest a WP10 `BlenderAssetManifest` into the Unity project.
pub fn ingest_from_blender(
    project_root: &Path,
    source_root: &Path,
    manifest: &BlenderAssetManifest,
    asset_root: &str,
) -> Result<UnityAssetIngest, UnityError> {
    let mut defects = manifest.defects.clone();
    let mut assets = Vec::new();

    let export = manifest
        .export("glb")
        .or_else(|| manifest.export("fbx"))
        .or_else(|| manifest.export("obj"));
    if let Some(artifact) = export {
        let source = source_root.join(&artifact.relative_path);
        if let Some(bytes) = read_or_defect(&source, "MISSING_EXPORT", &mut defects) {
            assets.push(place_asset(
                project_root,
                asset_root,
                UnityImporterKind::Model,
                &file_name_of(&artifact.relative_path),
                &bytes,
                &artifact.relative_path,
            )?);
        }
    } else {
        defects.push("MISSING_EXPORT".to_string());
    }

    if assets.is_empty() {
        let source = source_root.join(&manifest.source.relative_path);
        if let Some(bytes) = read_or_defect(&source, "MISSING_SOURCE_ASSET", &mut defects) {
            assets.push(place_asset(
                project_root,
                asset_root,
                UnityImporterKind::Model,
                &file_name_of(&manifest.source.relative_path),
                &bytes,
                &manifest.source.relative_path,
            )?);
        }
    }

    for texture in &manifest.inspection.textures {
        if !texture.exists || texture.resolved_path.is_empty() {
            if texture.is_missing_on_disk() {
                defects.push(format!("MISSING_TEXTURE: {}", texture.name));
            }
            continue;
        }
        let source = PathBuf::from(&texture.resolved_path);
        if let Some(bytes) = read_or_defect(&source, "MISSING_TEXTURE", &mut defects) {
            assets.push(place_asset(
                project_root,
                asset_root,
                UnityImporterKind::Texture,
                &file_name_of(&texture.resolved_path),
                &bytes,
                &texture.resolved_path,
            )?);
        }
    }

    defects.sort();
    defects.dedup();
    Ok(UnityAssetIngest {
        asset_id: manifest.asset_id.clone(),
        provider: manifest.source.provider.clone(),
        complete: manifest.is_complete() && defects.is_empty(),
        assets,
        defects,
    })
}

/// Ingest a WP09 Meshy `AssetManifest` into the Unity project.
pub fn ingest_from_meshy(
    project_root: &Path,
    source_root: &Path,
    manifest: &AssetManifest,
    asset_root: &str,
) -> Result<UnityAssetIngest, UnityError> {
    let mut defects = Vec::new();
    let mut assets = Vec::new();

    for file in &manifest.files {
        let importer = match file.role {
            AssetFileRole::Model => UnityImporterKind::Model,
            AssetFileRole::Texture => UnityImporterKind::Texture,
            AssetFileRole::Thumbnail => UnityImporterKind::Texture,
        };
        let source = source_root.join(&file.relative_path);
        let file_name = file_name_of(&file.relative_path);
        if let Some(bytes) = read_or_defect(&source, "MISSING_FILE", &mut defects) {
            assets.push(place_asset(
                project_root,
                asset_root,
                importer,
                &file_name,
                &bytes,
                &file.relative_path,
            )?);
        }
    }

    if assets
        .iter()
        .all(|asset| asset.importer != UnityImporterKind::Model)
    {
        defects.push("NO_MESH".to_string());
    }

    defects.sort();
    defects.dedup();
    Ok(UnityAssetIngest {
        asset_id: manifest.asset_id.clone(),
        provider: manifest.provider.clone(),
        complete: defects.is_empty(),
        assets,
        defects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guid_is_stable_and_32_hex() {
        let guid = guid_for_bytes(b"hero");
        assert_eq!(guid.len(), 32);
        assert_eq!(guid, guid_for_bytes(b"hero"));
        assert_ne!(guid, guid_for_bytes(b"villain"));
    }

    #[test]
    fn meta_round_trips() {
        let meta = UnityMetaFile::new(guid_for_bytes(b"hero"), UnityImporterKind::Model);
        let rendered = meta.render();
        assert_eq!(UnityMetaFile::parse(&rendered).unwrap(), meta);
    }

    #[test]
    fn extensions_map_to_importers() {
        assert_eq!(importer_for_extension("FBX"), UnityImporterKind::Model);
        assert_eq!(importer_for_extension("glb"), UnityImporterKind::Model);
        assert_eq!(importer_for_extension("png"), UnityImporterKind::Texture);
        assert_eq!(importer_for_extension("wav"), UnityImporterKind::Audio);
        assert_eq!(importer_for_extension("txt"), UnityImporterKind::Default);
    }
}
