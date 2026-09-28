//! WA06 gate matrix (WA06-T01..WA06-T05).
//!
//! These are the acceptance tests from the recording plan: a crash leaves
//! finalized segments decodable and the tail `recovery_required`; a disk
//! reserve stops with a reason instead of truncating; a host crash does not
//! stop capture; target/audio/GPU/sleep changes have explicit state; and a
//! long burst stays bounded with drops/drift inside the profile oracle.

use wind_capture::fixture;
use wind_capture::segments::container;
use wind_capture::segments::recovery;
use wind_capture::{
    AcceptanceThresholds, BufferLimits, CaptureConfig, CaptureError, CaptureWorker, DiskReserve,
    InMemorySegmentStore, QualityProfile, RecordingState, SegmentId, SegmentState, SegmentStore,
    StopReason,
};

fn config(
    buffers: BufferLimits,
    disk: DiskReserve,
    thresholds: AcceptanceThresholds,
) -> CaptureConfig {
    CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
        .unwrap()
        .with_probes(fixture::probes())
        .with_buffers(buffers)
        .unwrap()
        .with_disk(disk)
        .with_thresholds(thresholds)
}

/// WA06-T01 / S08 — kill capture mid-segment.
#[test]
fn wa06_t01_a_crash_keeps_finalized_segments_and_flags_the_tail() {
    let mut store = InMemorySegmentStore::new();
    let mut worker = CaptureWorker::new(config(
        BufferLimits::default(),
        DiskReserve::new(0),
        AcceptanceThresholds::default(),
    ))
    .unwrap();
    let grants = fixture::grant();
    let spec = fixture::spec("ses_t01", false).with_segment_limits(500, 8 * 1024 * 1024);
    worker
        .start(&mut store, &spec, &grants, "req_start", 0)
        .unwrap();

    for frame in fixture::frame_stream(30, 0, 30) {
        worker.ingest_frame("ses_t01", frame).unwrap();
    }
    // now=1000 > segment_max_ms=500, so this drain finalizes segment 1 and
    // opens segment 2.
    assert_eq!(worker.drain(&mut store, "ses_t01", 1_000).unwrap(), 30);

    for frame in fixture::frame_stream(30, 1_000, 10) {
        worker.ingest_frame("ses_t01", frame).unwrap();
    }
    assert_eq!(worker.drain(&mut store, "ses_t01", 1_100).unwrap(), 10);

    // The process dies here: drop the worker, keep the store.
    drop(worker);

    let report = recovery::recover(&store);
    assert_eq!(report.finalized.len(), 1, "segment 1 stays finalized");
    assert_eq!(report.finalized[0].segment_id, SegmentId::new(1));
    assert_eq!(report.tails.len(), 1, "segment 2 is an unfinished tail");
    assert_eq!(report.tails[0].segment_id, SegmentId::new(2));
    assert!(report.tails[0].recovery_required);
    assert!(report.recovery_required());

    // The finalized segment decodes independently; the tail is not published.
    let bytes = store
        .published(&SegmentId::new(1))
        .expect("finalized bytes are published");
    assert!(container::decode(&bytes).is_ok());
    assert!(container::decode(&bytes).unwrap().duration_ms >= 500);
    assert!(!store.is_published(&SegmentId::new(2)));
}

/// WA06-T02 / S15 — disk drops below the reserve.
#[test]
fn wa06_t02_low_disk_finalizes_with_a_reason_and_never_truncates() {
    let mut store = InMemorySegmentStore::new();
    let mut worker = CaptureWorker::new(config(
        BufferLimits::default(),
        DiskReserve::new(1_000),
        AcceptanceThresholds::default(),
    ))
    .unwrap();
    let grants = fixture::grant();
    let spec = fixture::spec("ses_t02", false);
    worker
        .start(&mut store, &spec, &grants, "req_start", 0)
        .unwrap();
    for frame in fixture::frame_stream(30, 0, 45) {
        worker.ingest_frame("ses_t02", frame).unwrap();
    }
    worker.drain(&mut store, "ses_t02", 1_000).unwrap();

    // The write that would cross the floor is refused.
    assert!(worker.admit_write(1_050, 100).is_err());
    assert!(worker.admit_write(10_000, 100).is_ok());

    let receipt = worker
        .on_disk_low(&mut store, "ses_t02", 500, 2_000)
        .unwrap();
    assert!(receipt.applied);

    let status = worker.status("ses_t02", 2_000).unwrap();
    assert_eq!(status.state, RecordingState::Stopped);
    assert_eq!(status.stop_reason, Some(StopReason::LowDisk));
    assert!(status.disk_low);

    let last = status.segments.last().expect("one finalized segment");
    assert_eq!(last.state, SegmentState::Finalized);
    assert_eq!(last.finalize_reason.as_deref(), Some("low_disk"));
    assert!(
        last.byte_len > 0,
        "registered length, not a silent truncation"
    );
    let bytes = store.published(&last.segment_id).expect("published");
    assert!(container::decode(&bytes).is_ok());
}

