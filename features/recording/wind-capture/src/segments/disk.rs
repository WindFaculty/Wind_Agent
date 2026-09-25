//! Persistent on-disk segment store with atomic publish (WP06, FND-05).
//!
//! This is the production replacement for the in-memory store. A segment is
//! written to `<id>.part`, flushed, and only then renamed to its final
//! `<id>.<ext>` name — so a crash can leave an unfinished `.part`, never a
//! half-written "published" segment. Every publish records a sha256 and the
//! manifest is persisted atomically. Disk admission is a hard reserve floor;
//! when the virtual free space drops below it, writes are refused with a typed
//! error instead of filling the volume.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::disk::DiskReserve;
use crate::error::CaptureError;
use crate::segments::{sha256_hex, SegmentId, SegmentRecord, SegmentStore};

const MANIFEST_FILE: &str = "manifest.json";
const ARTIFACT_DIR: &str = "artifacts";

/// The on-disk extension a published segment carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentFormat {
    /// Internal self-describing framing container (kept for tests/recovery).
    Wseg,
    /// Real MP4 produced by the native FFmpeg muxer.
    Mp4,
    /// Matroska container.
    Mkv,
}

impl SegmentFormat {
    pub fn extension(self) -> &'static str {
        match self {
            SegmentFormat::Wseg => "seg",
            SegmentFormat::Mp4 => "mp4",
            SegmentFormat::Mkv => "mkv",
        }
    }
}

/// A checksum receipt produced by an atomic publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishReceipt {
    pub segment_id: SegmentId,
    pub path: PathBuf,
    pub byte_len: u64,
    pub sha256: String,
}

fn io_error(path: &Path, error: std::io::Error) -> CaptureError {
    CaptureError::StoreIo {
        path: path.to_string_lossy().to_string(),
        reason: error.to_string(),
    }
}

