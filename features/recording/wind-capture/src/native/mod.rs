//! Native recorder: real 1080p60 segments, crash isolation and master export
//! (WP06, AC12/AC14).
//!
//! The recorder drives the FFmpeg bridge segment by segment. Each segment is
//! encoded into a `.part` staging file and only then atomically published, so
//! killing the process can never corrupt an already-finalized segment — it
//! leaves at most one isolated `.part` tail. Recovery decodes every finalized
//! segment with the external oracle and measures the lost tail in bytes and
//! milliseconds, bounded by one segment interval.
//!
//! # This path is synthetic, and says so
//!
//! The bytes come from `FFmpegTool::encode_motion_clip`, which builds FFmpeg's
//! own `testsrc2` pattern and a `sine` tone. That is a **fixture**: it proves
//! the pinned muxer, the `.part` staging, the atomic publish, the manifest, the
//! recovery pass and the `ffprobe` oracle all work with no display, no
//! microphone and no capture item, and it is the contract proof
//! `tests/system/wp06_recording.rs` runs. It is never reported as a recording:
//! every manifest row this module writes carries `SYNTHETIC_REASON` in its
//! `finalize_reason`, and `frame_count` is the oracle's count of the file
//! rather than a multiplication of the requested fps and segment length.
//!
//! The path that captures a device is `crate::wgc` driven by
//! `crate::worker::SegmentSource::Real`. Neither falls back to the other: a
//! capture that cannot open its device is an error, never a quiet downgrade to
//! the test pattern.

use std::path::{Path, PathBuf};

use crate::encoding::Codec;
use crate::error::CaptureError;
use crate::media::{DecodeReport, FFmpegTool, MediaInfo, MediaSpec};
use crate::segments::disk::{DiskSegmentStore, SegmentFormat};
use crate::segments::{SegmentId, SegmentRecord, SegmentState, SegmentStore};

/// The source of every segment this module publishes: FFmpeg's own `testsrc2`
/// pattern and a `sine` tone, generated inside the encoder. This is the
/// device-free contract proof — it exercises the pinned muxer, the `.part`
/// staging, the atomic publish, the manifest and the external oracle with no
/// display, no microphone and no capture item. It is **not** a recording, and
/// the reason travels in every manifest row it writes so a `dropped_frames: 0`
/// here is never read as a device's drop count.
///
/// The real path is `crate::wgc` driven by
/// `crate::worker::SegmentSource::Real`.
const SYNTHETIC_REASON: &str =
    "synthetic: FFmpeg's own testsrc2 pattern; no device was captured, so \
     frame_count is the oracle's count of the file and dropped_frames counts no \
     capture pipeline";

/// A running native recorder over one disk store and one FFmpeg tool.
#[derive(Debug)]
pub struct NativeRecorder {
    tool: FFmpegTool,
    media: MediaSpec,
    encoder: String,
    taken: std::collections::BTreeSet<u64>,
    records: Vec<SegmentRecord>,
    started_at_ms: u64,
}

impl NativeRecorder {
    /// Build a recorder, selecting the best available H.264 encoder.
    pub fn start(tool: FFmpegTool, media: MediaSpec, now_ms: u64) -> Result<Self, CaptureError> {
        media.validate()?;
        let encoder = tool.select_h264_encoder();
        Ok(Self {
            tool,
            media,
            encoder,
            taken: std::collections::BTreeSet::new(),
            records: Vec::new(),
            started_at_ms: now_ms,
        })
    }

    pub fn encoder(&self) -> &str {
        &self.encoder
    }

    pub fn media(&self) -> &MediaSpec {
        &self.media
    }

    pub fn started_at_ms(&self) -> u64 {
        self.started_at_ms
    }

    pub fn records(&self) -> &[SegmentRecord] {
        &self.records
    }

    pub fn finalized(&self) -> Vec<SegmentRecord> {
        self.records
            .iter()
            .filter(|record| record.state == SegmentState::Finalized && !record.recovery_required)
            .cloned()
            .collect()
    }