/// WA06-T03 — UI/host crash keeps recording; grant revoke and emergency stop
/// still reach the worker.
#[test]
fn wa06_t03_a_host_crash_keeps_recording_and_control_paths_still_reach_capture() {
    let mut store = InMemorySegmentStore::new();
    let mut worker = CaptureWorker::new(config(
        BufferLimits::default(),
        DiskReserve::new(0),
        AcceptanceThresholds::default(),
    ))
    .unwrap();
    let grants = fixture::grant();
    let spec = fixture::spec("ses_t03", true);
    worker
        .start(&mut store, &spec, &grants, "req_start", 0)
        .unwrap();

    for frame in fixture::frame_stream(30, 0, 15) {
        worker.ingest_frame("ses_t03", frame).unwrap();
    }
    worker.drain(&mut store, "ses_t03", 500).unwrap();

    let receipt = worker.on_host_lost("ses_t03", 600).unwrap();
    assert!(receipt.applied);

    let mut status = worker.status("ses_t03", 600).unwrap();
    assert_eq!(
        status.state,
        RecordingState::Recording,
        "recording continues"
    );
    assert!(status.automation_paused, "automation pauses");
    assert!(!status.host_alive);
    let recording = worker.recording("ses_t03").unwrap();
    assert!(recording
        .interruption_markers
        .iter()
        .any(|marker| marker.label == "host_lost"));

    // Grant revocation reaches the capture worker and finalizes.
    worker
        .revoke_grant(&mut store, "ses_t03", "grant-screen", 700)
        .unwrap();
    status = worker.status("ses_t03", 700).unwrap();
    assert_eq!(status.state, RecordingState::Stopped);
    assert_eq!(status.stop_reason, Some(StopReason::GrantRevoked));
    let finalized = status
        .segments
        .iter()
        .find(|record| record.state == SegmentState::Finalized)
        .expect("finalized on revoke");
    assert!(container::decode(&store.published(&finalized.segment_id).unwrap()).is_ok());

    // A stopped recording id is never reused: the ledger and metrics of a
    // finished recording must survive a second start attempt.
    let reused = fixture::spec("ses_t03", true);
    assert!(matches!(
        worker.start(&mut store, &reused, &grants, "req_reuse", 800),
        Err(CaptureError::RecordingExists { .. })
    ));
    assert_eq!(
        worker.status("ses_t03", 800).unwrap().stop_reason,
        Some(StopReason::GrantRevoked),
        "the revoked recording is still there after the refused reuse"
    );

    // Emergency stop is a second, independent control path, on its own recording.
    let second = fixture::spec("ses_t03_b", true);
    worker
        .start(&mut store, &second, &grants, "req_start_2", 800)
        .unwrap();
    worker.emergency_stop(&mut store, "ses_t03_b", 900).unwrap();
    let status = worker.status("ses_t03_b", 900).unwrap();
    assert_eq!(status.stop_reason, Some(StopReason::EmergencyStop));
}

