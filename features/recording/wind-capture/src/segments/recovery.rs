//! Crash recovery by reconciling the persisted manifest with the store
//! (WA06.P3.T2).
//!
//! On restart the manifest may claim a segment that never finalized, or the
//! published bytes may be gone. Recovery never marks the whole file a success:
//! every record is re-derived into finalized/verified, a `recovery_required`
//! tail, or an unlisted orphan that is preserved for inspection.
//!
//! Two properties this pass is built around:
//!
//! * **Every lost segment is listed exactly once.** `tails` and
//!   `verified_losses` are disjoint, and `decode_failures` is a reason filter
//!   over both — so summing the lists counts one segment twice. Count with
//!   [`RecoveryReport::lost_count`].
//! * **A `verified` record whose bytes are gone is not an ordinary tail.** The
//!   guarantee was already published, so losing the bytes behind it is a
//!   durability violation and gets its own list.
//!
//! Which bytes a record may have is decided by [`container::validate`] — the
//! container the record declares against the container the bytes actually carry
//! (invariant 9: a real MP4 must not be published wearing a `WSEG` header) — and
//! then by the sha256 finalize recorded.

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
    /// Every segment recovery could not confirm as usable, listed **exactly
    /// once**. This is the authoritative lost set: `lost_count()` is the count
    /// and `lost_bytes()` is the measure. Do not add `decode_failures` to it —
    /// that list is a reason filter over these same segments.
    pub tails: Vec<SegmentRecord>,
    /// Records that were `verified` before the crash and whose published bytes
    /// are gone or no longer validate. These are deliberately **not** in
    /// `tails`: the `verified` guarantee was already published, so losing the
    /// bytes behind it is a durability violation rather than an unverified
    /// segment, and a caller that treats the two alike would report a data-loss
    /// bug as a routine unfinished tail.
    pub verified_losses: Vec<SegmentRecord>,
    /// Ids of the segments in `tails` and `verified_losses` whose published
    /// bytes were missing, corrupt, or in a container the record does not
    /// declare. A **reason filter, never a count** — every id here is also in
    /// one of the two lists above.
    pub decode_failures: Vec<SegmentId>,
    /// Store entries — staged or published — with no manifest record. They are
    /// surfaced, never silently deleted: a published file whose manifest write
    /// was lost is complete media that would otherwise become invisible. An
    /// orphan is also what a reclaim that died between dropping the manifest
    /// entry and unlinking the bytes leaves behind, so this list is where
    /// half-finished reclamation surfaces.
    pub orphans: Vec<SegmentId>,
}

impl RecoveryReport {
    pub fn recovery_required(&self) -> bool {
        self.lost_count() > 0
    }

    pub fn decodable_count(&self) -> usize {
        self.finalized.len() + self.verified.len()
    }

    /// Every segment recovery could not confirm, from both lost lists. Each
    /// segment appears in exactly one of them, so this is the only safe thing
    /// to count.
    pub fn lost_count(&self) -> usize {
        self.tails.len() + self.verified_losses.len()
    }