fn sha256_file(path: &Path) -> Result<String, CaptureError> {
    let mut file = File::open(path).map_err(|error| io_error(path, error))?;
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| io_error(path, error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// A persistent segment store rooted at a directory on a real filesystem.
pub struct DiskSegmentStore {
    root: PathBuf,
    format: SegmentFormat,
    reserve: DiskReserve,
    available_bytes: u64,
    staged: BTreeMap<String, PathBuf>,
    published: BTreeMap<String, PathBuf>,
    artifacts: BTreeMap<String, PathBuf>,
    manifest: Vec<SegmentRecord>,
}

impl DiskSegmentStore {
    /// Open (or create) a store. Existing `.part` files are staged and
    /// existing published files are indexed so crash recovery sees them.
    pub fn open(root: impl AsRef<Path>, format: SegmentFormat) -> Result<Self, CaptureError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|error| io_error(&root, error))?;
        fs::create_dir_all(root.join(ARTIFACT_DIR)).map_err(|error| io_error(&root, error))?;

        let mut store = Self {
            root,
            format,
            reserve: DiskReserve::new(0),
            available_bytes: u64::MAX,
            staged: BTreeMap::new(),
            published: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            manifest: Vec::new(),
        };
        store.scan()?;
        store.manifest = store.read_manifest_file()?;
        Ok(store)
    }

    pub fn with_reserve(mut self, reserve: DiskReserve) -> Self {
        self.reserve = reserve;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn format(&self) -> SegmentFormat {
        self.format
    }

    /// Set the *virtual* free space used for reserve checks. Tests inject a
    /// low limit here instead of filling the real volume.
    pub fn set_available_bytes(&mut self, available_bytes: u64) {
        self.available_bytes = available_bytes;
    }

    pub fn available_bytes(&self) -> u64 {
        self.available_bytes
    }

    /// Refuse a write that would cross the reserve floor.
    pub fn admit(&self, write_bytes: u64) -> Result<(), CaptureError> {
        self.reserve.admit(self.available_bytes, write_bytes)
    }

    /// The staging `.part` path for a segment.
    pub fn staging_path(&self, id: &SegmentId) -> PathBuf {
        self.root.join(format!("{}.part", id.0))
    }

    /// The final published path for a segment.
    pub fn final_path(&self, id: &SegmentId) -> PathBuf {
        self.root
            .join(format!("{}.{}", id.0, self.format.extension()))
    }

    /// Create/truncate the staging file so an external muxer can write it.
    pub fn create_staging(&mut self, id: &SegmentId) -> Result<PathBuf, CaptureError> {
        let path = self.staging_path(id);
        File::create(&path).map_err(|error| io_error(&path, error))?;
        self.staged.insert(id.0.clone(), path.clone());
        Ok(path)
    }

    /// Flush and atomically move a staged file to its final name, returning a
    /// sha256/byte-length receipt.
    pub fn publish_part(&mut self, id: &SegmentId) -> Result<PublishReceipt, CaptureError> {
        let part = self
            .staged
            .get(&id.0)
            .cloned()
            .filter(|path| path.exists())
            .or_else(|| {
                let path = self.staging_path(id);
                path.exists().then_some(path)
            })
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part)
            .map_err(|error| io_error(&part, error))?;
        file.sync_all().map_err(|error| io_error(&part, error))?;
        drop(file);
        let final_path = self.final_path(id);
        fs::rename(&part, &final_path).map_err(|error| io_error(&final_path, error))?;
        self.staged.remove(&id.0);
        self.published.insert(id.0.clone(), final_path.clone());
        let byte_len = fs::metadata(&final_path)
            .map(|meta| meta.len())
            .map_err(|error| io_error(&final_path, error))?;
        Ok(PublishReceipt {
            segment_id: id.clone(),
            path: final_path.clone(),
            byte_len,
            sha256: sha256_file(&final_path)?,
        })
    }

    pub fn published_path(&self, id: &SegmentId) -> Option<PathBuf> {
        self.published.get(&id.0).cloned()
    }

    /// Read a published file as bytes (used for checksums and metadata).
    pub fn published_file_bytes(&self, id: &SegmentId) -> Option<Vec<u8>> {
        let path = self.published.get(&id.0)?;
        fs::read(path).ok()
    }

    /// Classify every finalized media file on disk by decoding it externally.
    /// Returns `(decodable, failed)` segment ids.
    pub fn classify_published(
        &self,
        decode: impl Fn(&Path) -> bool,
    ) -> (Vec<SegmentId>, Vec<SegmentId>) {
        let mut decodable = Vec::new();
        let mut failed = Vec::new();
        for (key, path) in &self.published {
            let id = SegmentId(key.clone());
            if decode(path) {
                decodable.push(id);
            } else {
                failed.push(id);
            }
        }
        (decodable, failed)
    }

    fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE)
    }

    fn read_manifest_file(&self) -> Result<Vec<SegmentRecord>, CaptureError> {
        let path = self.manifest_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let bytes = fs::read(&path).map_err(|error| io_error(&path, error))?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&bytes).map_err(|error| CaptureError::StoreIo {
            path: path.to_string_lossy().to_string(),
            reason: format!("invalid manifest json: {error}"),
        })
    }

    fn write_manifest_file(&self, records: &[SegmentRecord]) -> Result<(), CaptureError> {
        let path = self.manifest_path();
        let tmp = self.root.join(format!("{MANIFEST_FILE}.tmp"));
        let bytes = serde_json::to_vec_pretty(records).map_err(|error| CaptureError::StoreIo {
            path: path.to_string_lossy().to_string(),
            reason: error.to_string(),
        })?;
        fs::write(&tmp, bytes).map_err(|error| io_error(&tmp, error))?;
        fs::rename(&tmp, &path).map_err(|error| io_error(&path, error))?;
        Ok(())
    }

    fn scan(&mut self) -> Result<(), CaptureError> {
        for entry in fs::read_dir(&self.root).map_err(|error| io_error(&self.root, error))? {
            let entry = entry.map_err(|error| io_error(&self.root, error))?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.starts_with(MANIFEST_FILE) {
                continue;
            }
            if let Some(key) = name.strip_suffix(".part") {
                self.staged.insert(key.to_string(), path);
            } else if name.ends_with(&format!(".{}", self.format.extension())) {
                let key = name
                    .trim_end_matches(&format!(".{}", self.format.extension()))
                    .to_string();
                self.published.insert(key, path);
            }
        }
        Ok(())
    }

    fn artifact_path(&self, artifact_id: &str) -> PathBuf {
        self.root.join(ARTIFACT_DIR).join(artifact_id)
    }
}

