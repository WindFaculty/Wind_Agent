//! Segment ledger, staging and atomic publish (WA06.P3.T1/T2).
//!
//! A segment moves `writing -> finalized -> verified`. Bytes are staged first
//! and only published atomically on finalize, so a crash leaves an unfinished
//! tail instead of a half-written "successful" file. The ledger's manifest is
//! persisted on every change of a record's *shape* â€” `begin`, `finalize`,
//! `verify` and `forget` â€” which is exactly what crash recovery reconciles; the
//! per-frame counters in between are advisory (see [`SegmentLedger::append`]).
//!
//! Two kinds of finalized segment exist and they are told apart by the bytes,
//! not by a promise: [`SegmentLedger::finalize`] frames its payload into the
//! internal `WSEG` container, and [`SegmentLedger::finalize_container`] publishes
//! a finished real container (H.264/AAC MP4, MKV) verbatim, which is what
//! invariant 9 (`ARCHITECTURE.md:31`) requires of the native media path.

pub mod container;
pub mod disk;
pub mod export;
pub mod recovery;

pub use disk::{DiskSegmentStore, PublishReceipt, SegmentFormat};
pub use export::ExportedArtifact;
pub use recovery::RecoveryReport;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::encoding::Codec;
use crate::error::CaptureError;

/// Stable segment identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SegmentId(pub String);

impl SegmentId {
    pub fn new(index: u64) -> Self {
        Self(format!("seg-{index:06}"))
    }

    /// The ordinal this id was minted from, or `None` for any other name.
    pub fn index(&self) -> Option<u64> {
        self.0.strip_prefix("seg-")?.parse().ok()
    }
}

impl std::fmt::Display for SegmentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SegmentState {
    Writing,
    Finalized,
    Verified,
}

impl SegmentState {
    pub fn as_str(self) -> &'static str {
        match self {
            SegmentState::Writing => "writing",
            SegmentState::Finalized => "finalized",
            SegmentState::Verified => "verified",
        }
    }
}

/// Durable metadata for one segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentRecord {
    pub segment_id: SegmentId,
    pub state: SegmentState,
    pub codec: Codec,
    pub container: String,
    pub has_audio: bool,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub time_span_ms: u64,
    pub byte_len: u64,
    pub sha256: String,
    pub frame_count: u32,
    pub dropped_frames: u32,
    pub recovery_required: bool,
    pub finalize_reason: Option<String>,
}

impl SegmentRecord {
    fn writing(
        id: SegmentId,
        codec: Codec,
        container: String,
        has_audio: bool,
        started_at_ms: u64,
    ) -> Self {
        Self {
            segment_id: id,
            state: SegmentState::Writing,
            codec,
            container,
            has_audio,
            started_at_ms,
            ended_at_ms: None,
            time_span_ms: 0,
            byte_len: 0,
            sha256: String::new(),
            frame_count: 0,
            dropped_frames: 0,
            recovery_required: false,
            finalize_reason: None,
        }
    }

    /// The container this record's published bytes must actually carry, or
    /// `None` for a `container` string this build does not understand.
    ///
    /// This field used to be write-only metadata: `finalize` framed every
    /// payload in a `WSEG` whatever it said, so a record could declare `mp4`
    /// while holding `WSEG` bytes. It is the claim half of
    /// [`container::validate`], and it is written by finalize, which is the only
    /// thing that knows what it produced.
    pub fn format(&self) -> Option<SegmentFormat> {
        container::format_of(&self.container)
    }

    pub fn is_decodable(&self) -> bool {
        matches!(self.state, SegmentState::Finalized | SegmentState::Verified)
            && !self.recovery_required
    }
}

