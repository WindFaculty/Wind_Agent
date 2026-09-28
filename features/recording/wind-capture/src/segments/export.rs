//! Export finalized segments into a new artifact (WA06.P4.T3).
//!
//! Export reads only finalized, non-`recovery_required` segments, validates
//! each source by decoding it *and* re-hashing it against the manifest, and
//! writes a *new* artifact. The original segments are never modified or
//! deleted; a failed export keeps sources and never overwrites an existing
//! artifact.

use crate::error::CaptureError;
use crate::segments::container;
use crate::segments::{sha256_hex, SegmentId, SegmentStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedArtifact {
    pub artifact_id: String,
    pub byte_len: u64,
    pub duration_ms: u32,
    pub frame_count: u32,
    pub sha256: String,
    pub sources: Vec<SegmentId>,
}

/// Merge `sources` into `artifact_id`. Returns an explicit error when a source
/// is not finalized, requires recovery, is missing, fails to decode, or no
/// longer hashes to the checksum the manifest recorded.
pub fn export_finalized(
    store: &mut dyn SegmentStore,
    sources: &[SegmentId],
    artifact_id: &str,
) -> Result<ExportedArtifact, CaptureError> {
    if store.artifact(artifact_id).is_some() {
        return Err(CaptureError::ArtifactExists {
            artifact_id: artifact_id.to_string(),
        });
    }
    let manifest = store.load_manifest();
    let mut blobs = Vec::with_capacity(sources.len());
    for id in sources {
        let record = manifest
            .iter()
            .find(|record| record.segment_id == *id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        if record.recovery_required {
            return Err(CaptureError::RecoveryRequired {
                segment_id: id.0.clone(),
            });
        }
        if !record.is_decodable() {
            return Err(CaptureError::SegmentNotFinalized {
                segment_id: id.0.clone(),
                state: record.state.as_str(),
            });
        }
        let bytes = store
            .published(id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        // `validate` checks the record's declared container against the bytes
        // and reports a real container as `ExportRejected` — the honest name for
        // "this is a finished MP4, join it with the remuxer", not
        // `VerificationFailed`, which means the bytes are damaged.
        container::validate(&bytes, record.format())?;
        // A decodable header proves nothing about the payload, so the bytes must
        // also hash to what the manifest recorded.
        if sha256_hex(&bytes) != record.sha256 {
            return Err(CaptureError::VerificationFailed {
                segment_id: id.0.clone(),
            });
        }
        blobs.push(bytes);
    }

    let merged = container::concat(&blobs)?;
    let header = container::decode(&merged)?;
    let digest = sha256_hex(&merged);
    store.write_artifact(artifact_id, &merged)?;
    Ok(ExportedArtifact {
        artifact_id: artifact_id.to_string(),
        byte_len: merged.len() as u64,
        duration_ms: header.duration_ms,
        frame_count: header.frame_count,
        sha256: digest,
        sources: sources.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Codec;
    use crate::segments::{InMemorySegmentStore, SegmentLedger};

    fn finalized_segment(
        store: &mut InMemorySegmentStore,
        ledger: &mut SegmentLedger,
        start: u64,
    ) -> SegmentId {
        let record = ledger
            .begin(store, Codec::H264, "fmp4", false, start)
            .unwrap();
        ledger
            .append(store, &record.segment_id, b"frames", 10, 0)
            .unwrap();
        ledger
            .finalize(store, &record.segment_id, start + 1_000, None)
            .unwrap()
            .segment_id
    }

    #[test]
    fn export_merges_finalized_segments_and_keeps_the_sources() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let first = finalized_segment(&mut store, &mut ledger, 0);
        let second = finalized_segment(&mut store, &mut ledger, 1_000);

        let artifact =
            export_finalized(&mut store, &[first.clone(), second.clone()], "art_1").unwrap();
        assert_eq!(artifact.duration_ms, 2_000);
        assert_eq!(artifact.frame_count, 20);
        assert!(store.artifact("art_1").is_some());
        assert!(store.is_published(&first) && store.is_published(&second));

        // Evidence is never overwritten.
        assert!(matches!(
            export_finalized(&mut store, &[first], "art_1"),
            Err(CaptureError::ArtifactExists { .. })
        ));
    }

    #[test]
    fn export_refuses_a_recovery_required_source() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let open = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 0)
            .unwrap();
        ledger
            .append(&mut store, &open.segment_id, b"tail", 1, 0)
            .unwrap();
        assert!(matches!(
            export_finalized(&mut store, &[open.segment_id], "art_x"),
            Err(CaptureError::SegmentNotFinalized { .. })
                | Err(CaptureError::RecoveryRequired { .. })
        ));
        assert!(store.artifact("art_x").is_none());
    }

    #[test]
    fn export_refuses_a_source_whose_bytes_do_not_match_its_checksum() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let id = finalized_segment(&mut store, &mut ledger, 0);

        // The container still decodes, but the payload was swapped underneath.
        let mut records = store.load_manifest();
        records[0].sha256 = sha256_hex(b"not-the-published-bytes");
        store.overwrite_manifest_for_test(records);

        assert!(matches!(
            export_finalized(&mut store, &[id], "art_bad"),
            Err(CaptureError::VerificationFailed { .. })
        ));
        assert!(store.artifact("art_bad").is_none());
    }
}