impl SegmentStore for DiskSegmentStore {
    fn write_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.admit(bytes.len() as u64)?;
        let path = self.staging_path(id);
        fs::write(&path, bytes).map_err(|error| io_error(&path, error))?;
        self.staged.insert(id.0.clone(), path);
        Ok(())
    }

    fn append_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.admit(bytes.len() as u64)?;
        let path = self.staging_path(id);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| io_error(&path, error))?;
        file.write_all(bytes)
            .map_err(|error| io_error(&path, error))?;
        self.staged.insert(id.0.clone(), path);
        Ok(())
    }

    fn staged(&self, id: &SegmentId) -> Option<Vec<u8>> {
        let path = self.staged.get(&id.0)?;
        fs::read(path).ok()
    }

    fn publish(&mut self, id: &SegmentId) -> Result<(), CaptureError> {
        self.publish_part(id).map(|_| ())
    }

    fn published(&self, id: &SegmentId) -> Option<Vec<u8>> {
        self.published_file_bytes(id)
    }

    fn is_published(&self, id: &SegmentId) -> bool {
        self.published.contains_key(&id.0)
    }

    fn remove_staged(&mut self, id: &SegmentId) {
        if let Some(path) = self.staged.remove(&id.0) {
            let _ = fs::remove_file(path);
        }
    }

    fn staged_ids(&self) -> Vec<SegmentId> {
        self.staged
            .keys()
            .map(|key| SegmentId(key.clone()))
            .collect()
    }

    fn published_ids(&self) -> Vec<SegmentId> {
        self.published
            .keys()
            .map(|key| SegmentId(key.clone()))
            .collect()
    }

    fn persist_manifest(&mut self, records: &[SegmentRecord]) -> Result<(), CaptureError> {
        self.manifest = records.to_vec();
        self.write_manifest_file(records)
    }

    fn load_manifest(&self) -> Vec<SegmentRecord> {
        self.manifest.clone()
    }

    fn write_artifact(&mut self, artifact_id: &str, bytes: &[u8]) -> Result<(), CaptureError> {
        if self.artifacts.contains_key(artifact_id) {
            return Err(CaptureError::ArtifactExists {
                artifact_id: artifact_id.to_string(),
            });
        }
        let path = self.artifact_path(artifact_id);
        fs::write(&path, bytes).map_err(|error| io_error(&path, error))?;
        self.artifacts.insert(artifact_id.to_string(), path);
        Ok(())
    }

    fn artifact(&self, artifact_id: &str) -> Option<Vec<u8>> {
        let path = self.artifacts.get(artifact_id)?;
        fs::read(path).ok()
    }
}

/// Expose the checksum of an arbitrary byte buffer (shared with the ledger).
pub fn checksum(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Codec;
    use crate::segments::SegmentLedger;

    #[test]
    fn a_segment_publishes_atomically_and_persists_a_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "seg", false, 0)
            .unwrap();
        ledger
            .append(&mut store, &record.segment_id, b"payload-bytes", 4, 0)
            .unwrap();
        let finalized = ledger
            .finalize(&mut store, &record.segment_id, 1_000, None)
            .unwrap();

        assert!(store.is_published(&record.segment_id));
        assert!(!store.staging_path(&record.segment_id).exists());
        let bytes = store.published(&record.segment_id).unwrap();
        assert_eq!(checksum(&bytes), finalized.sha256);

        // Reopening reads the persisted manifest and indexes the file.
        let reopened = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        assert_eq!(reopened.load_manifest().len(), 1);
        assert!(reopened.is_published(&record.segment_id));
    }

    #[test]
    fn the_reserve_refuses_writes_below_the_floor() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4)
            .unwrap()
            .with_reserve(DiskReserve::new(1_000));
        store.set_available_bytes(1_050);
        assert!(store
            .write_staged(&SegmentId::new(1), &vec![0u8; 100])
            .is_err());
        store.set_available_bytes(100_000);
        assert!(store.write_staged(&SegmentId::new(2), b"ok").is_ok());
    }
}
