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

    let verified = ledger.verify(&mut store, &record.segment_id).unwrap();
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
        ledger.verify(&mut store, &record.segment_id),
        Err(CaptureError::SegmentNotFinalized { .. })
    ));
}

#[test]
fn a_finalized_segment_refuses_further_writes() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    let id = finalize_one(&mut store, &mut ledger);

    // The `writing_index` guard is the only thing stopping a finalized
    // segment from being appended to or finalized again.
    assert!(matches!(
        ledger.append(&mut store, &id, b"more frames", 1, 0),
        Err(CaptureError::SegmentNotWriting { .. })
    ));
    assert!(matches!(
        ledger.finalize(&mut store, &id, 2_000, None),
        Err(CaptureError::SegmentNotWriting { .. })
    ));
}

/// Finalize one segment so the store holds real published bytes under its id.
fn finalize_one(store: &mut InMemorySegmentStore, ledger: &mut SegmentLedger) -> SegmentId {
    let record = ledger.begin(store, Codec::H264, "fmp4", false, 0).unwrap();
    ledger
        .append(store, &record.segment_id, b"frames", 10, 0)
        .unwrap();
    ledger
        .finalize(store, &record.segment_id, 1_000, None)
        .unwrap()
        .segment_id
}

#[test]
fn two_ledgers_over_one_store_never_mint_the_same_id() {
    let mut store = InMemorySegmentStore::new();
    let mut first = SegmentLedger::new();
    let first_id = finalize_one(&mut store, &mut first);

    // A second recording on the same store: its ledger knows nothing of the
    // first, so it must read the store to avoid a collision.
    let mut second = SegmentLedger::new();
    let second_id = finalize_one(&mut store, &mut second);

    assert_eq!(first_id, SegmentId::new(1));
    assert_ne!(first_id, second_id);
    // The first recording's published bytes are still the ones it wrote.
    assert_eq!(
        sha256_hex(&store.published(&first_id).unwrap()),
        first
            .records()
            .iter()
            .find(|record| record.segment_id == first_id)
            .unwrap()
            .sha256
    );
}

#[test]
fn an_adopted_ledger_does_not_reissue_a_published_id() {
    let mut store = InMemorySegmentStore::new();
    let mut first = SegmentLedger::new();
    let first_id = finalize_one(&mut store, &mut first);

    let mut recovered = SegmentLedger::adopt(first.records().to_vec());
    let next = recovered
        .begin(&mut store, Codec::H264, "fmp4", false, 1_000)
        .unwrap();
    assert_ne!(next.segment_id, first_id);
    assert!(store.published(&first_id).is_some());
}

#[test]
fn a_ledger_skips_every_id_the_store_already_holds() {
    let mut store = InMemorySegmentStore::new();
    store
        .write_staged(&SegmentId::new(1), b"crash-tail")
        .unwrap();
    store
        .write_staged(&SegmentId::new(2), b"crash-tail")
        .unwrap();
    // A published id with no manifest record, as after a lost manifest.
    store.write_staged(&SegmentId::new(3), b"orphan").unwrap();
    store.publish(&SegmentId::new(3)).unwrap();

    let mut ledger = SegmentLedger::new();
    let record = ledger
        .begin(&mut store, Codec::H264, "fmp4", false, 0)
        .unwrap();
    assert_eq!(record.segment_id, SegmentId::new(4));
    // The tail is left for recovery, not recycled.
    assert!(store.staged(&SegmentId::new(1)).is_some());
}

#[test]
fn a_published_segment_is_never_replaced() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    let id = finalize_one(&mut store, &mut ledger);
    let before = store.published(&id).unwrap();

    // Republishing an id that already holds published bytes is refused, so
    // a reissued id can no longer overwrite another recording's segment.
    store
        .write_staged(&id, b"attacker-bytes")
        .expect("the store accepts a staged write");
    assert!(store.publish(&id).is_err());
    assert_eq!(store.published(&id).unwrap(), before);
}

