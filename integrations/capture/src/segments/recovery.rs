//! Crash recovery by reconciling the persisted manifest with the store
//! (WA06.P3.T2).
//!
//! On restart the manifest may claim a segment that never finalized, or the
//! published bytes may be gone. Recovery never marks the whole file a success:
//! every record is re-derived into finalized/verified, a `recovery_required`
//! tail, or an unlisted orphan that is preserved for inspection.

use std::collections::BTreeSet;

use crate::segments::container;
use crate::segments::{sha256_hex, SegmentId, SegmentRecord, SegmentState, SegmentStore};

/// The outcome of one recovery pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Finalized records whose bytes decode and hash-match.
    pub finalized: Vec<SegmentRecord>,
    /// Records already verified before the crash and still decodable.
    pub verified: Vec<SegmentRecord>,
    /// Unfinished or unverifiable records; each carries `recovery_required`.
    pub tails: Vec<SegmentRecord>,
    /// Segments whose bytes were proven corrupt or missing.
    pub decode_failures: Vec<SegmentId>,
    /// Staged segments with no manifest entry; kept, never silently deleted.
    pub orphans: Vec<SegmentId>,
}

impl RecoveryReport {
    pub fn recovery_required(&self) -> bool {
        !self.tails.is_empty() || !self.decode_failures.is_empty()
    }

    pub fn decodable_count(&self) -> usize {
        self.finalized.len() + self.verified.len()
    }
}

/// Reconcile a persisted manifest against the store. Read-only: nothing is
/// deleted and no tail is promoted to finalized.
pub fn recover(store: &dyn SegmentStore) -> RecoveryReport {
    let manifest = store.load_manifest();
    let known: BTreeSet<String> = manifest
        .iter()
        .map(|record| record.segment_id.0.clone())
        .collect();
    let mut report = RecoveryReport::default();

    for mut record in manifest {
        match record.state {
            SegmentState::Writing => {
                record.recovery_required = true;
                report.tails.push(record);
            }
            SegmentState::Finalized | SegmentState::Verified => {
                match store.published(&record.segment_id) {
                    Some(bytes) => match container::decode(&bytes) {
                        Ok(_) if sha256_hex(&bytes) == record.sha256 => {
                            record.recovery_required = false;
                            if record.state == SegmentState::Verified {
                                report.verified.push(record);
                            } else {
                                report.finalized.push(record);
                            }
                        }
                        _ => {
                            record.recovery_required = true;
                            report.decode_failures.push(record.segment_id.clone());
                            report.tails.push(record);
                        }
                    },
                    None => {
                        record.recovery_required = true;
                        report.decode_failures.push(record.segment_id.clone());
                        report.tails.push(record);
                    }
                }
            }
        }
    }

    for id in store.staged_ids() {
        if !known.contains(&id.0) {
            report.orphans.push(id);
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Codec;
    use crate::segments::{InMemorySegmentStore, SegmentLedger};

    #[test]
    fn a_crashed_tail_is_recovery_required_and_finalized_segments_survive() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();

        let first = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 0)
            .unwrap();
        ledger
            .append(&mut store, &first.segment_id, b"one", 10, 0)
            .unwrap();
        ledger
            .finalize(&mut store, &first.segment_id, 1_000, None)
            .unwrap();

        let second = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 1_000)
            .unwrap();
        ledger
            .append(&mut store, &second.segment_id, b"two", 10, 0)
            .unwrap();

        // Simulate a crash: drop the ledger, keep the store.
        drop(ledger);

        let report = recover(&store);
        assert_eq!(report.finalized.len(), 1);
        assert_eq!(report.finalized[0].segment_id, first.segment_id);
        assert_eq!(report.tails.len(), 1);
        assert_eq!(report.tails[0].segment_id, second.segment_id);
        assert!(report.tails[0].recovery_required);
        assert!(report.recovery_required());
    }

    #[test]
    fn a_publish_failure_leaves_the_tail_unfinalized() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 0)
            .unwrap();
        ledger
            .append(&mut store, &record.segment_id, b"payload", 5, 0)
            .unwrap();

        // Inject the publish failure, then finalize: publish fails before the
        // manifest is advanced, so the tail stays `writing`.
        let mut store = store.fail_publish_for(record.segment_id.clone());
        assert!(ledger
            .finalize(&mut store, &record.segment_id, 500, None)
            .is_err());

        let report = recover(&store);
        assert_eq!(report.tails.len(), 1);
        assert!(report.tails[0].recovery_required);
    }
}
