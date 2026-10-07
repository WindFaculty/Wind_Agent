//! `AssetLibrary`: the global asset store over one workspace.
//!
//! Responsibilities (and their order, which is the honest part):
//!
//! 1. **Import copies the bytes.** The library is the owner of the file after
//!    import, so the file is streamed once into `<root>/tmp` while its SHA-256
//!    and size are computed in the same pass, then atomically renamed into
//!    `<root>/<asset_id>/v<version>/<file_name>`. Metadata is committed after
//!    the bytes are durable; a failed commit removes the copied file so the DB
//!    never points at a half-written one. A multi-gigabyte plate is never read
//!    whole into memory.
//! 2. **Version rows are immutable.** `import` writes v1; `import_version`
//!    appends v(n+1) and repoints `assets.current_version`. Existing pins are
//!    untouched, so "Episode A -> v3, Episode B -> v4" holds across an update.
//! 3. **Updates are metadata-only.** The command surface exposes name/tags;
//!    changing content means importing a new version, not mutating a file that
//!    a pinned film may still resolve.
//! 4. **Delete is explicit about files.** An unreferenced asset's directory is
//!    removed after the metadata commit; a referenced asset keeps its bytes,
//!    because a pinned consumer's file must not disappear with the library row.
//!
//! The workspace runtime root, not the SQLite file, is the storage authority:
//! metadata in `<root>/state/wind.db`, bytes under `<root>/assets`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use wind_kernel::{Clock, Timestamp};
use wind_platform::database::Storage;

use super::error::AssetError;
use super::repository::{AssetRefRow, AssetRepository, AssetRow, AssetVersionRow};
use super::views::{
    AssetDeleteReport, AssetDetailView, AssetSummaryView, AssetUsageView, AssetVersionView,
};

/// The nine categories from `wind_agent_v1.md` mục 11.
pub const ASSET_TYPES: [&str; 9] = [
    "character",
    "prop",
    "environment",
    "model3d",
    "material",
    "texture",
    "image",
    "video",
    "audio",
];

/// One import request, after the control layer has decoded the wire payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetImportRequest {
    pub source_path: PathBuf,
    /// Explicit type from the caller; `None` auto-detects from the extension.
    pub asset_type: Option<String>,
    pub tags: Vec<String>,
}

/// Filters accepted by `assets_list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetListQuery {
    pub search: Option<String>,
    pub asset_type: Option<String>,
    pub tags: Vec<String>,
    /// `name`, `updated` (default) or `size`.
    pub sort: Option<String>,
}

pub struct AssetLibrary {
    storage: Arc<Storage>,
    root: PathBuf,
    clock: Arc<dyn Clock>,
    counter: AtomicU64,
}