#[test]
fn a_failed_verification_marks_the_record_unusable() {
    let mut store = InMemorySegmentStore::new();
    let mut writer = SegmentLedger::new();
    let id = finalize_one(&mut store, &mut writer);

    // The bytes no longer hash to what finalize recorded.
    let mut records = store.load_manifest();
    records[0].sha256 = sha256_hex(b"not-the-published-bytes");
    store.overwrite_manifest_for_test(records);
    let mut ledger = SegmentLedger::adopt(store.load_manifest());

    assert!(matches!(
        ledger.verify(&mut store, &id),
        Err(CaptureError::VerificationFailed { .. })
    ));
    let record = &ledger.records()[0];
    assert!(record.recovery_required);
    assert!(!record.is_decodable(), "a failed check is not exportable");
    // Non-destructive: the bytes are still there to inspect.
    assert!(store.published(&id).is_some());
    // Durable: the mark reaches the manifest, so a restart still refuses it.
    assert!(store.load_manifest()[0].recovery_required);
}

#[test]
fn a_verified_segment_stays_verified_across_a_restart() {
    let mut store = InMemorySegmentStore::new();
    let mut writer = SegmentLedger::new();
    let id = finalize_one(&mut store, &mut writer);
    writer.verify(&mut store, &id).unwrap();

    let reopened = SegmentLedger::adopt(store.load_manifest());
    assert_eq!(reopened.records()[0].state, SegmentState::Verified);
}

// --- defect 1: a real recording must not be published inside a WSEG ---

/// The smallest byte string that sniffs as an ISO-BMFF file: a box size then
/// `ftyp`. No muxer runs in a unit test; what matters is that the bytes are
/// a real container and not this crate's framing.
fn mp4_bytes(payload: &[u8]) -> Vec<u8> {
    // Eight, not four: the brand is written at 4..8, so a four-byte buffer
    // panics on the slice rather than producing a file to sniff.
    let mut bytes = vec![0u8; 8];
    bytes[4..8].copy_from_slice(b"ftyp");
    bytes.extend_from_slice(b"isom");
    bytes.extend_from_slice(payload);
    bytes
}

/// The whole defect in one test: a real H.264/AAC MP4 is published verbatim,
/// the record states the real container, `verify` accepts it, recovery keeps
/// it, and nothing â€” bytes or metadata â€” ever calls it a `WSEG`.
#[test]
fn a_real_container_segment_publishes_its_own_bytes_and_is_never_a_wseg() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    // `Codec::container()` hands the real capture path "fmp4"
    // (`encoding/mod.rs:31`), so that is what the record starts out saying.
    let record = ledger
        .begin(&mut store, Codec::H264, "fmp4", true, 0)
        .unwrap();
    let mp4 = mp4_bytes(b"h264-aac-muxed");
    ledger
        .append(&mut store, &record.segment_id, &mp4, 30, 0)
        .unwrap();

    let finalized = ledger
        .finalize_container(&mut store, &record.segment_id, 1_000, None)
        .unwrap();
    let published = store.published(&record.segment_id).unwrap();

    // Before this existed, these bytes were published *inside* a 16-byte
    // WSEG header, which is what invariant 9 forbids and what `ffprobe`
    // cannot open.
    assert_eq!(published, mp4);
    assert!(!container::is_wseg(&published));
    assert!(container::decode(&published).is_err());
    assert_eq!(finalized.container, "mp4");
    assert_eq!(finalized.format(), Some(SegmentFormat::Mp4));
    assert_eq!(finalized.byte_len, mp4.len() as u64);
    assert_eq!(finalized.sha256, sha256_hex(&mp4));

    // Verify works on it, and recovery keeps it.
    let verified = ledger.verify(&mut store, &record.segment_id).unwrap();
    assert_eq!(verified.state, SegmentState::Verified);
    assert!(verified.is_decodable());
    let report = recovery::recover(&store);
    assert_eq!(report.verified.len(), 1);
    assert!(report.tails.is_empty() && report.decode_failures.is_empty());
    assert!(!report.recovery_required());

    // And the cross-check still bites: those bytes under a `wseg` record are
    // refused rather than reported as video.
    let mislabelled = container::validate(&published, Some(SegmentFormat::Wseg));
    assert!(mislabelled.is_err());
}