    /// The lowest ordinal no other run has used, decided against the store so a
    /// restarted recorder over the same root never re-issues a published id.
    fn allocate_id(&mut self, store: &DiskSegmentStore) -> SegmentId {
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

    /// Encode one real segment to a `.part` file and publish it atomically.
    pub fn record_segment(
        &mut self,
        store: &mut DiskSegmentStore,
        started_at_ms: u64,
    ) -> Result<SegmentRecord, CaptureError> {
        let id = self.allocate_id(store);
        let duration_ms = self.media.segment_ms();

        // Admit before spending the encode: a low disk never starts a segment.
        store.admit(self.media.estimated_segment_bytes())?;
        let part = store.create_staging(&id)?;

        let encoded = self
            .tool
            .encode_motion_clip(&self.media, &part, duration_ms, &self.encoder);
        let info = match encoded {
            Ok(info) => info,
            Err(error) => {
                store.remove_staged(&id);
                return Err(error);
            }
        };
        self.media.require_hd1080p60(&info)?;

        let receipt = store.publish_part(&id)?;
        let record = finalized_record(
            id,
            &self.media,
            started_at_ms,
            &info,
            receipt.byte_len,
            receipt.sha256,
        );
        self.records.push(record.clone());
        store.persist_manifest(&self.records)?;
        Ok(record)
    }

    /// Remux every finalized segment into a master MP4 with the concat demuxer.
    pub fn export_master(
        &self,
        store: &DiskSegmentStore,
        out: &Path,
    ) -> Result<MediaInfo, CaptureError> {
        export_master(store, &self.tool, &self.finalized(), out)
    }

    /// Decode a published segment with the external oracle.
    pub fn decode_oracle(
        &self,
        store: &DiskSegmentStore,
        id: &SegmentId,
    ) -> Result<DecodeReport, CaptureError> {
        let path = store
            .published_path(id)
            .ok_or_else(|| CaptureError::SegmentMissing {
                segment_id: id.0.clone(),
            })?;
        self.tool.decode_oracle(&path)
    }
}

fn finalized_record(
    id: SegmentId,
    media: &MediaSpec,
    started_at_ms: u64,
    info: &MediaInfo,
    byte_len: u64,
    sha256: String,
) -> SegmentRecord {
    SegmentRecord {
        segment_id: id,
        state: SegmentState::Finalized,
        codec: Codec::H264,
        container: "mp4".to_string(),
        has_audio: media.audio,
        started_at_ms,
        // The span `ffprobe` measured, not the span that was requested.
        ended_at_ms: Some(started_at_ms.saturating_add(info.duration_ms)),
        time_span_ms: info.duration_ms,
        byte_len,
        sha256,
        // What the oracle counted in the file. This used to be
        // `media.fps * media.segment_seconds` — a multiplication of the two
        // *requested* values, which read as a measurement in a manifest that
        // is treated as evidence.
        frame_count: u32::try_from(info.nb_frames).unwrap_or(u32::MAX),
        // True, and narrow: FFmpeg's `testsrc2` generator drops nothing because
        // there is no device to fall behind. The reason below is what stops a
        // reader from taking it as a claim about a capture pipeline.
        dropped_frames: 0,
        recovery_required: false,
        // Stamped so the zeros above cannot be read as "a real capture, nothing
        // dropped". The synthetic path is the device-free contract proof; it
        // is named as one wherever its numbers are published.
        finalize_reason: Some(SYNTHETIC_REASON.to_string()),
    }
}

/// The outcome of reconciling a disk store after a crash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeRecoveryReport {
    pub finalized: Vec<SegmentRecord>,
    pub verified: Vec<SegmentRecord>,
    /// Every segment that is not usable after recovery, listed exactly once.
    /// This is the authoritative lost set: `tails.len()` is the count and the
    /// `tails` byte lengths sum to `lost_bytes`. Do not add `decode_failures` to
    /// it — that list is a reason filter over these same segments.
    pub tails: Vec<SegmentRecord>,
    /// The subset of `tails` whose published bytes are gone or that the decode
    /// oracle refused. Filter with it, never count with it.
    pub decode_failures: Vec<SegmentId>,
    pub lost_bytes: u64,
    pub lost_duration_ms: u64,
    pub segment_max_ms: u64,
}

impl NativeRecoveryReport {
    pub fn recovery_required(&self) -> bool {
        !self.tails.is_empty() || !self.decode_failures.is_empty()
    }

    pub fn decodable_count(&self) -> usize {
        self.finalized.len() + self.verified.len()
    }

    /// The lost tail is bounded by one segment interval.
    pub fn lost_within_segment_bound(&self) -> bool {
        self.lost_duration_ms <= self.segment_max_ms
    }
}