impl AssetLibrary {
    pub fn new(storage: Arc<Storage>, root: PathBuf, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            root,
            clock,
            counter: AtomicU64::new(0),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Copy `source_path` into the library as a new asset at version 1.
    pub fn import(&self, request: AssetImportRequest) -> Result<AssetDetailView, AssetError> {
        let source = request.source_path.as_path();
        if !source.is_file() {
            return Err(AssetError::Invalid(format!(
                "source path is not a file: {}",
                source.display()
            )));
        }
        let asset_type = match request.asset_type.as_deref() {
            Some(value) => validate_type(value)?,
            None => detect_type(&extension_of(source)),
        };
        let tags = normalize_tags(&request.tags);

        // Stream the bytes into tmp first: the id depends on the content hash.
        let temp = self.temp_path("import");
        let (content_hash, size) = match copy_and_hash(source, &temp) {
            Ok(facts) => facts,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        let now = self.clock.now();
        let asset_id = self.generate_id(source, &content_hash, now);
        let file_name = source
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("asset.bin")
            .to_string();
        let storage_key = format!("{asset_id}/v1/{file_name}");
        let final_path = self.root.join(&storage_key);
        if let Err(error) = finalize(&temp, &final_path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }

        let row = AssetRow {
            asset_id: asset_id.clone(),
            name: file_stem(source),
            asset_type,
            tags_json: json(&tags),
            current_version: 1,
            size,
            content_hash: content_hash.clone(),
            mime_type: Some(mime_for_extension(&extension_of(source))),
            storage_key: storage_key.clone(),
            origin_path: Some(source.display().to_string()),
            dimensions_json: None,
            duration_sec: None,
            metadata_json: json(&BTreeMap::from([
                ("source".to_string(), source.display().to_string()),
                ("imported".to_string(), now.to_rfc3339_utc()),
            ])),
            created_at: now,
            updated_at: now,
        };
        let version = AssetVersionRow {
            asset_id: asset_id.clone(),
            version: 1,
            content_hash,
            size,
            mime_type: row.mime_type.clone(),
            storage_key,
            note: Some("initial import".to_string()),
            created_at: now,
        };
        let commit = self.storage.commit(move |tx| {
            AssetRepository.insert_asset(tx, &row)?;
            AssetRepository.insert_version(tx, &version)?;
            Ok(())
        });
        if let Err(error) = commit {
            // Metadata is authority: a file the DB cannot describe is removed.
            let _ = fs::remove_file(&final_path);
            return Err(error.into());
        }
        self.detail(&asset_id)
    }

    /// Append a new immutable version to an existing asset.
    ///
    /// Not exposed on the V1 command surface yet (`AssetImportRequest` in the
    /// frozen TS contract carries no asset id); it is the mechanism the version
    /// table and pin semantics are built and tested on.
    pub fn import_version(
        &self,
        asset_id: &str,
        source_path: &Path,
        note: Option<String>,
    ) -> Result<AssetDetailView, AssetError> {
        let existing = self.asset(asset_id)?;
        if !source_path.is_file() {
            return Err(AssetError::Invalid(format!(
                "source path is not a file: {}",
                source_path.display()
            )));
        }
        let version = existing
            .current_version
            .max(self.next_version(asset_id)?)
            + 1;
        let temp = self.temp_path("version");
        let (content_hash, size) = match copy_and_hash(source_path, &temp) {
            Ok(facts) => facts,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        let file_name = source_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("asset.bin")
            .to_string();
        let storage_key = format!("{asset_id}/v{version}/{file_name}");
        let final_path = self.root.join(&storage_key);
        if let Err(error) = finalize(&temp, &final_path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }

        let now = self.clock.now();
        let mut updated = existing.clone();
        updated.current_version = version;
        updated.size = size;
        updated.content_hash = content_hash.clone();
        updated.mime_type = Some(mime_for_extension(&extension_of(source_path)));
        updated.storage_key = storage_key.clone();
        updated.updated_at = now;
        let asset_id_owned = asset_id.to_string();
        let version_row = AssetVersionRow {
            asset_id: asset_id.to_string(),
            version,
            content_hash,
            size,
            mime_type: updated.mime_type.clone(),
            storage_key,
            note,
            created_at: now,
        };
        let commit = self.storage.commit(move |tx| {
            AssetRepository.insert_version(tx, &version_row)?;
            let changed = AssetRepository.update_current(tx, &updated)?;
            if changed == 0 {
                return Err(wind_platform::database::StorageError::Constraint(format!(
                    "asset {asset_id_owned} disappeared during the version import"
                )));
            }
            Ok(())
        });
        if let Err(error) = commit {
            let _ = fs::remove_file(&final_path);
            return Err(error.into());
        }
        self.detail(asset_id)
    }

    /// The list view: search over name/id/tags, exact type, every wanted tag,
    /// then the requested order.
    pub fn list(&self, query: &AssetListQuery) -> Result<Vec<AssetSummaryView>, AssetError> {
        let (rows, refs) = self.storage.read(|conn| {
            Ok((
                AssetRepository.list_all(conn)?,
                AssetRepository.list_all_refs(conn)?,
            ))
        })?;
        let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
        for reference in &refs {
            *counts.entry(reference.asset_id.as_str()).or_default() += 1;
        }

        let search = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_lowercase);
        let wanted: Vec<String> = query
            .tags
            .iter()
            .map(|tag| tag.trim().to_lowercase())
            .filter(|tag| !tag.is_empty())
            .collect();

        let mut items: Vec<AssetSummaryView> = Vec::new();
        for row in &rows {
            if let Some(asset_type) = query.asset_type.as_deref() {
                if row.asset_type != asset_type {
                    continue;
                }
            }
            let tags = super::views::parse_json::<Vec<String>>(&row.tags_json, "tags_json")?;
            if !wanted.is_empty() {
                let owned: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
                if !wanted.iter().all(|tag| owned.contains(tag)) {
                    continue;
                }
            }
            if let Some(needle) = &search {
                let hit = row.name.to_lowercase().contains(needle)
                    || row.asset_id.to_lowercase().contains(needle)
                    || tags.iter().any(|tag| tag.to_lowercase().contains(needle));
                if !hit {
                    continue;
                }
            }
            items.push(AssetSummaryView::from_row(
                row,
                counts.get(row.asset_id.as_str()).copied().unwrap_or(0),
            )?);
        }

        match query.sort.as_deref().unwrap_or("updated") {
            "name" => items.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then(a.id.cmp(&b.id))
            }),
            "size" => items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then(a.id.cmp(&b.id))),
            // Unknown sort values fall back to the default instead of failing a
            // list read; the UI only ever sends the three it offers.
            _ => items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id))),
        }
        Ok(items)
    }

    pub fn detail(&self, asset_id: &str) -> Result<AssetDetailView, AssetError> {
        let id = asset_id.to_string();
        let (row, refs) = self.storage.read(move |conn| {
            Ok((
                AssetRepository.get(conn, &id)?,
                AssetRepository.list_refs(conn, &id)?,
            ))
        })?;
        let Some(row) = row else {
            return Err(AssetError::NotFound(asset_id.to_string()));
        };
        let location = self.root.join(&row.storage_key).display().to_string();
        AssetDetailView::from_parts(&row, &refs, location)
    }

    /// Metadata-only update: name and/or tags, never bytes. The current
    /// version does not move, so pins are unaffected.
    pub fn update(
        &self,
        asset_id: &str,
        name: Option<String>,
        tags: Option<Vec<String>>,
    ) -> Result<AssetDetailView, AssetError> {
        if name.is_none() && tags.is_none() {
            return Err(AssetError::Invalid(
                "assets_update requires a name or a tags change".to_string(),
            ));
        }
        let existing = self.asset(asset_id)?;
        let new_name = match name {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    return Err(AssetError::Invalid(
                        "asset name cannot be empty".to_string(),
                    ));
                }
                trimmed.to_string()
            }
            None => existing.name.clone(),
        };
        let new_tags = match tags {
            Some(values) => normalize_tags(&values),
            None => super::views::parse_json::<Vec<String>>(&existing.tags_json, "tags_json")?,
        };
        let tags_json = json(&new_tags);
        let now = self.clock.now();
        let id = asset_id.to_string();
        let changed = self.storage.commit(move |tx| {
            AssetRepository.update_metadata(tx, &id, &new_name, &tags_json, now)
        })?;
        if changed == 0 {
            return Err(AssetError::NotFound(asset_id.to_string()));
        }
        self.detail(asset_id)
    }

    /// Delete the library entry.
    ///
    /// Policy, stated because it decides what survives: when a consumer pin
    /// still names the asset, the binary stays on disk (a render must not lose
    /// its file because the library row was removed); when nothing references
    /// it, the asset directory is removed after the metadata commit. A file
    /// that cannot be removed is reported, not hidden.
    pub fn delete(&self, asset_id: &str) -> Result<AssetDeleteReport, AssetError> {
        let Some(row) = self.optional_asset(asset_id)? else {
            return Ok(AssetDeleteReport {
                deleted: false,
                files_removed: false,
                files_kept: false,
                note: format!("asset {asset_id} was already removed"),
            });
        };
        let refs = self.refs(asset_id)?;
        let id = asset_id.to_string();
        self.storage
            .commit(move |tx| AssetRepository.delete(tx, &id))?;
        if !refs.is_empty() {
            return Ok(AssetDeleteReport {
                deleted: true,
                files_removed: false,
                files_kept: true,
                note: format!(
                    "asset removed from the library; {} file(s) kept because a pin still names \
                     this asset",
                    refs.len()
                ),
            });
        }
        let dir = self.root.join(&row.asset_id);
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(AssetDeleteReport {
                deleted: true,
                files_removed: true,
                files_kept: false,
                note: "asset and its files were removed".to_string(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AssetDeleteReport {
                deleted: true,
                files_removed: false,
                files_kept: false,
                note: "asset metadata removed; no file was present on disk".to_string(),
            }),
            Err(error) => Ok(AssetDeleteReport {
                deleted: true,
                files_removed: false,
                files_kept: true,
                note: format!(
                    "asset metadata removed, but its directory {} could not be removed: {error}",
                    dir.display()
                ),
            }),
        }
    }

    /// Who references the asset today. The query reads `asset_refs`; film and
    /// project tables do not exist yet, so this is honestly empty until those
    /// branches insert pins.
    pub fn usage(&self, asset_id: &str) -> Result<Vec<AssetUsageView>, AssetError> {
        self.asset(asset_id)?;
        Ok(self
            .refs(asset_id)?
            .iter()
            .map(AssetUsageView::from)
            .collect())
    }

    pub fn versions(&self, asset_id: &str) -> Result<Vec<AssetVersionView>, AssetError> {
        self.asset(asset_id)?;
        let id = asset_id.to_string();
        let rows = self
            .storage
            .read(move |conn| AssetRepository.list_versions(conn, &id))?;
        Ok(rows.iter().map(AssetVersionView::from).collect())
    }

    /// Record a consumer pin. Public for the film/project branches (and tests);
    /// it is not exposed over the V1 control surface from this branch.
    pub fn pin(
        &self,
        asset_id: &str,
        consumer_kind: &str,
        consumer_id: &str,
        version: u32,
        pinned: bool,
    ) -> Result<(), AssetError> {
        self.asset(asset_id)?;
        if !["film", "project"].contains(&consumer_kind) {
            return Err(AssetError::Invalid(format!(
                "consumer_kind must be film or project (got {consumer_kind})"
            )));
        }
        if !(1..=self.asset(asset_id)?.current_version).contains(&version) {
            return Err(AssetError::Invalid(format!(
                "version {version} does not exist for asset {asset_id}"
            )));
        }
        let row = AssetRefRow {
            asset_id: asset_id.to_string(),
            consumer_kind: consumer_kind.to_string(),
            consumer_id: consumer_id.to_string(),
            version,
            pinned,
            created_at: self.clock.now(),
        };
        self.storage.commit(move |tx| {
            tx.raw()
                .execute(
                    "INSERT INTO asset_refs(asset_id, consumer_kind, consumer_id, version, pinned,
                                            created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(asset_id, consumer_kind, consumer_id)
                     DO UPDATE SET version = excluded.version, pinned = excluded.pinned",
                    rusqlite::params![
                        row.asset_id,
                        row.consumer_kind,
                        row.consumer_id,
                        row.version as i64,
                        row.pinned as i64,
                        row.created_at.to_rfc3339_utc(),
                    ],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(())
        })?;
        Ok(())
    }

    fn asset(&self, asset_id: &str) -> Result<AssetRow, AssetError> {
        self.optional_asset(asset_id)?
            .ok_or_else(|| AssetError::NotFound(asset_id.to_string()))
    }

    fn optional_asset(&self, asset_id: &str) -> Result<Option<AssetRow>, AssetError> {
        let id = asset_id.to_string();
        Ok(self
            .storage
            .read(move |conn| AssetRepository.get(conn, &id))?)
    }

    fn refs(&self, asset_id: &str) -> Result<Vec<AssetRefRow>, AssetError> {
        let id = asset_id.to_string();
        Ok(self
            .storage
            .read(move |conn| AssetRepository.list_refs(conn, &id))?)
    }

    fn next_version(&self, asset_id: &str) -> Result<u32, AssetError> {
        let id = asset_id.to_string();
        Ok(self
            .storage
            .read(move |conn| AssetRepository.next_version(conn, &id))?
            .unwrap_or(0))
    }

    fn temp_path(&self, label: &str) -> PathBuf {
        let sequence = self.counter.fetch_add(1, Ordering::Relaxed);
        self.root
            .join("tmp")
            .join(format!("{label}-{}-{sequence}.tmp", std::process::id()))
    }

    fn generate_id(&self, source: &Path, content_hash: &str, now: Timestamp) -> String {
        let seed = format!(
            "{}\u{0}{content_hash}\u{0}{}",
            source.display(),
            now.unix_millis()
        );
        let digest = wind_platform::database::sha256_hex(seed.as_bytes());
        // 16 hex chars are plenty for a local library keyed by content+time.
        format!("asset-{}", &digest[..16])
    }
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("asset metadata serialization cannot fail")
}

fn validate_type(value: &str) -> Result<String, AssetError> {
    let trimmed = value.trim();
    if ASSET_TYPES.contains(&trimmed) {
        Ok(trimmed.to_string())
    } else {
        Err(AssetError::Invalid(format!(
            "unknown asset type {value:?}; expected one of {}",
            ASSET_TYPES.join(", ")
        )))
    }
}

fn detect_type(extension: &str) -> String {
    match extension {
        "fbx" | "obj" | "glb" | "usd" | "usda" => "model3d",
        "umap" => "environment",
        "uasset" => "material",
        "exr" | "tga" | "hdr" => "texture",
        "png" | "jpg" | "jpeg" | "tif" => "image",
        "mp4" | "mov" | "mkv" => "video",
        "wav" | "mp3" | "flac" => "audio",
        _ => "image",
    }
    .to_string()
}

fn mime_for_extension(extension: &str) -> String {
    match extension {
        "fbx" => "model/fbx",
        "obj" => "model/obj",
        "glb" => "model/gltf-binary",
        "exr" => "image/x-exr",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "tif" => "image/tiff",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("imported-asset")
        .to_string()
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() || out.iter().any(|existing| existing == tag) {
            continue;
        }
        out.push(tag.to_string());
    }
    out
}

/// One streaming pass: read source, hash, write temp. No full-file buffer.
fn copy_and_hash(source: &Path, temp: &Path) -> Result<(String, u64), AssetError> {
    if let Some(parent) = temp.parent() {
        fs::create_dir_all(parent).map_err(|error| AssetError::io(parent.display(), error))?;
    }
    let mut reader = File::open(source).map_err(|error| AssetError::io(source.display(), error))?;
    let mut writer = File::create(temp).map_err(|error| AssetError::io(temp.display(), error))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut size = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| AssetError::io(source.display(), error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|error| AssetError::io(temp.display(), error))?;
        size += read as u64;
    }
    writer
        .sync_all()
        .map_err(|error| AssetError::io(temp.display(), error))?;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok((hex, size))
}

/// Move the finished temp file to its final path, creating the parent first.
/// Temp and final live under the same root, so the rename is atomic.
fn finalize(temp: &Path, final_path: &Path) -> Result<(), AssetError> {
    let Some(parent) = final_path.parent() else {
        return Err(AssetError::Invalid(format!(
            "asset path has no parent: {}",
            final_path.display()
        )));
    };
    fs::create_dir_all(parent).map_err(|error| AssetError::io(parent.display(), error))?;
    fs::rename(temp, final_path).map_err(|error| AssetError::io(final_path.display(), error))
}