/// What the ledger needs from storage. Media bytes never travel through the
/// event/JSON control plane; this port keeps them behind a boundary.
pub trait SegmentStore {
    fn write_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError>;
    fn append_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError>;
    fn staged(&self, id: &SegmentId) -> Option<Vec<u8>>;
    /// Publish staged bytes under `id`. An id that already holds published
    /// bytes is refused, never replaced: a segment id is unique per store.
    fn publish(&mut self, id: &SegmentId) -> Result<(), CaptureError>;
    fn published(&self, id: &SegmentId) -> Option<Vec<u8>>;
    fn is_published(&self, id: &SegmentId) -> bool;
    fn remove_staged(&mut self, id: &SegmentId);
    /// Delete a published segment's bytes.
    ///
    /// Deliberately has **no default success path**: a store that cannot delete
    /// must say so rather than report a reclaim it did not perform, because the
    /// only reason to ask is that the volume is full (invariant 7). The default
    /// therefore fails closed.
    ///
    /// The caller owns the other half of the operation â€” the manifest entry â€”
    /// through [`SegmentLedger::forget`], and must drop it *before* calling this:
    /// a record whose bytes are gone is a recovery tail, whereas bytes with no
    /// record are an orphan recovery surfaces and preserves. See
    /// [`crate::retention::reclaim_published`].
    fn remove_published(&mut self, _id: &SegmentId) -> Result<(), CaptureError> {
        Err(CaptureError::InvalidRequest(
            "this segment store does not implement published-segment reclamation".to_string(),
        ))
    }
    fn staged_ids(&self) -> Vec<SegmentId>;
    fn published_ids(&self) -> Vec<SegmentId>;
    fn persist_manifest(&mut self, records: &[SegmentRecord]) -> Result<(), CaptureError>;
    fn load_manifest(&self) -> Vec<SegmentRecord>;
    fn write_artifact(&mut self, artifact_id: &str, bytes: &[u8]) -> Result<(), CaptureError>;
    fn artifact(&self, artifact_id: &str) -> Option<Vec<u8>>;
}

/// Deterministic in-memory store used by tests and the fixture backend. It
/// models a staging directory plus an atomic publish into the published set.
#[derive(Debug, Default, Clone)]
pub struct InMemorySegmentStore {
    staged: BTreeMap<String, Vec<u8>>,
    published: BTreeMap<String, Vec<u8>>,
    artifacts: BTreeMap<String, Vec<u8>>,
    manifest: Vec<SegmentRecord>,
    fail_publish: Option<SegmentId>,
    /// Counts how often a staged payload was read back, so a test can assert on
    /// the call instead of on timing.
    staged_reads: Cell<usize>,
}

impl InMemorySegmentStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inject a publish failure so recovery can be exercised deterministically.
    pub fn fail_publish_for(mut self, id: SegmentId) -> Self {
        self.fail_publish = Some(id);
        self
    }

    /// How many times [`SegmentStore::staged`] has been called on this store.
    pub fn staged_reads(&self) -> usize {
        self.staged_reads.get()
    }

    pub fn overwrite_manifest_for_test(&mut self, records: Vec<SegmentRecord>) {
        self.manifest = records;
    }
}

impl SegmentStore for InMemorySegmentStore {
    fn write_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.staged.insert(id.0.clone(), bytes.to_vec());
        Ok(())
    }

    fn append_staged(&mut self, id: &SegmentId, bytes: &[u8]) -> Result<(), CaptureError> {
        self.staged
            .entry(id.0.clone())
            .or_default()
            .extend_from_slice(bytes);
        Ok(())
    }

    fn staged(&self, id: &SegmentId) -> Option<Vec<u8>> {
        self.staged_reads.set(self.staged_reads.get() + 1);
        self.staged.get(&id.0).cloned()
    }

    fn publish(&mut self, id: &SegmentId) -> Result<(), CaptureError> {
        if self.fail_publish.as_ref() == Some(id) {
            return Err(CaptureError::InvalidRequest(format!(
                "injected publish failure for {id}"
            )));
        }
        if self.published.contains_key(&id.0) {
            return Err(CaptureError::StoreIo {
                path: id.0.clone(),
                reason: format!("refusing to replace the published segment {id}"),
            });
        }
        let bytes = self
            .staged
            .remove(&id.0)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        self.published.insert(id.0.clone(), bytes);
        Ok(())
    }

    fn published(&self, id: &SegmentId) -> Option<Vec<u8>> {
        self.published.get(&id.0).cloned()
    }

    fn is_published(&self, id: &SegmentId) -> bool {
        self.published.contains_key(&id.0)
    }

    fn remove_staged(&mut self, id: &SegmentId) {
        self.staged.remove(&id.0);
    }

    fn remove_published(&mut self, id: &SegmentId) -> Result<(), CaptureError> {
        if self.published.remove(&id.0).is_some() {
            Ok(())
        } else {
            Err(CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })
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
        Ok(())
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
        self.artifacts
            .insert(artifact_id.to_string(), bytes.to_vec());
        Ok(())
    }

    fn artifact(&self, artifact_id: &str) -> Option<Vec<u8>> {
        self.artifacts.get(artifact_id).cloned()
    }
}

/// A hash of container bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The segment lifecycle ledger. Holds metadata only; bytes live in the store.
#[derive(Debug, Clone, Default)]
pub struct SegmentLedger {
    /// Every ordinal this ledger has minted, so no id is reused even after a
    /// segment is dropped from `records`.
    taken: BTreeSet<u64>,
    records: Vec<SegmentRecord>,
}

