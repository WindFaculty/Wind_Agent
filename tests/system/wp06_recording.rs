//! WP06 — Native 1080p60 recorder gate matrix (AC12, AC14, AC15, FND-05).
//!
//! 1. `test_ac12_recorder_1080p60_decode_oracle_pass` — real H.264 1080p60
//!    segments and a remuxed master are validated by the external FFmpeg
//!    oracle (`ffprobe` shape + `ffmpeg -f null -` full decode);
//! 2. `test_ac14_crashed_tail_recovery_keeps_finalized_segments_decodable` —
//!    a killed recorder leaves an isolated, measured tail while every
//!    finalized segment still decodes 100%;
//! 3. `test_disk_reserve_threshold_prevents_disk_exhaustion` — below the
//!    reserve the recorder refuses frames without touching the volume;
//! 4. `test_persistent_segment_store_atomic_publish_and_manifest` — the disk
//!    store stages to `.part`, publishes atomically and records a sha256;
//! 5. `test_audio_drift_measurement_and_device_loss` — A/V drift is measured
//!    within the 80 ms band and a lost device never silently switches.

use std::path::Path;

use wind_capture::encoding::Codec;
use wind_capture::media::{DecodeReport, FFmpegTool, MediaInfo, MediaSpec, PINNED_FFMPEG_MAJOR};
use wind_capture::native::{self, NativeRecorder};
use wind_capture::segments::disk::{DiskSegmentStore, SegmentFormat};
use wind_capture::{
    sha256_hex, AudioPipeline, AudioRoute, AudioTrack, AvSyncMonitor, CaptureError, DiskReserve,
    RouteKind, SegmentLedger, SegmentState, SegmentStore,
};

fn fixed_mic() -> AudioRoute {
    AudioRoute::new("mic-1", RouteKind::Microphone, "rode-usb")
}

fn require_oracle(tool: &FFmpegTool) -> Result<(), ()> {
    match tool.version_major() {
        Some(major) if major == PINNED_FFMPEG_MAJOR => Ok(()),
        other => panic!(
            "FFmpeg {other:?} is not the pinned major {PINNED_FFMPEG_MAJOR}: {}",
            tool.version()
        ),
    }
}

fn probe_and_decode(
    tool: &FFmpegTool,
    path: &Path,
    media: &MediaSpec,
) -> (MediaInfo, DecodeReport) {
    let info = tool.probe(path).expect("ffprobe a real media file");
    media
        .require_hd1080p60(&info)
        .unwrap_or_else(|error| panic!("{} is not 1080p60 h264: {error}", path.display()));
    let decode = tool.decode_oracle(path).expect("run the decode oracle");
    assert!(
        decode.ok(),
        "ffmpeg could not fully decode {}: {}",
        path.display(),
        decode.stderr
    );
    (info, decode)
}

/// AC12 — a real 1080p60 h264 recording decodes cleanly end to end.
#[test]
fn test_ac12_recorder_1080p60_decode_oracle_pass() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_oracle(&tool).expect("pinned FFmpeg major");

    let dir = tempfile::tempdir().unwrap();
    let media = MediaSpec::hd1080p60();
    let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
    let mut recorder = NativeRecorder::start(tool.clone(), media.clone(), 0).unwrap();

    let first = recorder.record_segment(&mut store, 0).unwrap();
    let second = recorder
        .record_segment(&mut store, media.segment_ms())
        .unwrap();
    assert_eq!(first.state, SegmentState::Finalized);
    assert_eq!(second.state, SegmentState::Finalized);

    // Every published segment is a real decodable 1080p60 file.
    for record in recorder.finalized() {
        let path = store
            .published_path(&record.segment_id)
            .expect("published path");
        assert!(path.extension().and_then(|ext| ext.to_str()) == Some("mp4"));
        let (info, _) = probe_and_decode(&tool, &path, &media);
        assert_eq!(info.fps_num, 60);
        assert!(info.has_audio, "the reference track carries AAC audio");
    }

    // The master is a real remux, not a byte join, and decodes fully.
    let master = dir.path().join("master.mp4");
    let info = recorder.export_master(&store, &master).unwrap();
    media.require_hd1080p60(&info).unwrap();
    assert!(
        info.nb_frames >= u64::from(media.fps) * u64::from(media.segment_seconds) * 2,
        "master carries both segments: {info:?}"
    );
    let (master_info, _) = probe_and_decode(&tool, &master, &media);
    assert_eq!((master_info.width, master_info.height), (1920, 1080));
    assert_eq!((master_info.fps_num, master_info.fps_den), (60, 1));
    assert_eq!(master_info.codec, "h264");
}

