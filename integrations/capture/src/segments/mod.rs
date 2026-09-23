//! Segment ledger, staging and atomic publish (WA06.P3.T1/T2).
//!
//! A segment moves `writing -> finalized -> verified`. Bytes are staged first
//! and only published atomically on finalize, so a crash leaves an unfinished
//! tail instead of a half-written "successful" file. The ledger's manifest is
//! persisted incrementally, which is exactly what crash recovery reconciles.

pub mod container;
pub mod disk;
pub mod export;
pub mod recovery;

pub use disk::{DiskSegmentStore, PublishReceipt, SegmentFormat};
pub use export::ExportedArtifact;
pub use recovery::RecoveryReport;

use std::collections::BTreeMap;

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
    fn publish(&mut self, id: &SegmentId) -> Result<(), CaptureError>;
    fn published(&self, id: &SegmentId) -> Option<Vec<u8>>;
    fn is_published(&self, id: &SegmentId) -> bool;
    fn remove_staged(&mut self, id: &SegmentId);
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
        self.staged.get(&id.0).cloned()
    }

    fn publish(&mut self, id: &SegmentId) -> Result<(), CaptureError> {
        if self.fail_publish.as_ref() == Some(id) {
            return Err(CaptureError::InvalidRequest(format!(
                "injected publish failure for {id}"
            )));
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
    next_index: u64,
    records: Vec<SegmentRecord>,
}

impl SegmentLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuild a ledger from a persisted manifest (used after recovery).
    pub fn adopt(records: Vec<SegmentRecord>) -> Self {
        let next_index = records.len() as u64;
        Self {
            next_index,
            records,
        }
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
        self.next_index += 1;
        let record = SegmentRecord::writing(
            SegmentId::new(self.next_index),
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

    pub fn open_segment(&self) -> Option<&SegmentRecord> {
        self.records
            .iter()
            .rev()
            .find(|record| record.state == SegmentState::Writing)
    }

    /// Append encoded units to the open segment and update its metadata.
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
        let byte_len = store.staged(id).map(|data| data.len() as u64).unwrap_or(0);
        let record = &mut self.records[index];
        record.byte_len = byte_len;
        record.frame_count = record.frame_count.saturating_add(frames);
        record.dropped_frames = record.dropped_frames.saturating_add(dropped);
        store.persist_manifest(&self.records)?;
        Ok(())
    }

    /// Finalize: wrap staged payload, publish atomically, persist metadata.
    pub fn finalize(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
        ended_at_ms: u64,
        reason: Option<String>,
    ) -> Result<SegmentRecord, CaptureError> {
        let index = self.writing_index(id)?;
        let payload = store
            .staged(id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        let started_at_ms = self.records[index].started_at_ms;
        let duration_ms = ended_at_ms.saturating_sub(started_at_ms);
        let duration_ms = duration_ms.min(u64::from(u32::MAX)) as u32;
        let codec = self.records[index].codec;
        let has_audio = self.records[index].has_audio;
        let frame_count = self.records[index].frame_count;
        let container = container::encode(codec, has_audio, duration_ms, frame_count, &payload);
        let digest = sha256_hex(&container);
        store.write_staged(id, &container)?;
        store.publish(id)?;
        {
            let record = &mut self.records[index];
            record.state = SegmentState::Finalized;
            record.ended_at_ms = Some(ended_at_ms);
            record.time_span_ms = duration_ms as u64;
            record.byte_len = container.len() as u64;
            record.sha256 = digest;
            record.recovery_required = false;
            record.finalize_reason = reason;
        }
        store.persist_manifest(&self.records)?;
        Ok(self.records[index].clone())
    }

    /// Verify a finalized segment by decoding its published bytes.
    pub fn verify(
        &mut self,
        store: &dyn SegmentStore,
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
        let bytes = store
            .published(id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        container::decode(&bytes)?;
        if sha256_hex(&bytes) != self.records[index].sha256 {
            return Err(CaptureError::VerificationFailed {
                segment_id: id.0.clone(),
            });
        }
        self.records[index].state = SegmentState::Verified;
        self.records[index].recovery_required = false;
        Ok(self.records[index].clone())
    }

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_roundtrips_through_writing_finalized_verified() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 1_000)
            .unwrap();
        ledger
            .append(&mut store, &record.segment_id, b"frame-bytes", 30, 0)
            .unwrap();
        let finalized = ledger
            .finalize(&mut store, &record.segment_id, 3_000, None)
            .unwrap();
        assert_eq!(finalized.state, SegmentState::Finalized);
        assert_eq!(finalized.time_span_ms, 2_000);
        assert!(store.is_published(&record.segment_id));

        let verified = ledger.verify(&store, &record.segment_id).unwrap();
        assert_eq!(verified.state, SegmentState::Verified);
        assert!(container::decode(&store.published(&record.segment_id).unwrap()).is_ok());
    }

    #[test]
    fn a_writing_segment_cannot_be_verified() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 0)
            .unwrap();
        assert!(matches!(
            ledger.verify(&store, &record.segment_id),
            Err(CaptureError::SegmentNotFinalized { .. })
        ));
    }
}