/// What the old path wrote to disk: an MP4 wrapped in a `WSEG` header, in a
/// `.mp4` file, with a manifest claiming `mp4`. Nothing published that again,
/// and a manifest that still describes it is refused rather than verified.
#[test]
fn a_wseg_wrapped_mp4_is_refused_rather_than_reported_as_a_recording() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    let record = ledger
        .begin(&mut store, Codec::H264, "fmp4", false, 0)
        .unwrap();
    ledger
        .append(&mut store, &record.segment_id, &mp4_bytes(b"h264"), 30, 0)
        .unwrap();
    let finalized = ledger
        .finalize(&mut store, &record.segment_id, 1_000, None)
        .unwrap();
    // `finalize` frames whatever it is given, and now says so.
    let wrapped = store.published(&record.segment_id).unwrap();
    assert!(container::is_wseg(&wrapped));
    assert_eq!(finalized.container, "wseg");

    // Model the manifest the old path persisted: `mp4` over those bytes.
    let mut records = store.load_manifest();
    records[0].container = "mp4".to_string();
    store.overwrite_manifest_for_test(records);
    let mut reopened = SegmentLedger::adopt(store.load_manifest());

    assert!(matches!(
        reopened.verify(&mut store, &record.segment_id),
        Err(CaptureError::VerificationFailed { .. })
    ));
    assert!(!reopened.records()[0].is_decodable());
    assert_eq!(recovery::recover(&store).lost_count(), 1);
}

/// `finalize_container` is the only real-container publisher, so a segment
/// that declares the internal framing must be sent to `finalize` instead.
#[test]
fn finalize_container_refuses_a_segment_that_declares_the_internal_framing() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    let record = ledger
        .begin(&mut store, Codec::H264, "seg", false, 0)
        .unwrap();
    ledger
        .append(&mut store, &record.segment_id, b"frames", 10, 0)
        .unwrap();

    let error = ledger
        .finalize_container(&mut store, &record.segment_id, 1_000, None)
        .unwrap_err();
    // Refused by variant, and the segment is still open afterwards.
    assert!(matches!(error, CaptureError::InvalidRequest(_)));
    let open = ledger.open_segment().map(|open| open.segment_id.clone());
    assert_eq!(open.as_ref(), Some(&record.segment_id));
    let finalized = ledger
        .finalize(&mut store, &record.segment_id, 1_000, None)
        .unwrap();
    assert_eq!(finalized.container, "wseg");
}

// --- defect 2: append must not re-read the buffer it just wrote ---

/// Asserted on the call, not on timing: the counter on the store is the only
/// way to see that `append` reads nothing back.
#[test]
fn append_learns_the_byte_count_without_reading_the_staged_payload() {
    let mut store = InMemorySegmentStore::new();
    let mut ledger = SegmentLedger::new();
    let record = ledger
        .begin(&mut store, Codec::H264, "fmp4", false, 0)
        .unwrap();
    let before = store.staged_reads();

    for _ in 0..8 {
        ledger
            .append(&mut store, &record.segment_id, &[0u8; 512], 1, 0)
            .unwrap();
    }

    // Append must not read the staged buffer back to learn its length.
    assert_eq!(store.staged_reads(), before);
    // The count is still exactly right, because it came from the caller's
    // slice rather than from the store.
    assert_eq!(ledger.get(&record.segment_id).unwrap().byte_len, 8 * 512);

    // And the counter is live, not stuck at zero: finalize genuinely must
    // read the payload to hash it.
    ledger
        .finalize(&mut store, &record.segment_id, 1_000, None)
        .unwrap();
    assert!(store.staged_reads() > before);
}