/// Decode one published segment with the external oracle.
///
/// A missing published file is a genuine finding (`Ok(false)`): the manifest
/// claims a segment the store does not have. A failing oracle is a *tool*
/// failure and is propagated, because "we could not check" must never be
/// reported as "the user's data is corrupt".
fn oracle_verdict(
    store: &DiskSegmentStore,
    id: &SegmentId,
    decode: impl Fn(&Path) -> Result<bool, CaptureError>,
) -> Result<bool, CaptureError> {
    let Some(path) = store.published_path(id) else {
        return Ok(false);
    };
    decode(&path)
}

/// Record a lost segment. Every lost segment goes through here, so no branch
/// can forget to account for its bytes.
fn mark_lost(report: &mut NativeRecoveryReport, mut record: SegmentRecord, decode_failed: bool) {
    record.recovery_required = true;
    report.lost_bytes += record.byte_len;
    if decode_failed {
        report.decode_failures.push(record.segment_id.clone());
    }
    report.tails.push(record);
}

/// Describe an orphan `.part` file: a staged file with no manifest entry, so no
/// measured metadata survived the crash. `SegmentRecord` cannot express
/// "unknown" for `codec` or a start time, so those stay at their zero values
/// and the free-form `container` is reported as `unknown` — this record claims
/// nothing the recovery pass did not measure.
fn orphan_record(id: SegmentId, media: &MediaSpec, byte_len: u64) -> SegmentRecord {
    SegmentRecord {
        segment_id: id,
        state: SegmentState::Writing,
        codec: Codec::H264, // type-forced: `Codec` has no unknown variant
        container: "unknown".to_string(),
        has_audio: media.audio, // recovery-time profile, never probed
        started_at_ms: 0,       // type-forced: the manifest entry is gone
        ended_at_ms: None,
        time_span_ms: 0,
        byte_len,
        sha256: String::new(),
        frame_count: 0,
        dropped_frames: 0,
        recovery_required: true,
        finalize_reason: Some("orphan .part: codec and container not probed".to_string()),
    }
}

/// Reconcile a disk store with the external decoder. Read-only: finalized
/// segments are decoded and kept; unfinished tails are isolated and measured.
///
/// Fails when the oracle itself cannot be run, so a missing FFmpeg is never
/// mistaken for a verdict about the recording.
pub fn recover(
    store: &DiskSegmentStore,
    tool: &FFmpegTool,
    media: &MediaSpec,
) -> Result<NativeRecoveryReport, CaptureError> {
    let manifest = store.load_manifest();
    let mut known = std::collections::BTreeSet::new();
    let mut report = NativeRecoveryReport {
        segment_max_ms: media.segment_ms(),
        ..NativeRecoveryReport::default()
    };

    for mut record in manifest {
        known.insert(record.segment_id.0.clone());
        match record.state {
            SegmentState::Writing => mark_lost(&mut report, record, false),
            SegmentState::Finalized | SegmentState::Verified => {
                let decodable = oracle_verdict(store, &record.segment_id, |path| {
                    tool.decode_oracle(path).map(|decoded| decoded.ok())
                })?;
                if decodable {
                    record.recovery_required = false;
                    if record.state == SegmentState::Verified {
                        report.verified.push(record);
                    } else {
                        report.finalized.push(record);
                    }
                } else {
                    mark_lost(&mut report, record, true);
                }
            }
        }
    }

    // Files with no manifest entry are preserved and measured: a `.part` tail
    // that never published, and a published file whose manifest write was lost.
    for id in store.staged_ids().into_iter().chain(store.published_ids()) {
        if known.contains(&id.0) {
            continue;
        }
        let published = store.published_path(&id).is_some();
        let byte_len = if published {
            store
                .published_path(&id)
                .and_then(|path| path.metadata().ok())
                .map(|meta| meta.len())
                .unwrap_or(0)
        } else {
            store
                .staging_path(&id)
                .metadata()
                .map(|meta| meta.len())
                .unwrap_or(0)
        };
        // An orphan never reached the oracle, so it is a tail, not a decode
        // failure.
        mark_lost(&mut report, orphan_record(id, media, byte_len), false);
    }

    report.lost_duration_ms = lost_duration_ms(report.lost_bytes, media.bitrate_kbps);
    Ok(report)
}