/// WA06-T04 — target/audio/GPU/sleep changes have explicit state and never
/// switch target or grant implicitly.
#[test]
fn wa06_t04_environment_changes_have_explicit_state_without_silent_switches() {
    let mut store = InMemorySegmentStore::new();
    let mut worker = CaptureWorker::new(config(
        BufferLimits::default(),
        DiskReserve::new(0),
        AcceptanceThresholds::default(),
    ))
    .unwrap();
    let grants = fixture::grant();

    // Target change: the pinned target is preserved, the recording stops.
    let spec = fixture::spec("ses_target", false);
    worker
        .start(&mut store, &spec, &grants, "req_t", 0)
        .unwrap();
    let observed =
        wind_capture::CaptureTarget::new("window-9", wind_capture::TargetKind::Window, "Other");
    worker
        .on_target_changed(&mut store, "ses_target", &observed, 100)
        .unwrap();
    let status = worker.status("ses_target", 100).unwrap();
    assert_eq!(status.target.target_id, "monitor-1", "no silent switch");
    assert_eq!(status.state, RecordingState::Stopped);
    assert_eq!(status.stop_reason, Some(StopReason::TargetChanged));

    // Audio device loss: the route is unchanged, the recording stops.
    let audio_spec = fixture::spec("ses_audio", true);
    worker
        .start(&mut store, &audio_spec, &grants, "req_a", 200)
        .unwrap();
    worker
        .on_device_lost(&mut store, "ses_audio", "rode-usb", 300)
        .unwrap();
    let status = worker.status("ses_audio", 300).unwrap();
    assert_eq!(status.state, RecordingState::Stopped);
    assert_eq!(status.stop_reason, Some(StopReason::DeviceLost));
    assert_eq!(
        status.audio_routes[0].device, "rode-usb",
        "no silent switch"
    );

    // GPU reset: explicit recovery state.
    let gpu_spec = fixture::spec("ses_gpu", false);
    worker
        .start(&mut store, &gpu_spec, &grants, "req_g", 400)
        .unwrap();
    worker.on_gpu_reset(&mut store, "ses_gpu", 500).unwrap();
    assert_eq!(
        worker.status("ses_gpu", 500).unwrap().stop_reason,
        Some(StopReason::GpuReset)
    );

    // Sleep/resume: pause then resume on the same recording.
    let sleep_spec = fixture::spec("ses_sleep", false);
    worker
        .start(&mut store, &sleep_spec, &grants, "req_s", 600)
        .unwrap();
    worker.on_sleep("ses_sleep", 700).unwrap();
    assert_eq!(
        worker.status("ses_sleep", 700).unwrap().state,
        RecordingState::Paused
    );
    worker.on_resume("ses_sleep", 800).unwrap();
    assert_eq!(
        worker.status("ses_sleep", 800).unwrap().state,
        RecordingState::Recording
    );
}

/// WA06-T05 — long burst under contention: bounded resources, measured drops
/// and a real acceptance oracle.
#[test]
fn wa06_t05_a_long_burst_stays_bounded_and_is_scored_by_the_profile_oracle() {
    let buffers = BufferLimits {
        video_queue_frames: 64,
        audio_queue_samples: 48_000,
        max_segment_bytes: 8 * 1024 * 1024,
        max_frames_per_drain: 32,
    };
    let thresholds = AcceptanceThresholds {
        max_drop_ratio_ppm: 1_000_000,
        max_drift_ms: 1_000,
        min_decode_coverage_ppm: 1_000_000,
    };
    let mut store = InMemorySegmentStore::new();
    let mut worker = CaptureWorker::new(config(buffers, DiskReserve::new(0), thresholds)).unwrap();
    let grants = fixture::grant();
    let spec = fixture::spec("ses_t05", false).with_segment_limits(200, 8 * 1024 * 1024);
    worker.start(&mut store, &spec, &grants, "req", 0).unwrap();

    // A burst arrives faster than the encoder drains it.
    let burst = 1_000u64;
    for frame in fixture::frame_stream(30, 0, burst) {
        worker.ingest_frame("ses_t05", frame).unwrap();
    }
    let peak = worker.run_metrics("ses_t05", 1).unwrap().peak_queue_frames;
    assert!(peak <= 64, "queue is bounded, measured peak {peak}");
    let dropped = worker.status("ses_t05", 1).unwrap().dropped_frames;
    assert!(dropped > 0, "contention is measured, not hidden");

    // Drain the backlog; the queue can never exceed its bound.
    let mut now = 1_000u64;
    loop {
        let drained = worker.drain(&mut store, "ses_t05", now).unwrap();
        if drained == 0 {
            break;
        }
        assert!(worker.recording("ses_t05").unwrap().frames.len() <= 64);
        now += 100;
    }

    worker.verify_finalized(&mut store, "ses_t05").unwrap();
    let metrics = worker.run_metrics("ses_t05", now).unwrap();
    assert_eq!(metrics.total_frames, burst);
    assert_eq!(metrics.dropped_frames, dropped);
    assert!(metrics.peak_queue_frames <= 64);
    assert_eq!(metrics.finalized_segments, metrics.verified_segments);
    assert!(
        thresholds.evaluate(&metrics).is_ok(),
        "within the declared profile: {metrics:?}"
    );

    // The oracle is real: a zero-drop threshold rejects this run.
    let strict = AcceptanceThresholds {
        max_drop_ratio_ppm: 0,
        ..thresholds
    };
    assert!(strict.evaluate(&metrics).is_err());
}
