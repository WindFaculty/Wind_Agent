//! Native recorder: real 1080p60 segments, crash isolation and master export
//! (WP06, AC12/AC14).
//!
//! The recorder drives the FFmpeg bridge segment by segment. Each segment is
//! encoded into a `.part` staging file and only then atomically published, so
//! killing the process can never corrupt an already-finalized segment — it
//! leaves at most one isolated `.part` tail. Recovery decodes every finalized
//! segment with the external oracle and measures the lost tail in bytes and
//! milliseconds, bounded by one segment interval.

use std::path::{Path, PathBuf};

use crate::encoding::Codec;
use crate::error::CaptureError;
use crate::media::{DecodeReport, FFmpegTool, MediaInfo, MediaSpec};
use crate::segments::disk::{DiskSegmentStore, SegmentFormat};
use crate::segments::{SegmentId, SegmentRecord, SegmentState, SegmentStore};

/// A running native recorder over one disk store and one FFmpeg tool.
#[derive(Debug)]
pub struct NativeRecorder {
    tool: FFmpegTool,
    media: MediaSpec,
    encoder: String,
    next_index: u64,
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
            next_index: 0,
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

    /// Encode one real segment to a `.part` file and publish it atomically.
    pub fn record_segment(
        &mut self,
        store: &mut DiskSegmentStore,
        started_at_ms: u64,
    ) -> Result<SegmentRecord, CaptureError> {
        self.next_index += 1;
        let id = SegmentId::new(self.next_index);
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
            info.duration_ms.max(duration_ms),
            receipt.byte_len,
            receipt.sha256,
        );
        self.records.push(record.clone());
        store.persist_manifest(&self.records)?;
        Ok(record)
    }

    /// Simulate a process kill mid-segment: an isolated, unpublished `.part`
    /// tail. The already-published segments are left untouched.
    pub fn simulate_crash_tail(
        &mut self,
        store: &mut DiskSegmentStore,
        started_at_ms: u64,
        partial_bytes: &[u8],
    ) -> Result<SegmentRecord, CaptureError> {
        self.next_index += 1;
        let id = SegmentId::new(self.next_index);
        store.write_staged(&id, partial_bytes)?;
        let record = SegmentRecord {
            segment_id: id,
            state: SegmentState::Writing,
            codec: Codec::H264,
            container: "mp4".to_string(),
            has_audio: self.media.audio,
            started_at_ms,
            ended_at_ms: None,
            time_span_ms: 0,
            byte_len: partial_bytes.len() as u64,
            sha256: String::new(),
            frame_count: 0,
            dropped_frames: 0,
            recovery_required: true,
            finalize_reason: None,
        };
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
    duration_ms: u64,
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
        ended_at_ms: Some(started_at_ms + duration_ms),
        time_span_ms: duration_ms,
        byte_len,
        sha256,
        frame_count: media.fps * media.segment_seconds,
        dropped_frames: 0,
        recovery_required: false,
        finalize_reason: None,
    }
}

/// The outcome of reconciling a disk store after a crash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeRecoveryReport {
    pub finalized: Vec<SegmentRecord>,
    pub verified: Vec<SegmentRecord>,
    pub tails: Vec<SegmentRecord>,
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

/// Reconcile a disk store with the external decoder. Read-only: finalized
/// segments are decoded and kept; unfinished tails are isolated and measured.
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
            SegmentState::Writing => {
                record.recovery_required = true;
                report.lost_bytes += record.byte_len;
                report.tails.push(record);
            }
            SegmentState::Finalized | SegmentState::Verified => {
                let decodable = store
                    .published_path(&record.segment_id)
                    .map(|path| {
                        tool.decode_oracle(&path)
                            .map(|report| report.ok())
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if decodable {
                    record.recovery_required = false;
                    if record.state == SegmentState::Verified {
                        report.verified.push(record);
                    } else {
                        report.finalized.push(record);
                    }
                } else {
                    record.recovery_required = true;
                    report.decode_failures.push(record.segment_id.clone());
                    report.tails.push(record);
                }
            }
        }
    }

    // Orphan `.part` files with no manifest entry are preserved and measured.
    for id in store.staged_ids() {
        if known.contains(&id.0) {
            continue;
        }
        let byte_len = store
            .staging_path(&id)
            .metadata()
            .map(|meta| meta.len())
            .unwrap_or(0);
        report.lost_bytes += byte_len;
        report.tails.push(SegmentRecord {
            segment_id: id,
            state: SegmentState::Writing,
            codec: Codec::H264,
            container: "mp4".to_string(),
            has_audio: media.audio,
            started_at_ms: 0,
            ended_at_ms: None,
            time_span_ms: 0,
            byte_len,
            sha256: String::new(),
            frame_count: 0,
            dropped_frames: 0,
            recovery_required: true,
            finalize_reason: None,
        });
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

    #[test]
    fn lost_duration_is_bounded_by_bitrate() {
        // 12000 kbps -> 1500 bytes per ms.
        assert_eq!(lost_duration_ms(1_500, 12_000), 1);
        assert_eq!(lost_duration_ms(0, 12_000), 0);
        assert_eq!(lost_duration_ms(100, 0), 0);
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
}
