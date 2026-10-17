//! Persistent on-disk segment store with atomic publish (WP06, FND-05).
//!
//! This is the production replacement for the in-memory store. A segment is
//! written to `<id>.part`, flushed, and only then renamed to its final
//! `<id>.<ext>` name — so a crash can leave an unfinished `.part`, never a
//! half-written "published" segment. Every publish records a sha256 and the
//! manifest is persisted atomically. Disk admission is a hard reserve floor;
//! when the measured free space drops below it, writes are refused with a typed
//! error instead of filling the volume. Ids are deserialised from the manifest,
//! so an id must be a plain path component before it names a file.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::disk::{DiskReserve, FreeSpaceProbe, DEFAULT_RESERVE_BYTES};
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

pub(crate) fn sha256_file(path: &Path) -> Result<String, CaptureError> {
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

/// Whether `value` is one plain path component: something a store may join onto
/// its root without leaving the root.
///
/// The rules are the ones `wind_workspace::resources::identity` applies to a
/// path-like resource key
/// (`runtime/workspace/wind-workspace/src/resources/identity.rs:127-166`),
/// which is the repo's existing answer to "may this key name a file": it
/// unifies `\` with `/`, drops empty and `.` components, and refuses a `..` that
/// pops nothing (`EscapesAnchor`) or a name carrying a NUL. `wind-capture`
/// cannot call that function — `wind-workspace` is not among its allowed edges
/// (`apps/cli/src/deps.rs:447`) — so the rules are restated here rather than
/// imported.
///
/// Two Windows rules are added on top of them, because a name that Windows
/// rewrites is a name two different ids can both be spelled as: a drive or
/// stream `:` (`identity.rs:134-141` treats a drive prefix as a prefix; here
/// no prefix is ever allowed) and a trailing `.` or space, which Win32 strips.
///
/// Note this is a *predicate*, not a normalizer. A name that is not already
/// plain is refused, never rewritten: coercing `../x` to `x` would address a
/// different file, which is exactly the failure a manifest edit is trying to
/// cause.
fn is_plain_component(value: &str) -> bool {
    if value.is_empty() || value == "." || value == ".." {
        return false;
    }
    if value.ends_with('.') || value.ends_with(' ') {
        return false;
    }
    !value
        .chars()
        .any(|c| matches!(c, '/' | '\\' | ':' | '\0') || c.is_control())
}

/// Refuse a store name that is not a plain component, before it becomes a path.
pub(crate) fn ensure_plain_component(label: &str, value: &str) -> Result<(), CaptureError> {
    if is_plain_component(value) {
        return Ok(());
    }
    Err(CaptureError::InvalidRequest(format!(
        "refusing {label} {value:?}: a store name must be a single path component \
         (no separator, drive, stream or control character, and no trailing dot or space)"
    )))
}

/// A persistent segment store rooted at a directory on a real filesystem.
pub struct DiskSegmentStore {
    root: PathBuf,
    format: SegmentFormat,
    reserve: DiskReserve,
    /// Virtual free space injected by a test. It wins over the probe so a test
    /// never has to fill a real volume.
    virtual_free: Option<u64>,
    /// The real free-space answer. `None` until a composition root wires one,
    /// which is a *stated* gap, not an assumed infinite volume.
    probe: Option<Box<dyn FreeSpaceProbe>>,
    staged: BTreeMap<String, PathBuf>,
    published: BTreeMap<String, PathBuf>,
    artifacts: BTreeMap<String, PathBuf>,
    manifest: Vec<SegmentRecord>,
}

impl DiskSegmentStore {
    /// Open (or create) a store. Existing `.part` files are staged and
    /// existing published files are indexed so crash recovery sees them.
    ///
    /// A store opened this way enforces a real floor
    /// ([`DEFAULT_RESERVE_BYTES`]) but measures nothing: with no probe wired,
    /// [`Self::available_bytes`] is `None` and admission is unmeasured. Attach
    /// the real answer with [`Self::with_free_space_probe`].
    pub fn open(root: impl AsRef<Path>, format: SegmentFormat) -> Result<Self, CaptureError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|error| io_error(&root, error))?;
        fs::create_dir_all(root.join(ARTIFACT_DIR)).map_err(|error| io_error(&root, error))?;

        let mut store = Self {
            root,
            format,
            reserve: DiskReserve::new(DEFAULT_RESERVE_BYTES),
            virtual_free: None,
            probe: None,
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

    /// Attach the volume's real free-space answer. The composition root owns
    /// this wiring; see [`FreeSpaceProbe`] for why the capability cannot probe
    /// the volume itself and what the adapter looks like.
    pub fn with_free_space_probe(mut self, probe: Box<dyn FreeSpaceProbe>) -> Self {
        self.probe = Some(probe);
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn format(&self) -> SegmentFormat {
        self.format
    }

    /// Set the *virtual* free space used for reserve checks. Tests inject a
    /// low limit here instead of filling the real volume. It overrides the
    /// probe; call [`Self::available_bytes`] to see which answer is in force.
    pub fn set_available_bytes(&mut self, available_bytes: u64) {
        self.virtual_free = Some(available_bytes);
    }

    /// The free-space answer in force, or `None` when nothing measured it.
    ///
    /// `None` is reported as `None` rather than as a huge number: the whole
    /// defect this replaces was a fabricated "infinite free space" that made
    /// an unenforced floor look enforced.
    pub fn available_bytes(&self) -> Option<u64> {
        self.virtual_free
            .or_else(|| self.probe.as_deref()?.available_bytes(&self.root))
    }

    /// Whether a real probe is attached. `false` means the floor below is
    /// configured but unmeasured, which a caller may want to report.
    pub fn has_free_space_probe(&self) -> bool {
        self.probe.is_some()
    }

    /// Refuse a write that would cross the reserve floor. Unmeasured free
    /// space is admitted; see [`DiskReserve::admit_measured`].
    pub fn admit(&self, write_bytes: u64) -> Result<(), CaptureError> {
        self.reserve
            .admit_measured(self.available_bytes(), write_bytes)
    }

    /// The staging `.part` path for a segment.
    ///
    /// Pure: it builds a path and touches nothing. Every operation that
    /// *reads or writes* through it validates the id first (see
    /// [`is_plain_component`]), so an id from the manifest can never address a
    /// file outside `root`.
    pub fn staging_path(&self, id: &SegmentId) -> PathBuf {
        self.root.join(format!("{}.part", id.0))
    }

    /// The final published path for a segment. Pure, like
    /// [`Self::staging_path`].
    pub fn final_path(&self, id: &SegmentId) -> PathBuf {
        self.root
            .join(format!("{}.{}", id.0, self.format.extension()))
    }

    /// The id must be a plain component before it can name a file.
    ///
    /// The store's own staging suffix is refused too: `scan` inverts a name by
    /// stripping a literal `.part` (see [`Self::scan`]), so an id that already
    /// ends in it names two different files and breaks that inversion.
    fn check_id(&self, id: &SegmentId) -> Result<(), CaptureError> {
        ensure_plain_component("segment id", &id.0)?;
        if id.0.ends_with(".part") {
            return Err(CaptureError::InvalidRequest(format!(
                "refusing segment id {id:?}: it ends in the staging suffix .part"
            )));
        }
        Ok(())
    }

    /// Create/truncate the staging file so an external muxer can write it.
    pub fn create_staging(&mut self, id: &SegmentId) -> Result<PathBuf, CaptureError> {
        self.check_id(id)?;
        let path = self.staging_path(id);
        File::create(&path).map_err(|error| io_error(&path, error))?;
        self.staged.insert(id.0.clone(), path.clone());
        Ok(path)
    }

    /// Flush and atomically move a staged file to its final name, returning a
    /// sha256/byte-length receipt.
    pub fn publish_part(&mut self, id: &SegmentId) -> Result<PublishReceipt, CaptureError> {
        self.check_id(id)?;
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
        if final_path.exists() {
            // Fail closed: a published segment is never silently replaced, even
            // if a caller reissues an id.
            return Err(CaptureError::StoreIo {
                path: final_path.to_string_lossy().to_string(),
                reason: format!("refusing to replace the published segment {id}"),
            });
        }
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
        let records: Vec<SegmentRecord> =
            serde_json::from_slice(&bytes).map_err(|error| CaptureError::StoreIo {
                path: path.to_string_lossy().to_string(),
                reason: format!("invalid manifest json: {error}"),
            })?;
        // The manifest is the one place ids arrive from outside the store. A
        // name that cannot be a file inside `root` means the manifest was
        // edited, and every recovery path below would then stat, hash or
        // rename that name. Refuse the manifest rather than recover from a
        // lie, and drop no evidence silently.
        for record in &records {
            self.check_id(&record.segment_id)
                .map_err(|error| CaptureError::StoreIo {
                    path: path.to_string_lossy().to_string(),
                    reason: format!("manifest segment id is not a plain name: {error}"),
                })?;
        }
        Ok(records)
    }

    fn write_manifest_file(&self, records: &[SegmentRecord]) -> Result<(), CaptureError> {
        let path = self.manifest_path();
        let tmp = self.root.join(format!("{MANIFEST_FILE}.tmp"));
        let bytes = serde_json::to_vec_pretty(records).map_err(|error| CaptureError::StoreIo {
            path: path.to_string_lossy().to_string(),
            reason: error.to_string(),
        })?;
        // Flushed before the rename, exactly like a published segment: a
        // manifest that survives the rename must be on the device.
        let mut file = File::create(&tmp).map_err(|error| io_error(&tmp, error))?;
        file.write_all(&bytes)
            .map_err(|error| io_error(&tmp, error))?;
        file.sync_all().map_err(|error| io_error(&tmp, error))?;
        drop(file);
        fs::rename(&tmp, &path).map_err(|error| io_error(&path, error))?;
        Ok(())
    }

    fn scan(&mut self) -> Result<(), CaptureError> {
        let extension = format!(".{}", self.format.extension());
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
            } else if let Some(key) = name.strip_suffix(&extension) {
                // The key must invert `final_path`, so the extension is removed
                // as a literal suffix exactly once.
                self.published.insert(key.to_string(), path);
            }
        }
        // Artifacts are indexed too: a reopened store must see the evidence it
        // already holds, both so `artifact` finds it and so an export refuses an
        // id that is taken before it spends time decoding every source.
        let dir = self.root.join(ARTIFACT_DIR);
        let entries = fs::read_dir(&dir).map_err(|error| io_error(&dir, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| io_error(&dir, error))?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            self.artifacts.insert(name.to_string(), path);
        }
        Ok(())
    }

    fn artifact_path(&self, artifact_id: &str) -> PathBuf {
        self.root.join(ARTIFACT_DIR).join(artifact_id)
    }
}