/// AC14 — a killed recorder only loses the unfinished tail; finalized segments
/// survive and are still decodable.
#[test]
fn test_ac14_crashed_tail_recovery_keeps_finalized_segments_decodable() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_oracle(&tool).expect("pinned FFmpeg major");

    let dir = tempfile::tempdir().unwrap();
    let media = MediaSpec::hd1080p60();
    let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
    let mut recorder = NativeRecorder::start(tool.clone(), media.clone(), 0).unwrap();

    let finalized = recorder.record_segment(&mut store, 0).unwrap();
    let finalized_sha = finalized.sha256.clone();

    // Kill mid-segment: half of a real segment lands in `.part` and nothing is
    // published for it. A kill writes the file and no manifest row — the row
    // `begin` wrote stays `writing` — so recovery finds the tail on its own
    // instead of a test hand-authoring evidence of a crash that never happened.
    let real = store.published_file_bytes(&finalized.segment_id).unwrap();
    let tail = &real[..real.len() / 2];
    store
        .write_staged(&wind_capture::SegmentId::new(2), tail)
        .unwrap();
    assert!(!store.is_published(&wind_capture::SegmentId::new(2)));

    // Process dies: drop the recorder and the store handle.
    drop(recorder);
    drop(store);

    // Restart: reopen from disk and reconcile with the external decoder.
    let store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4).unwrap();
    let report = native::recover(&store, &tool, &media).unwrap();
    assert_eq!(report.finalized.len(), 1, "the finalized segment survives");
    assert_eq!(report.tails.len(), 1, "the unfinished tail is isolated");
    assert!(report.recovery_required());
    assert_eq!(report.lost_bytes, tail.len() as u64);
    assert!(
        report.lost_within_segment_bound(),
        "lost {}ms must stay within one {}ms segment",
        report.lost_duration_ms,
        report.segment_max_ms
    );

    // The finalized segment is byte-identical and decodes 100%.
    let bytes = store.published(&finalized.segment_id).unwrap();
    assert_eq!(sha256_hex(&bytes), finalized_sha);
    let path = store.published_path(&finalized.segment_id).unwrap();
    probe_and_decode(&tool, &path, &media);

    // Export from the survivors only still produces a decodable master.
    let master = dir.path().join("recovered-master.mp4");
    let info = native::export_master(&store, &tool, &report.finalized, &master).unwrap();
    media.require_hd1080p60(&info).unwrap();
    probe_and_decode(&tool, &master, &media);
}

/// Disk reserve — below the floor no frame is accepted and no file is written.
#[test]
fn test_disk_reserve_threshold_prevents_disk_exhaustion() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    let media = MediaSpec::hd1080p60();
    let dir = tempfile::tempdir().unwrap();
    let reserve = DiskReserve::new(50 * 1024 * 1024);

    let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Mp4)
        .unwrap()
        .with_reserve(reserve);
    // Virtual limit: 1 MB free, far below the reserve. The C: drive is never
    // filled to test this.
    store.set_available_bytes(1024 * 1024);
    let error = store
        .write_staged(&wind_capture::SegmentId::new(1), &[0u8; 4096])
        .unwrap_err();
    assert!(matches!(error, CaptureError::DiskReserve { .. }));

    let mut recorder = NativeRecorder::start(tool, media.clone(), 0).unwrap();
    let error = recorder.record_segment(&mut store, 0).unwrap_err();
    assert!(
        matches!(error, CaptureError::DiskReserve { .. }),
        "a low disk stops before encoding: {error:?}"
    );
    assert!(store.published_ids().is_empty());
    assert!(store.staged_ids().is_empty());

    // Recovering the volume admits the segment again.
    store.set_available_bytes(10 * 1024 * 1024 * 1024);
    let record = recorder.record_segment(&mut store, 0).unwrap();
    assert_eq!(record.state, SegmentState::Finalized);
    assert_eq!(store.published_ids().len(), 1);
}