fn lost_duration_ms(lost_bytes: u64, bitrate_kbps: u32) -> u64 {
    if bitrate_kbps == 0 {
        return 0;
    }
    lost_bytes.saturating_mul(8) / u64::from(bitrate_kbps)
}

/// Remux `records` (in order) into `out` with the concat demuxer.
pub fn export_master(
    store: &DiskSegmentStore,
    tool: &FFmpegTool,
    records: &[SegmentRecord],
    out: &Path,
) -> Result<MediaInfo, CaptureError> {
    let paths: Vec<PathBuf> = records
        .iter()
        .filter(|record| record.is_decodable())
        .filter_map(|record| store.published_path(&record.segment_id))
        .collect();
    if paths.len() != records.len() {
        return Err(CaptureError::ExportRejected {
            reason: "a source segment is missing or not decodable".to_string(),
        });
    }
    let list = out.with_extension("concat.txt");
    tool.concat_copy(&paths, &list, out)
}

/// Ensure a store is opened for the native MP4 path.
pub fn mp4_store(root: impl AsRef<Path>) -> Result<DiskSegmentStore, CaptureError> {
    DiskSegmentStore::open(root, SegmentFormat::Mp4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256_hex;

    #[test]
    fn lost_duration_is_bounded_by_bitrate() {
        // 12000 kbps -> 1500 bytes per ms.
        assert_eq!(lost_duration_ms(1_500, 12_000), 1);
        assert_eq!(lost_duration_ms(0, 12_000), 0);
        assert_eq!(lost_duration_ms(100, 0), 0);
    }

    /// The published record must carry what the oracle measured, and must name
    /// its source. `frame_count: media.fps * media.segment_seconds` was a
    /// multiplication of the two *requested* values inside a manifest that is
    /// treated as evidence: it read as 300 measured frames on a host where
    /// ffprobe could not tell how many there were.
    #[test]
    fn a_finalized_record_carries_the_oracles_measurement_not_a_requested_product() {
        let media = MediaSpec::hd1080p60();
        let mut info = MediaInfo {
            codec: "h264".to_string(),
            width: 1_920,
            height: 1_080,
            fps_num: 60,
            fps_den: 1,
            // The encoder delivered a short clip; the profile asked for 5 s.
            duration_ms: 4_000,
            nb_frames: 211,
            has_audio: true,
        };
        let record = finalized_record(
            SegmentId::new(1),
            &media,
            1_000,
            &info,
            1_024,
            "abc".to_string(),
        );
        assert_eq!(record.frame_count, 211, "the oracle's count, not 60 * 5");
        assert_ne!(record.frame_count, media.fps * media.segment_seconds);
        assert_eq!(record.time_span_ms, 4_000, "the measured span");
        assert_eq!(record.ended_at_ms, Some(5_000));
        assert_eq!(record.byte_len, 1_024);
        let reason = record.finalize_reason.expect("the source is named");
        assert!(reason.contains("synthetic"), "{reason}");
        assert!(reason.contains("no device was captured"), "{reason}");

        // An oracle that reported no frame count says so with a 0 and a note,
        // never with a reconstructed 300.
        info.nb_frames = 0;
        let unmeasured = finalized_record(SegmentId::new(2), &media, 0, &info, 0, String::new());
        assert_eq!(
            unmeasured.frame_count, 0,
            "a count that was never measured stays 0 and is named as unmeasured"
        );
    }

    #[test]
    fn a_report_below_one_segment_is_within_bound() {
        let report = NativeRecoveryReport {
            segment_max_ms: 5_000,
            lost_duration_ms: 2_000,
            ..NativeRecoveryReport::default()
        };
        assert!(report.lost_within_segment_bound());
        let over = NativeRecoveryReport {
            lost_duration_ms: 6_000,
            ..report
        };
        assert!(!over.lost_within_segment_bound());
    }

    /// A published file the manifest can name, without needing a real encoder.
    fn store_with_published(root: &Path, id: &SegmentId) -> DiskSegmentStore {
        std::fs::write(root.join(format!("{}.mp4", id.0)), b"not-a-real-mp4").unwrap();
        DiskSegmentStore::open(root, SegmentFormat::Mp4).unwrap()
    }

    fn finalized_stub(id: SegmentId, byte_len: u64) -> SegmentRecord {
        SegmentRecord {
            segment_id: id,
            state: SegmentState::Finalized,
            codec: Codec::H264,
            container: "mp4".to_string(),
            has_audio: true,
            started_at_ms: 0,
            ended_at_ms: Some(5_000),
            time_span_ms: 5_000,
            byte_len,
            sha256: String::new(),
            frame_count: 300,
            dropped_frames: 0,
            recovery_required: false,
            finalize_reason: None,
        }
    }

    #[test]
    fn a_failing_oracle_is_a_tool_error_not_a_corrupt_segment() {
        let dir = tempfile::tempdir().unwrap();
        let id = SegmentId::new(1);
        let store = store_with_published(dir.path(), &id);
        let broken = |_path: &Path| -> Result<bool, CaptureError> {
            Err(CaptureError::FFmpegUnavailable("no ffmpeg".into()))
        };

        // A broken tool must surface as an error, never as a negative verdict.
        assert!(matches!(
            oracle_verdict(&store, &id, broken),
            Err(CaptureError::FFmpegUnavailable(_))
        ));
        // A healthy oracle still produces the verdict.
        assert_eq!(oracle_verdict(&store, &id, |_| Ok(true)), Ok(true));
        assert_eq!(oracle_verdict(&store, &id, |_| Ok(false)), Ok(false));
    }

    #[test]
    fn a_missing_published_file_is_a_finding_and_never_consults_the_oracle() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_published(dir.path(), &SegmentId::new(1));
        let absent = SegmentId::new(2);

        let verdict = oracle_verdict(&store, &absent, |_| {
            panic!("the oracle must not run for a segment the store does not have")
        });
        assert_eq!(verdict, Ok(false));
    }

    #[test]
    fn a_restarted_recorder_never_reissues_a_published_segment_id() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let media = MediaSpec::hd1080p60();

        // First run publishes seg-000001.
        let mut first = NativeRecorder::start(tool.clone(), media.clone(), 0).unwrap();
        let mut store = DiskSegmentStore::open(root, SegmentFormat::Mp4).unwrap();
        let one = first.record_segment(&mut store, 0).unwrap();
        assert_eq!(one.segment_id, SegmentId::new(1));
        let sha_one = one.sha256.clone();
        drop(store);

        // A second recorder over the same root must not reuse that id.
        let mut second = NativeRecorder::start(tool, media, 0).unwrap();
        let mut store = DiskSegmentStore::open(root, SegmentFormat::Mp4).unwrap();
        let two = second.record_segment(&mut store, 1_000).unwrap();
        assert_ne!(
            two.segment_id, one.segment_id,
            "id would overwrite a segment"
        );

        // The first segment's bytes are untouched.
        let store = DiskSegmentStore::open(root, SegmentFormat::Mp4).unwrap();
        let bytes = store
            .published(&one.segment_id)
            .expect("the first segment survived");
        assert_eq!(sha256_hex(&bytes), sha_one);
    }

    #[test]
    fn a_published_file_with_no_record_is_surfaced_as_a_lost_tail() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
        // A segment whose manifest write was lost: bytes published, no record.
        let orphan = SegmentId::new(9);
        let part = store.create_staging(&orphan).unwrap();
        std::fs::write(part, b"a segment that reached disk without a manifest row").unwrap();
        store.publish_part(&orphan).unwrap();
        store.persist_manifest(&[]).unwrap();
        let report = recover(
            &store,
            &FFmpegTool::discover().expect("pinned ffmpeg on PATH"),
            &MediaSpec::hd1080p60(),
        )
        .unwrap();

        assert!(report.tails.iter().any(|r| r.segment_id == orphan));
        assert!(
            report.lost_bytes > 0,
            "orphan bytes are counted, not ignored"
        );
    }

    #[test]
    fn a_decode_failure_counts_its_bytes_as_lost() {
        let mut report = NativeRecoveryReport {
            segment_max_ms: 5_000,
            ..NativeRecoveryReport::default()
        };
        // 9_000_000 bytes at 12_000 kbps is 6_000 ms — past one segment.
        mark_lost(
            &mut report,
            finalized_stub(SegmentId::new(1), 9_000_000),
            true,
        );
        assert_eq!(report.lost_bytes, 9_000_000);

        report.lost_duration_ms = lost_duration_ms(report.lost_bytes, 12_000);
        assert_eq!(report.lost_duration_ms, 6_000);
        assert!(
            !report.lost_within_segment_bound(),
            "a whole lost segment must not read as within bound"
        );
    }

    #[test]
    fn every_lost_segment_is_listed_once_and_counted_once() {
        let mut report = NativeRecoveryReport::default();
        mark_lost(&mut report, finalized_stub(SegmentId::new(1), 1_000), true);
        mark_lost(&mut report, finalized_stub(SegmentId::new(2), 2_000), false);

        let ids: Vec<&str> = report
            .tails
            .iter()
            .map(|record| record.segment_id.0.as_str())
            .collect();
        assert_eq!(ids, ["seg-000001", "seg-000002"], "no duplicate listings");
        assert_eq!(report.decode_failures, vec![SegmentId::new(1)]);
        assert_eq!(report.lost_bytes, 3_000);
        assert_eq!(
            report.lost_bytes,
            report
                .tails
                .iter()
                .map(|record| record.byte_len)
                .sum::<u64>(),
            "lost_bytes reconciles with the tail list, so the two never need summing"
        );
        assert!(report.tails.iter().all(|record| record.recovery_required));
        assert!(report.recovery_required());
    }

    #[test]
    fn an_orphan_part_claims_nothing_it_did_not_measure() {
        let mut report = NativeRecoveryReport::default();
        let record = orphan_record(SegmentId::new(7), &MediaSpec::hd1080p60(), 4_096);
        assert_eq!(record.state, SegmentState::Writing);
        assert_eq!(record.byte_len, 4_096);
        assert!(record.ended_at_ms.is_none());
        assert_eq!(
            record.container, "unknown",
            "an unprobed .part is not a measured mp4"
        );
        assert!(
            record.finalize_reason.is_some(),
            "the record says why its metadata is unmeasured"
        );

        // Never handed to the oracle, so it is a tail and not a decode failure.
        mark_lost(&mut report, record, false);
        assert_eq!(report.tails.len(), 1);
        assert!(report.decode_failures.is_empty());
        assert_eq!(report.lost_bytes, 4_096);
    }

    /// What a kill mid-segment leaves on disk: a `.part` holding the tail bytes
    /// and **no** manifest row, because the manifest is only written when a
    /// segment publishes. That is the shape the deleted crash hook had to invent
    /// a `SegmentRecord` for, and `recover` already reads it — as an orphan
    /// whose metadata was never measured.
    #[test]
    fn a_killed_recorder_leaves_a_staged_tail_and_no_manifest_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
        let tail = vec![0xA5u8; 4_096];
        store.write_staged(&SegmentId::new(2), &tail).unwrap();

        assert!(
            !store.is_published(&SegmentId::new(2)),
            "a killed segment published nothing"
        );
        assert!(
            store.load_manifest().is_empty(),
            "and wrote no row, so recovery has to find the file on its own"
        );

        let report = recover(
            &store,
            &FFmpegTool::discover().expect("pinned ffmpeg on PATH"),
            &MediaSpec::hd1080p60(),
        )
        .unwrap();
        assert_eq!(report.tails.len(), 1, "the tail is isolated, not ignored");
        assert_eq!(report.lost_bytes, tail.len() as u64);
        assert!(report.recovery_required());
        assert!(
            report.decode_failures.is_empty(),
            "an unprobed .part never reached the oracle"
        );
        let isolated = &report.tails[0];
        assert_eq!(isolated.state, SegmentState::Writing);
        assert_eq!(
            isolated.container, "unknown",
            "a .part is not a measured mp4, so the record does not claim one"
        );
        assert!(isolated.finalize_reason.is_some());
    }

    /// The crash hook used to be a `pub` method on `NativeRecorder`, so any
    /// caller could write a `SegmentRecord` claiming `H264`/`mp4` with an empty
    /// `sha256` and zero frames into a manifest that is treated as evidence.
    /// There is no replacement: a kill leaves a `.part`, and `recover` already
    /// reads one. Asserted against this file's own source, so re-publishing the
    /// hook is a red test rather than a silently wider release API.
    #[test]
    fn the_crash_simulation_hook_is_not_in_the_release_api() {
        // Assembled at run time so this assertion's own source does not contain
        // the text it is looking for.
        let hook = ["simulate", "crash", "tail"].join("_");
        assert!(
            !include_str!("mod.rs").contains(&hook),
            "{hook} must never be callable from outside the crate"
        );
    }
}