impl SegmentLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuild a ledger from a persisted manifest (used after recovery). Ids
    /// minted by the previous run are reserved, never reissued.
    pub fn adopt(records: Vec<SegmentRecord>) -> Self {
        let taken = records
            .iter()
            .filter_map(|record| record.segment_id.index())
            .collect();
        Self { taken, records }
    }

    pub fn records(&self) -> &[SegmentRecord] {
        &self.records
    }

    /// Begin a new segment. Staging is opened empty and the manifest is
    /// persisted immediately so a crash is recoverable.
    pub fn begin(
        &mut self,
        store: &mut dyn SegmentStore,
        codec: Codec,
        container: &str,
        has_audio: bool,
        started_at_ms: u64,
    ) -> Result<SegmentRecord, CaptureError> {
        let record = SegmentRecord::writing(
            self.allocate_id(store),
            codec,
            container.to_string(),
            has_audio,
            started_at_ms,
        );
        store.write_staged(&record.segment_id, &[])?;
        self.records.push(record.clone());
        store.persist_manifest(&self.records)?;
        Ok(record)
    }

    /// The lowest ordinal no other run has used. Freshness is decided against
    /// the *store* â€” published and staged ids â€” not against this ledger, so a
    /// second recording, an `adopt`ed manifest and a restarted process all
    /// skip ids that are already spoken for.
    fn allocate_id(&mut self, store: &dyn SegmentStore) -> SegmentId {
        let mut index = 1u64;
        loop {
            let candidate = SegmentId::new(index);
            let free = !store
                .published_ids()
                .iter()
                .chain(store.staged_ids().iter())
                .any(|id| id.0 == candidate.0);
            if free && self.taken.insert(index) {
                return candidate;
            }
            index += 1;
        }
    }

    pub fn open_segment(&self) -> Option<&SegmentRecord> {
        self.records
            .iter()
            .rev()
            .find(|record| record.state == SegmentState::Writing)
    }

    /// Append encoded units to the open segment and update its metadata.
    ///
    /// The byte count comes from the caller's slice. It used to be learned by
    /// reading the whole staged buffer back through [`SegmentStore::staged`],
    /// which makes a segment quadratic in bytes: every frame re-read every byte
    /// written so far. `bytes.len()` was the answer all along.
    ///
    /// The manifest is **not** persisted here. Its per-frame counters
    /// (`byte_len`, `frame_count`, `dropped_frames`) are advisory until the
    /// record's shape changes, and what recovery actually needs â€” that an id
    /// exists and is `writing` â€” was persisted by [`Self::begin`]. Persisting
    /// per frame meant a full serialise + fsync + rename per frame, which is the
    /// other half of that quadratic and carries nothing recoverable.
    ///
    /// Ceiling, stated rather than hidden: a crash mid-segment loses this
    /// segment's counters in the *persisted* manifest. That matters in exactly
    /// one place â€” [`recovery::RecoveryReport::lost_bytes`] reports a crashed
    /// tail's persisted `byte_len`, which is now `0` instead of the partial
    /// length. Nothing decides anything on it: `recover` classifies a `writing`
    /// record from its state alone, `finalize` recomputes `byte_len` from the
    /// published bytes, and the live ledger always holds the true count.
    pub fn append(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
        bytes: &[u8],
        frames: u32,
        dropped: u32,
    ) -> Result<(), CaptureError> {
        let index = self.writing_index(id)?;
        store.append_staged(id, bytes)?;
        let record = &mut self.records[index];
        record.byte_len = record.byte_len.saturating_add(bytes.len() as u64);
        record.frame_count = record.frame_count.saturating_add(frames);
        record.dropped_frames = record.dropped_frames.saturating_add(dropped);
        Ok(())
    }

    /// Finalize: wrap the staged payload in the internal container, publish it
    /// atomically, persist the metadata.
    ///
    /// This is the synthetic contract path and it is the only producer of a
    /// `WSEG` segment. A segment whose staged bytes are already a finished real
    /// container must use [`Self::finalize_container`] instead â€” wrapping one in
    /// a `WSEG` is exactly what invariant 9 forbids.
    pub fn finalize(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
        ended_at_ms: u64,
        reason: Option<String>,
    ) -> Result<SegmentRecord, CaptureError> {
        let index = self.writing_index(id)?;
        let payload = self.staged_payload(store, id)?;
        let started_at_ms = self.records[index].started_at_ms;
        let duration_ms = elapsed_ms(started_at_ms, ended_at_ms);
        let codec = self.records[index].codec;
        let has_audio = self.records[index].has_audio;
        let frame_count = self.records[index].frame_count;
        let bytes = container::encode(codec, has_audio, duration_ms, frame_count, &payload);
        self.finish(
            store,
            index,
            ended_at_ms,
            reason,
            SegmentFormat::Wseg,
            bytes,
        )
    }

    /// Finalize a segment whose staged payload is already a finished container:
    /// real H.264/AAC MP4 or MKV bytes from the native muxer.
    ///
    /// [`container::encode`] is skipped, so the published bytes are the muxer
    /// output verbatim and an external player can read them. This is the
    /// difference invariant 9 asks for: before it, this payload was published
    /// *inside* a 16-byte `WSEG` header inside a `.mp4` file, which no decoder
    /// accepts and which the manifest nevertheless described as `mp4`.
    ///
    /// The container comes from the `begin` call that opened the segment, and
    /// the record is rewritten to say it. `"wseg"` is refused here, because
    /// [`Self::finalize`] is the only thing that produces one â€” accepting it here
    /// would let a caller wrap nothing and call the result a real recording.
    ///
    /// The staged bytes are read once, per segment, to hash them. That is
    /// inherent: the port offers no streaming digest, and a segment is finalized
    /// once rather than appended to per frame.
    pub fn finalize_container(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
        ended_at_ms: u64,
        reason: Option<String>,
    ) -> Result<SegmentRecord, CaptureError> {
        let index = self.writing_index(id)?;
        let format = match self.records[index].format() {
            Some(format) if format != SegmentFormat::Wseg => format,
            _ => {
                return Err(CaptureError::InvalidRequest(format!(
                    "segment {id} declares container {:?}, which finalize_container \
                     cannot publish as a real container: declare mp4 or mkv at \
                     begin(), or use finalize() to frame a synthetic payload",
                    self.records[index].container,
                )))
            }
        };
        let bytes = self.staged_payload(store, id)?;
        self.finish(store, index, ended_at_ms, reason, format, bytes)
    }

    /// The staged payload, or a named error when the segment has no staging left.
    fn staged_payload(
        &self,
        store: &dyn SegmentStore,
        id: &SegmentId,
    ) -> Result<Vec<u8>, CaptureError> {
        store
            .staged(id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })
    }

    /// Publish `bytes` as the segment's content and advance the manifest.
    /// `bytes` is already the finished file: framed by `finalize`, verbatim by
    /// `finalize_container`. `format` is written onto the record here, which is
    /// the only place a record's container becomes true â€” `begin` can only
    /// guess at it.
    fn finish(
        &mut self,
        store: &mut dyn SegmentStore,
        index: usize,
        ended_at_ms: u64,
        reason: Option<String>,
        format: SegmentFormat,
        bytes: Vec<u8>,
    ) -> Result<SegmentRecord, CaptureError> {
        let id = self.records[index].segment_id.clone();
        let duration_ms = elapsed_ms(self.records[index].started_at_ms, ended_at_ms);
        let digest = sha256_hex(&bytes);
        store.write_staged(&id, &bytes)?;
        store.publish(&id)?;
        {
            let record = &mut self.records[index];
            record.state = SegmentState::Finalized;
            record.ended_at_ms = Some(ended_at_ms);
            record.time_span_ms = u64::from(duration_ms);
            record.byte_len = bytes.len() as u64;
            record.sha256 = digest;
            record.recovery_required = false;
            record.finalize_reason = reason;
            record.container = container::format_name(format).to_string();
        }
        store.persist_manifest(&self.records)?;
        Ok(self.records[index].clone())
    }

    /// Verify a finalized segment against its published bytes: they must be
    /// present, of the container the record declares, and hash-identical to what
    /// finalize recorded. A segment that fails is marked `recovery_required` and
    /// the mark is persisted â€” the bytes are kept for inspection, but the record
    /// stops being decodable or exportable, on this run and on the next.
    pub fn verify(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
    ) -> Result<SegmentRecord, CaptureError> {
        let index = self
            .records
            .iter()
            .position(|record| record.segment_id == *id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        if self.records[index].state == SegmentState::Writing {
            return Err(CaptureError::SegmentNotFinalized {
                segment_id: id.0.clone(),
                state: SegmentState::Writing.as_str(),
            });
        }
        if let Err(error) = self.check_published(store, index) {
            self.records[index].recovery_required = true;
            store.persist_manifest(&self.records)?;
            return Err(error);
        }
        self.records[index].state = SegmentState::Verified;
        self.records[index].recovery_required = false;
        store.persist_manifest(&self.records)?;
        Ok(self.records[index].clone())
    }

    /// The published bytes must be present, of the container the record names,
    /// and hash-identical to what finalize recorded.
    fn check_published(&self, store: &dyn SegmentStore, index: usize) -> Result<(), CaptureError> {
        let record = &self.records[index];
        let bytes =
            store
                .published(&record.segment_id)
                .ok_or_else(|| CaptureError::SegmentMissing {
                    segment_id: record.segment_id.0.clone(),
                })?;
        container::validate(&bytes, record.format()).map_err(|_| {
            CaptureError::VerificationFailed {
                segment_id: record.segment_id.0.clone(),
            }
        })?;
        if sha256_hex(&bytes) != record.sha256 {
            return Err(CaptureError::VerificationFailed {
                segment_id: record.segment_id.0.clone(),
            });
        }
        Ok(())
    }

    /// The index of the open segment, or a named error.
    ///
    /// A linear scan over `records`, which holds one entry per *segment* and not
    /// per frame: a two-hour recording at one segment per 30 s is a few hundred
    /// entries, so this stays flat where it runs (once per frame) and is left
    /// as it is rather than given an index map that would have to be kept in
    /// step with `forget`.
    fn writing_index(&self, id: &SegmentId) -> Result<usize, CaptureError> {
        let index = self
            .records
            .iter()
            .position(|record| record.segment_id == *id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        if self.records[index].state != SegmentState::Writing {
            return Err(CaptureError::SegmentNotWriting {
                segment_id: id.0.clone(),
                state: self.records[index].state.as_str(),
            });
        }
        Ok(index)
    }

    /// The record this ledger holds for `id`, if any.
    pub fn get(&self, id: &SegmentId) -> Option<&SegmentRecord> {
        self.records.iter().find(|record| record.segment_id == *id)
    }

    /// Drop a segment from the manifest, keeping its ordinal reserved for the
    /// rest of this run (invariant 11: an id is minted from the store, so a
    /// forgotten id is not reissued while this ledger lives).
    ///
    /// **Order matters, and it is the reverse of the obvious one.** Callers must
    /// run this *before* deleting the bytes:
    ///
    /// | state | what `recovery` calls it |
    /// |---|---|
    /// | record, no bytes | a lost tail â€” a failure |
    /// | bytes, no record | an orphan â€” surfaced and preserved |
    ///
    /// So dropping the record first means a crash between the two leaves an
    /// orphan, which recovery already treats as complete media it must not
    /// delete. The other order would leave a record claiming media that does not
    /// exist, which recovery reports as data loss â€” a reclaim that looked like a
    /// crash.
    ///
    /// ponytail: `adopt` rebuilds the reserved set from the records it is given,
    /// so a forgotten id becomes mintable again after a restart. Anything holding
    /// a reference across a restart needs a tombstone the manifest keeps; add one
    /// when that reference exists.
    pub fn forget(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
    ) -> Result<(), CaptureError> {
        if self.get(id).is_none() {
            return Err(CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            });
        }
        self.records.retain(|record| record.segment_id != *id);
        store.persist_manifest(&self.records)
    }
}