/// The persistent store stages to `.part`, publishes atomically and hashes.
#[test]
fn test_persistent_segment_store_atomic_publish_and_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
    let mut ledger = SegmentLedger::new();

    let record = ledger
        .begin(&mut store, Codec::H264, "seg", false, 0)
        .unwrap();
    ledger
        .append(&mut store, &record.segment_id, b"frame-batch", 6, 0)
        .unwrap();

    // Before publish only the `.part` staging file exists.
    assert!(store.staging_path(&record.segment_id).exists());
    assert!(!store.final_path(&record.segment_id).exists());
    assert!(!store.is_published(&record.segment_id));

    let finalized = ledger
        .finalize(&mut store, &record.segment_id, 5_000, None)
        .unwrap();

    // The atomic rename leaves exactly one final file and no `.part`.
    assert!(!store.staging_path(&record.segment_id).exists());
    assert!(store.final_path(&record.segment_id).exists());
    assert!(store.is_published(&record.segment_id));
    let bytes = store.published(&record.segment_id).unwrap();
    assert_eq!(sha256_hex(&bytes), finalized.sha256);
    assert_eq!(finalized.sha256.len(), 64);

    // The manifest is persisted and reloaded by a fresh store handle.
    assert!(dir.path().join("manifest.json").exists());
    let reopened = DiskSegmentStore::open(dir.path(), SegmentFormat::Wseg).unwrap();
    assert_eq!(reopened.load_manifest().len(), 1);
    assert!(reopened.is_published(&record.segment_id));
    assert_eq!(reopened.load_manifest()[0].sha256, finalized.sha256);
}

/// AC15 — audio/video drift is measured within 80 ms and a lost device is
/// explicit with no silent route switch.
#[test]
fn test_audio_drift_measurement_and_device_loss() {
    let mut pipeline = AudioPipeline::new(vec![AudioTrack::new(fixed_mic(), 48_000, 1, 0)]);
    pipeline.ingest("mic-1", 48_000, 1_000).unwrap();
    assert_eq!(pipeline.drift_ms(1_000), 0, "on-time audio has no drift");
    pipeline.ingest("mic-1", 24_000, 2_000).unwrap();
    assert_eq!(
        pipeline.drift_ms(2_000),
        -500,
        "half a second of missing audio"
    );

    // A/V offset against the shared monotonic clock within the 80 ms band.
    let mut monitor = AvSyncMonitor::with_default_tolerance();
    assert_eq!(monitor.observe(0, 1_000, 1_030), 30);
    assert_eq!(monitor.observe(1_000, 2_000, 1_930), -70);
    assert!(monitor.within_tolerance(), "{:?}", monitor.samples());
    assert_eq!(monitor.max_abs_offset_ms(), 70);

    // A real drift beyond the band is reported, not hidden.
    assert_eq!(monitor.observe(2_000, 3_000, 2_820), -180);
    assert!(!monitor.within_tolerance());
    assert_eq!(monitor.drifted_samples(), 1);

    // Device loss: terminal, explicit, and no silent switch to another route.
    assert!(matches!(
        pipeline.on_device_lost("rode-usb"),
        Err(CaptureError::DeviceLost { .. })
    ));
    monitor.on_device_loss("rode-usb");
    assert!(monitor.device_lost());
    assert_eq!(
        pipeline.routes()[0].device,
        "rode-usb",
        "route is unchanged"
    );
    assert!(pipeline.ingest("mic-1", 48_000, 3_000).is_err());
    assert!(pipeline.tracks()[0].device_lost());
}