    /// The bytes behind [`Self::lost_count`], measured from the records.
    ///
    /// Ceiling: a `writing` record's `byte_len` is whatever was last persisted,
    /// and [`crate::segments::SegmentLedger::append`] no longer persists it per
    /// frame — so a tail that crashed mid-segment reports `0`. The *lost set* is
    /// unaffected; only this measure under-counts.
    pub fn lost_bytes(&self) -> u64 {
        self.tails
            .iter()
            .chain(self.verified_losses.iter())
            .map(|record| record.byte_len)
            .sum()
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
                // A record that was already `verified` is a different finding
                // from one that merely finalized, so it lands in a different list
                // and never in both.
                let was_verified = record.state == SegmentState::Verified;
                match store.published(&record.segment_id) {
                    // The record's `container` is the claim and the bytes are the
                    // fact; a `WSEG` that cannot decode, an MP4 that is not an
                    // MP4 and a byte flip all fail here. The sha256 is the rest.
                    Some(bytes)
                        if container::validate(&bytes, record.format()).is_ok()
                            && sha256_hex(&bytes) == record.sha256 =>
                    {
                        record.recovery_required = false;
                        if was_verified {
                            report.verified.push(record);
                        } else {
                            report.finalized.push(record);
                        }
                    }
                    _ => {
                        record.recovery_required = true;
                        report.decode_failures.push(record.segment_id.clone());
                        if was_verified {
                            report.verified_losses.push(record);
                        } else {
                            report.tails.push(record);
                        }
                    }
                }
            }
        }
    }

    // A store entry the manifest never claimed. `finalize` publishes before it
    // persists, so a failed persist leaves a complete published file that this
    // pass must name rather than lose sight of. Reported only; nothing is
    // deleted.
    for id in store.staged_ids().into_iter().chain(store.published_ids()) {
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

    #[test]
    fn a_published_segment_with_no_record_is_surfaced_as_an_orphan() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let record = ledger
            .begin(&mut store, Codec::H264, "fmp4", false, 0)
            .unwrap();
        ledger
            .append(&mut store, &record.segment_id, b"frames", 10, 0)
            .unwrap();
        ledger
            .finalize(&mut store, &record.segment_id, 1_000, None)
            .unwrap();

        // The publish landed but the manifest write did not.
        store.overwrite_manifest_for_test(Vec::new());

        let report = recover(&store);
        assert_eq!(report.orphans, vec![record.segment_id.clone()]);
        assert!(report.finalized.is_empty() && report.tails.is_empty());
        // Surfaced, not deleted: the complete media file is still there.
        assert!(container::decode(&store.published(&record.segment_id).unwrap()).is_ok());
    }

    // --- defect 4: one lost segment, listed once ---

    /// A segment whose bytes cannot be confirmed used to be pushed into *both*
    /// `decode_failures` and `tails`, so summing the two counts it twice. The
    /// authoritative count is `lost_count()`, which reads one list.
    #[test]
    fn a_lost_segment_is_listed_once_and_counted_once() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let id = finalized_id(&mut store, &mut ledger, 1_000);

        // The bytes are gone under a record that claims them.
        store.remove_published(&id).unwrap();

        let report = recover(&store);
        // One segment lost, and one only.
        assert_eq!(report.lost_count(), 1);
        assert_eq!(report.tails.len(), 1);
        assert_eq!(&report.tails[0].segment_id, &id);
        assert!(report.tails[0].recovery_required);
        // It appears exactly once across the two disjoint lost lists.
        assert_eq!(report.tails.len() + report.verified_losses.len(), 1);
        // `decode_failures` is a reason filter over the same segment, not a
        // second copy of the loss: a consumer must filter with it, never add it.
        assert_eq!(report.decode_failures, vec![id]);
        assert_eq!(report.lost_bytes(), report.tails[0].byte_len);
        assert!(report.recovery_required());
    }

    /// The stale-record case: a record that was already `verified` whose bytes
    /// have since gone is *not* the same finding as one that merely finalized.
    /// The `verified` guarantee was published; losing the bytes behind it is a
    /// durability violation, so it gets its own list and never lands in `tails`.
    #[test]
    fn a_verified_record_whose_bytes_are_gone_is_not_an_ordinary_tail() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let verified = finalized_id(&mut store, &mut ledger, 0);
        ledger.verify(&mut store, &verified).unwrap();
        let plain = finalized_id(&mut store, &mut ledger, 5_000);

        // Same fault, two different records — and two different classifications.
        store.remove_published(&verified).unwrap();
        store.remove_published(&plain).unwrap();

        let report = recover(&store);
        assert_eq!(report.lost_count(), 2);
        assert_eq!(
            report
                .tails
                .iter()
                .map(|r| r.segment_id.clone())
                .collect::<Vec<_>>(),
            vec![plain.clone()],
            "only the merely-finalized record is a tail"
        );
        assert_eq!(
            report
                .verified_losses
                .iter()
                .map(|r| r.segment_id.clone())
                .collect::<Vec<_>>(),
            vec![verified.clone()],
            "the verified one is a durability violation"
        );
        assert!(report.verified_losses[0].recovery_required);
        // The reason filter sees both, because it filters rather than counts.
        assert_eq!(report.decode_failures.len(), 2);
        assert!(report.recovery_required());
    }

    /// One real-container segment and one synthetic one recover side by side:
    /// the container a record declares is what decides whether its bytes pass.
    #[test]
    fn a_real_container_segment_survives_recovery_alongside_a_synthetic_one() {
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();

        let synthetic = finalized_id(&mut store, &mut ledger, 0);
        let real_record = ledger
            .begin(&mut store, Codec::H264, "fmp4", true, 1_000)
            .unwrap();
        // Eight, not four: the brand is written at 4..8, so a four-byte buffer
        // panics on the slice rather than producing a file to sniff.
        let mut mp4 = vec![0u8; 8];
        mp4[4..8].copy_from_slice(b"ftyp");
        mp4.extend_from_slice(b"isom");
        mp4.extend_from_slice(&[0u8; 64]);
        ledger
            .append(&mut store, &real_record.segment_id, &mp4, 30, 0)
            .unwrap();
        let real = ledger
            .finalize_container(&mut store, &real_record.segment_id, 2_000, None)
            .unwrap()
            .segment_id;

        let report = recover(&store);
        assert_eq!(report.finalized.len(), 2);
        assert_eq!(report.lost_count(), 0);
        assert!(!report.recovery_required());
        assert_eq!(
            report
                .finalized
                .iter()
                .map(|r| r.segment_id.clone())
                .collect::<Vec<_>>(),
            vec![synthetic, real]
        );
        // And neither is described as the other's container.
        assert_eq!(report.finalized[0].container, "wseg");
        assert_eq!(report.finalized[1].container, "mp4");
    }

    /// Finalize one segment so the store holds real published bytes under its id.
    fn finalized_id(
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
}