impl SegmentStore for DiskSegmentStore {
    fn write_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.check_id(id)?;
        self.admit(bytes.len() as u64)?;
        let path = self.staging_path(id);
        fs::write(&path, bytes).map_err(|error| io_error(&path, error))?;
        self.staged.insert(id.0.clone(), path);
        Ok(())
    }

    fn append_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.check_id(id)?;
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

    fn remove_published(&mut self, id: &SegmentId) -> Result<(), CaptureError> {
        ensure_plain_component("segment id", &id.0)?;
        let path = self
            .published
            .remove(&id.0)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        // The caller has already dropped the manifest row, so the record is gone
        // before the bytes are. A crash between the two leaves an orphan, which
        // recovery surfaces and preserves — a record claiming media that does not
        // exist would read as a crash, and that is the worse of the two.
        std::fs::remove_file(&path).map_err(|error| io_error(&path, error))
    }

    fn persist_manifest(&mut self, records: &[SegmentRecord]) -> Result<(), CaptureError> {
        self.manifest = records.to_vec();
        self.write_manifest_file(records)
    }

    fn load_manifest(&self) -> Vec<SegmentRecord> {
        self.manifest.clone()
    }

    fn write_artifact(&mut self, artifact_id: &str, bytes: &[u8]) -> Result<(), CaptureError> {
        ensure_plain_component("artifact id", artifact_id)?;
        let path = self.artifact_path(artifact_id);
        // The filesystem is the authority, not the in-RAM index: the promise is
        // that evidence on disk is never replaced, and an index is empty on
        // every restart until it is rebuilt. `error.rs:67` and the export
        // contract both say so, so this is a disk check.
        if path.exists() {
            return Err(CaptureError::ArtifactExists {
                artifact_id: artifact_id.to_string(),
            });
        }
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
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    /// A free-space answer a test controls. Deliberately not
    /// `set_available_bytes`: this proves the store *reads a provider* rather
    /// than holding a number it was handed once. The `Arc` handle is what lets
    /// the test move the volume between admissions.
    struct FakeProbe(Arc<AtomicU64>);

    impl FreeSpaceProbe for FakeProbe {
        fn available_bytes(&self, _path: &Path) -> Option<u64> {
            Some(self.0.load(Ordering::Relaxed))
        }
    }

    /// A provider that cannot measure its volume at all.
    struct UnmeasurableProbe;

    impl FreeSpaceProbe for UnmeasurableProbe {
        fn available_bytes(&self, _path: &Path) -> Option<u64> {
            None
        }
    }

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
        assert!(store.write_staged(&SegmentId::new(1), &[0u8; 100]).is_err());
        store.set_available_bytes(100_000);
        assert!(store.write_staged(&SegmentId::new(2), b"ok").is_ok());
    }

    #[test]
    fn a_published_file_is_indexed_by_exactly_one_suffix() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("seg-000001.mp4.mp4"), b"bytes").unwrap();
        let store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
        let ids = store.published_ids();
        assert_eq!(ids, vec![SegmentId("seg-000001.mp4".to_string())]);
        // The key inverts `final_path`, so the store addresses the real file.
        assert_eq!(
            store.published_path(&ids[0]).unwrap(),
            store.final_path(&ids[0])
        );
    }

    #[test]
    fn a_published_file_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        let id = SegmentId::new(1);
        store.write_staged(&id, b"first").unwrap();
        store.publish(&id).unwrap();

        store.write_staged(&id, b"second").unwrap();
        assert!(store.publish(&id).is_err());
        assert_eq!(store.published(&id).unwrap(), b"first");
    }

    #[test]
    fn a_restarted_store_does_not_reissue_a_published_segment_id() {
        let dir = tempfile::tempdir().unwrap();
        let (first_id, first_sha) = {
            let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
            let mut ledger = SegmentLedger::new();
            let record = ledger
                .begin(&mut store, Codec::H264, "seg", false, 0)
                .unwrap();
            ledger
                .append(&mut store, &record.segment_id, b"frames", 10, 0)
                .unwrap();
            let finalized = ledger
                .finalize(&mut store, &record.segment_id, 1_000, None)
                .unwrap();
            (record.segment_id, finalized.sha256)
        };

        // Restart: a fresh store index and a fresh ledger over the same directory.
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "seg", false, 2_000)
            .unwrap();
        assert_ne!(
            record.segment_id, first_id,
            "a published id must never be reissued"
        );
        ledger
            .append(&mut store, &record.segment_id, b"new-frames", 10, 0)
            .unwrap();
        ledger
            .finalize(&mut store, &record.segment_id, 3_000, None)
            .unwrap();

        // The earlier recording's bytes survived the restart untouched.
        let reopened = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        assert_eq!(checksum(&reopened.published(&first_id).unwrap()), first_sha);
        assert!(reopened.is_published(&record.segment_id));
    }

    // --- defect 1: the reserve is no longer a no-op in production ---

    /// The store reads the answer from the provider it was given: low free
    /// space refuses the write, a recovered volume admits it. No real volume is
    /// touched, and no virtual override is involved.
    #[test]
    fn a_configured_free_space_probe_gates_admission() {
        let dir = tempfile::tempdir().unwrap();
        let free = Arc::new(AtomicU64::new(1_050));
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4)
            .unwrap()
            .with_reserve(DiskReserve::new(1_000))
            .with_free_space_probe(Box::new(FakeProbe(free.clone())));

        assert!(store.has_free_space_probe());
        assert_eq!(store.available_bytes(), Some(1_050));

        let refused = SegmentId::new(1);
        let error = store.write_staged(&refused, &[0u8; 100]).unwrap_err();
        assert!(
            matches!(error, CaptureError::DiskReserve { .. }),
            "a probe reporting 1050 free must refuse 100 bytes under a 1000 floor: {error:?}"
        );
        assert!(!store.staging_path(&refused).exists());
        assert!(store.admit(100).is_err());

        // The provider is consulted per admission, not cached at open.
        free.store(100_000, Ordering::Relaxed);
        assert_eq!(store.available_bytes(), Some(100_000));
        let admitted = SegmentId::new(2);
        store.write_staged(&admitted, &[0u8; 100]).unwrap();
        assert!(store.staged(&admitted).is_some());
    }

    /// A store with no provider must say it does not know, and must carry a
    /// real floor. The old default claimed infinite free space and a floor of
    /// zero, which is what made `admit` always succeed.
    #[test]
    fn an_unprobed_store_states_that_free_space_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        assert!(!store.has_free_space_probe());
        // Not `Some(u64::MAX)`: unknown is unknown.
        assert_eq!(store.available_bytes(), None);
        // A floor of zero is not a floor.
        assert_eq!(store.reserve.reserve_bytes, DEFAULT_RESERVE_BYTES);
    }

    /// The default floor is live the moment any answer exists, including a
    /// provider that cannot measure its volume at all.
    #[test]
    fn the_default_floor_applies_to_whatever_the_provider_reports() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg)
            .unwrap()
            .with_free_space_probe(Box::new(FakeProbe(Arc::new(AtomicU64::new(1_024)))));
        assert_eq!(store.available_bytes(), Some(1_024));
        assert!(
            store.admit(1).is_err(),
            "1024 bytes free is under the default floor"
        );

        let unmeasurable = DiskSegmentStore::open(dir.path().join("u"), SegmentFormat::Wseg)
            .unwrap()
            .with_free_space_probe(Box::new(UnmeasurableProbe));
        assert_eq!(unmeasurable.available_bytes(), None);
        assert!(
            unmeasurable.admit(1).is_ok(),
            "an unmeasurable volume is not a full volume"
        );
    }

    // --- defect 2: an id never becomes a path unvalidated ---

    /// Every hostile shape is refused with a named error, and the file it aimed
    /// at is neither created nor read. `root` is a subdirectory, so `../x`
    /// would land next to it — inside the tempdir, not outside the volume.
    #[test]
    fn a_hostile_segment_id_is_refused_and_touches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let mut store = DiskSegmentStore::open(&root, SegmentFormat::Wseg).unwrap();

        for hostile in [
            "../x",
            "a/b",
            "..\\x",
            "C:\\Windows\\System32\\foo",
            "/etc/passwd",
            "",
            "./x",
            ".",
            "..",
            "seg-000001.part",
            "seg-000001:stream",
            "seg-000001.",
        ] {
            let id = SegmentId(hostile.to_string());
            let error = store.write_staged(&id, b"payload").unwrap_err();
            assert!(
                matches!(error, CaptureError::InvalidRequest(_)),
                "{hostile:?} must be refused, got {error:?}"
            );
            assert!(store.append_staged(&id, b"more").is_err(), "{hostile:?}");
            assert!(store.create_staging(&id).is_err(), "{hostile:?}");
            assert!(store.publish_part(&id).is_err(), "{hostile:?}");
            assert!(store.staged(&id).is_none(), "{hostile:?}");

            // Nothing escaped, and nothing was indexed under the hostile name.
            assert!(!dir.path().join("x.part").exists(), "{hostile:?}");
            assert!(!dir.path().join("etc").exists(), "{hostile:?}");
            assert!(!root.join("a").exists(), "{hostile:?}");
            assert!(!root.join("Windows").exists(), "{hostile:?}");
            assert!(store.staged_ids().is_empty(), "{hostile:?}");
        }

        // A hostile artifact id is the same class of mistake.
        let error = store.write_artifact("../escape", b"payload").unwrap_err();
        assert!(
            matches!(error, CaptureError::InvalidRequest(_)),
            "{error:?}"
        );
        assert!(!dir.path().join("escape").exists());
    }

    /// The rule is a predicate, not a normalizer: a plain name is untouched.
    /// Ids this store really mints (`seg-000001`, `src/segments/mod.rs:32`) and
    /// artifact ids (`art_1`, `segments/export.rs:119`) must keep working, and
    /// an interior dot must survive because `scan` inverts the extension by
    /// stripping a literal suffix from a real filename.
    #[test]
    fn a_valid_id_round_trips() {
        let valid = ["seg-000001", "seg-000001.mp4", "art_1", "a b"];
        for name in valid {
            assert!(is_plain_component(name), "{name:?} must stay usable");
        }
        // A name Windows rewrites is a name two ids can both be spelled as.
        for invalid in ["a.", "a ", "..", ".", "a\\", "a/b", "a:b"] {
            assert!(!is_plain_component(invalid), "{invalid:?} must be refused");
        }

        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        for index in 1..=3 {
            let id = SegmentId(index.to_string()); // not the minted shape
            store.write_staged(&id, b"payload").unwrap();
            assert_eq!(store.staged(&id).unwrap(), b"payload");
            store.publish(&id).unwrap();
            assert_eq!(store.published(&id).unwrap(), b"payload");
        }
        store.write_artifact("art_1", b"merged").unwrap();
        assert_eq!(store.artifact("art_1").unwrap(), b"merged");
        assert_eq!(store.staged_ids().len() + store.published_ids().len(), 3);
    }

    /// The ids come off the disk, so the store owns them; only the manifest is
    /// edited from outside. A manifest carrying an id that is not a plain name
    /// makes the store refuse to open rather than recover from a lie.
    #[test]
    fn a_manifest_with_a_hostile_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
            let mut ledger = SegmentLedger::new();
            let record = ledger
                .begin(&mut store, Codec::H264, "seg", false, 0)
                .unwrap();
            ledger
                .append(&mut store, &record.segment_id, b"frames", 10, 0)
                .unwrap();
            ledger
                .finalize(&mut store, &record.segment_id, 1_000, None)
                .unwrap();
        }

        let manifest = dir.path().join("manifest.json");
        let text = fs::read_to_string(&manifest).unwrap();
        let tampered = text.replace("seg-000001", "../Windows/System32/foo");
        fs::write(&manifest, &tampered).unwrap();

        let error = match DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg) {
            Ok(_) => panic!("a tampered manifest must not open"),
            Err(error) => error,
        };
        assert!(
            matches!(error, CaptureError::StoreIo { .. }),
            "a tampered manifest must not open: {error:?}"
        );
        assert!(error.to_string().contains("plain name"), "{error}");
    }

    // --- defect 2b: the artifact overwrite guard is a durability promise ---

    /// `error.rs:67` and `segments/export.rs:6` both say evidence is never
    /// overwritten. An in-RAM index cannot promise that across a restart, so
    /// the guard reads the filesystem.
    #[test]
    fn an_artifact_is_never_overwritten_after_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
            store.write_artifact("art_1", b"first").unwrap();
        }

        let mut reopened = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
        assert_eq!(
            reopened.artifact("art_1").unwrap(),
            b"first",
            "a reopened store must see the evidence it already holds"
        );

        let error = reopened.write_artifact("art_1", b"second").unwrap_err();
        assert!(
            matches!(error, CaptureError::ArtifactExists { .. }),
            "bytes on disk are evidence; a restart must not make them writable again: {error:?}"
        );
        assert_eq!(
            fs::read(dir.path().join("artifacts").join("art_1")).unwrap(),
            b"first"
        );

        // A fresh id still works, so the guard is not simply "never write".
        reopened.write_artifact("art_2", b"other").unwrap();
        assert_eq!(reopened.artifact("art_2").unwrap(), b"other");
    }
}