/// A segment's elapsed span, clamped to what a `WSEG` header can carry.
fn elapsed_ms(started_at_ms: u64, ended_at_ms: u64) -> u32 {
    ended_at_ms
        .saturating_sub(started_at_ms)
        .min(u64::from(u32::MAX)) as u32
}

/// Whether `id` may be reclaimed from the store.
///
/// Recovery is the authority on what a tail is, so this asks
/// [`recovery::recover`] rather than re-deriving the classification here: a
/// segment recovery cannot confirm *is* the evidence a crash left behind, and
/// deleting it is the one thing recovery is built to prevent (invariant 12).
///
/// ponytail: one decision re-reads and re-hashes every published segment.
/// Reclamation runs when the volume is already under pressure, not per frame, so
/// the cost is bounded; index the store if long recordings reclaim often enough
/// for the full pass to show up in a profile.
pub fn reclaimable(store: &dyn SegmentStore, id: &SegmentId) -> bool {
    let report = recovery::recover(store);
    !report.tails.iter().any(|r| r.segment_id == *id)
        && !report.verified_losses.iter().any(|r| r.segment_id == *id)
        && !report.orphans.contains(id)
}

#[cfg(test)]
// Split out of mod.rs only to keep that file under the size ceiling; these are
// still private-item tests, which is why they live here rather than in a tests/ dir.
#[path = "ledger_tests.rs"]
mod tests;
