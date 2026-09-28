//! Real Windows screen and audio capture (the WA06 real-input path).
//!
//! Before this module, nothing in the repository opened a screen or a
//! microphone: the media port built its video from FFmpeg's own `testsrc2`
//! pattern and its audio from a `sine` tone. That is a *fixture* — it proves the
//! encoder, the muxer, the segment ledger and the `ffprobe` oracle all work
//! without a device — and it is now named as one. This module is the other half:
//! real `GraphicsCaptureItem` pixels and real WASAPI samples, encoded by the same
//! pinned FFmpeg and measured by the same `ffprobe`.
//!
//! # Where the pixels travel, and why
//!
//! `crate::video::Frame` is a metadata-only contract (`sequence`,
//! `timestamp_ms`, `keyframe`) and stays that way: names, not pixels. Putting
//! megabytes of RGBA into that struct would turn a bounded queue of names into
//! a bounded queue of screen copies, and the type is `Copy` and `Serialize` for
//! good reasons.
//!
//! So pixels travel through [`frame::FramePipe`], a `sync_channel` whose
//! capacity is *frames in flight*. That is the same bound as `FrameQueue`,
//! expressed in the unit that actually costs memory. The producer
//! (`source::PixelSource`) uses `try_send` and never blocks: when the encoder
//! falls behind, the newest frame is dropped and counted, exactly as
//! `DropPolicy::DropNewest` does. `ARCHITECTURE.md` invariant 4 holds, and
//! `frame::tests::the_pipe_is_bounded_so_memory_cannot_grow_under_contention` is
//! what proves it.
//!
//! # The flow
//!
//! ```text
//!   run()
//!     |- audio first: WASAPI -> scratch.wav      (bounded by duration)
//!     |- video second: WGC -> FramePipe -> ffmpeg stdin -> out.mp4
//!     `- ffprobe measures the result
//! ```
//!
//! [`run`] has one production caller: `crate::worker::SegmentSource::Real`, which
//! invokes it once per segment at the moment that segment closes and stages the
//! bytes it produced. The worker owns the timeline — state, markers, boundaries,
//! metrics — and this module owns the bytes; the two are deliberately separate
//! so the device-free contract path can run with no device at all.
//!
//! Audio is captured before video, not concurrently, because FFmpeg has one
//! stdin and it is already carrying raw video; a second growing input file would
//! be read against a length the writer has not reached yet, which ships a
//! silently truncated audio track. Sequential capture costs about twice the
//! segment duration in wall time.
//!
//! # Silence is not liveness
//!
//! WGC is change-driven, so a poll that comes back empty means "nothing changed"
//! — or "the target vanished", because a minimized window has no composition
//! surface and delivers nothing either. The two are the *same observation* to
//! this side of the pipe; see [`cadence`] for why no threshold can separate
//! them. What the consumer can do is stop *claiming* liveness: after
//! `StalePolicy::stale_after` of silence it records `RealCapture::stale_at_ms`,
//! and once held frames dominate the segment it records
//! `RealCapture::degraded`. The held pixels stay — they are real, and the start
//! of the segment is a real recording — but the report can no longer be read
//! as "a 30 s screen was captured" when it was one image for 28 s of it.
//!
//! ponytail: sequential audio-then-video doubles a segment's wall time, and the
//! scratch WAV has one fixed name per scratch directory. If concurrent capture
//! matters, mux live by giving the audio a second stream FFmpeg can follow (a
//! `nut` intermediate on disk, or two pinned invocations with `-c copy`), not by
//! reading a file that is still being appended to; make the WAV name unique at
//! the same time.

pub mod audio;
pub mod cadence;
pub mod error;
pub mod frame;
pub mod probe_concurrency;
pub mod source;
pub mod target;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::audio::AudioRoute;
use crate::media::{FFmpegTool, MediaInfo, MediaSpec};

use audio::{AudioCaptureReport, AudioCaptureRequest};
use cadence::StalePolicy;
use error::WgcError;
use frame::FramePipe;
use source::start as start_capture;
use target::{FrameBudget, ScreenTarget};

/// How often the consumer re-checks the stop conditions while a frame is
/// wanted. Long enough not to spin, short enough that stopping is prompt.
const POLL: Duration = Duration::from_millis(100);

/// Screen-capture sessions opened in this process.
///
/// # The counter is a policy now, not a reproduction
///
/// It was a reproduction. `windows-capture` 2.0.1 and `wasapi` 0.24.0 could not
/// both be driven in one process in an interleaved order: a WGC session, then
/// a WASAPI session, then a second WGC session faulted with
/// `STATUS_ACCESS_VIOLATION` and took the process with it. The bisect table
/// below is that evidence, and the exact plan that faulted was `frame-only
/// capture -> WASAPI capture -> full capture`.
///
/// **The fault has not reproduced since.** `probe_concurrency` measured
/// concurrent WGC + WASAPI in fourteen configurations — overlapping sessions,
/// two WGC sessions under one live WASAPI session, the STA-apartment trap, a
/// second WASAPI session on its own thread — and the Windows event log's
/// `0xc0000005` entries stopped hours afterwards and have not returned. What
/// the evidence supports is "stopped reproducing on one machine", which is not
/// "never happens"; the crate has no second machine.
///
/// # Why it stays anyway
///
/// The alternative to the guard is not an error, it is a process kill. `run`
/// cannot catch a `STATUS_ACCESS_VIOLATION` in another crate's frame, and a
/// capture process dying mid-recording loses whatever tail it held. So the
/// guard is kept, fail-closed and unchanged:
///
/// * it is **not narrowed to live sessions**. A count of *open* sessions would
///   be narrower and would re-open the faulting plan: after segment 1 closes
///   its screen session, segment 2's "audio first" capture would find the guard
///   open, and `WGC -> WASAPI -> WGC` is precisely the plan that faulted.
///   Narrowing here trades a guarantee for a hypothesis about one machine.
/// * it is **not deleted**. Fourteen clean configurations cannot distinguish
///   "fixed" from "not exercised today" — the arms depend on a compositor, a
///   driver, an endpoint and the order the harness happens to pick.
///
/// What it costs is nothing: [`run`] captures audio *before* video, so a
/// recording that opens one `RealCaptureSpec` per segment never trips it. It
/// only bites a caller who tries to interleave, and for that caller it names
/// the constraint instead of killing the capture.
///
/// The real fix remains architectural — hold one screen session for the whole
/// recording and cut segments out of its frame pipe — which is a change to the
/// segmenter in `crate::segments`, outside this module's ownership.
/// `probe_concurrency` is the harness that would justify relaxing any of this.
/// It needs a live display and a microphone, so it is behind the
/// `capture-hardware-probe` feature *and* `#[ignore]`d (one gate is not
/// enough: `scripts/test.ps1` runs `--all-features`). Run it deliberately:
///
/// ```text
/// cargo test -p wind-capture --features capture-hardware-probe -- \
///     --ignored --test-threads=1
/// ```
///
/// ```text
/// WASAPI -> WGC          audio first, then the screen
/// WGC   -> WGC           two screen sessions back to back
/// WGC   -> sleep -> WGC  a screen session with a gap
/// WGC   -> CoInitializeEx -> WGC   a bare COM init between them
/// ```
///
/// and these are the two orders the counter exists to make unreachable:
///
/// ```text
/// WGC -> WASAPI -> WGC
/// WGC -> WASAPI -> WGC   (with the audio session on its own thread too)
/// ```
static SCREEN_SESSIONS_STARTED: AtomicU64 = AtomicU64::new(0);

/// Screen-capture sessions this process has opened.
pub fn screen_sessions_started() -> u64 {
    SCREEN_SESSIONS_STARTED.load(Ordering::Acquire)
}

/// Everything one real capture segment needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealCaptureSpec {
    /// What to capture: monitor, window, or a region of one.
    pub target: ScreenTarget,
    /// The audio route to capture, or `None` for a silent segment.
    pub audio: Option<AudioRoute>,
    /// Frames the consumer will accept before it stops. Bounded, so a source
    /// that floods cannot make the encode run forever.
    pub budget: FrameBudget,
    /// Frames allowed in flight between the capture thread and the encoder.
    /// This is the memory bound.
    pub queue_frames: usize,
    /// How long a change-driven source may stay silent before the capture stops
    /// claiming liveness, and how much of a segment may be a held frame before
    /// it stops being called a recording. Carried here rather than baked into
    /// the consumer loop so a caller with a known-slow target can widen it
    /// without editing the loop.
    pub cadence: StalePolicy,
}

impl RealCaptureSpec {
    pub fn new(target: ScreenTarget, budget: FrameBudget) -> Self {
        Self {
            target,
            audio: None,
            budget,
            // One frame in flight. `FramePipe` pushes a full frame per slot, so
            // this is `width * height * 4` bytes of headroom and nothing more.
            queue_frames: 1,
            cadence: StalePolicy::default(),
        }
    }

    pub fn with_audio(mut self, route: AudioRoute) -> Self {
        self.audio = Some(route);
        self
    }

    /// Replace the silence bound and the held-share limit. Only a caller that
    /// knows its target's real frame interval has reason to; the default is
    /// already wider than any compositor hiccup.
    pub fn with_cadence(mut self, cadence: StalePolicy) -> Self {
        self.cadence = cadence;
        self
    }
}

/// What a real capture produced. Every field is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealCapture {
    /// The `ffprobe`-measured output.
    pub info: MediaInfo,
    /// Frames actually written to the encoder.
    pub frames_written: u64,
    /// Frames the encoder refused because it was behind. Part of the metrics.
    pub frames_dropped: u64,
    /// Frames the source did not deliver because nothing on screen changed, and
    /// for which the last captured frame was re-sent to keep the cadence. These
    /// are real pixels, held; they are counted apart from captured frames so
    /// "how much actually changed" stays answerable.
    pub frames_repeated: u64,
    /// The recording-clock time the source stopped delivering *new* frames,
    /// once that silence passed the cadence bound. `None` means the source
    /// never lapsed and liveness was claimed for the whole segment. `Some(t)`
    /// means every frame after `t` is one held image: real pixels, but a
    /// capture that stopped being a recording at `t` without saying so.
    ///
    /// This is the middle of the segment answering what the start already
    /// answers with `WgcError::NoFramesCaptured`.
    pub stale_at_ms: Option<u64>,
    /// Held frames are a larger share of the segment than the cadence policy
    /// allows, so this file is one image wearing a video's clothes. Judged on
    /// the consumer's own counts under the policy that was in force, not
    /// recomputed later under a different one.
    ///
    /// A flag and not an error: the frames are real, and a `WgcError` would
    /// take the encoded file with it. See [`cadence`].
    pub degraded: bool,
    /// The audio track, when one was requested and captured.
    pub audio: Option<AudioCaptureReport>,
}

impl RealCapture {
    /// The declared rate the capture aimed for, so a caller can say whether the
    /// source actually kept up.
    pub fn effective_fps(&self) -> f64 {
        if self.info.duration_ms == 0 {
            return 0.0;
        }
        self.frames_written as f64 * 1_000.0 / self.info.duration_ms as f64
    }
}

/// Capture `target` for `spec.budget`, encode with the pinned tool, and measure
/// the result. `out` is the file to produce; `scratch` is a directory the
/// caller owns for the WAV (removed on the way out either way).
///
/// Fails, loudly and with the cause named, when: the Graphics Capture API is
/// absent, the target cannot be opened, the region does not fit, the audio
/// endpoint is missing or held, or the capture produced no frames. It never
/// produces a clip from anything but real capture.
pub fn run(
    tool: &FFmpegTool,
    spec: &MediaSpec,
    capture: &RealCaptureSpec,
    out: &Path,
    scratch: &Path,
    encoder: &str,
) -> Result<RealCapture, WgcError> {
    let duration_ms = capture.budget.max_duration_ms;
    if duration_ms == 0 {
        return Err(WgcError::TargetNotFound(
            "a zero-length capture cannot produce a segment".to_string(),
        ));
    }
    if !source::is_supported() {
        return Err(WgcError::UnsupportedPlatform);
    }
    // Validate before spending an audio capture on a profile the encoder will
    // refuse anyway.
    spec.validate()?;

    // Audio first: a finished WAV is something FFmpeg can read once, whereas a
    // file still being appended to would be read against a length the writer
    // has not reached.
    //
    // On its own thread because `capture_to_wav` blocks and the module contract
    // says to run it on one. It is *not* the fix for the interop fault — the
    // fault reproduces identically with the capture on its own thread; the
    // guard below is what makes it unreachable.
    let wav_path: PathBuf = scratch.join("wind-capture-audio.wav");
    let audio = match &capture.audio {
        Some(route) => {
            // The guard. Failing here is deliberate: the plan past this point
            // has a history of taking the process with it, and a named refusal
            // is the only outcome a recorder survives. See
            // `SCREEN_SESSIONS_STARTED` for why the count is never narrowed
            // and never removed.
            let started = screen_sessions_started();
            if started > 0 {
                return Err(WgcError::CaptureSessionOrder {
                    route_id: route.route_id.clone(),
                    sessions: started,
                });
            }
            Some(std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        audio::capture_to_wav(&AudioCaptureRequest::new(
                            route.clone(),
                            &wav_path,
                            duration_ms,
                        ))
                    })
                    .join()
                    .unwrap_or_else(|_| {
                        Err(WgcError::AudioCaptureFailed {
                            samples: 0,
                            reason: "the audio capture thread panicked".to_string(),
                        })
                    })
            })?)
        }
        None => None,
    };
    let audio_input = match &audio {
        None => None,
        // A measured zero — an idle loopback endpoint — is a quiet desktop
        // captured honestly, not a fault. The segment comes out video-only, the
        // report says `samples == 0`, and `ffprobe` shows no audio stream, so
        // nothing claims audio that was not captured. A *microphone* that
        // measures zero never reaches here: `capture_to_wav` refuses it.
        Some(report) if report.samples == 0 => None,
        Some(report) => {
            if !audio::wav_is_usable(&wav_path) {
                let _ = std::fs::remove_file(&wav_path);
                return Err(WgcError::AudioCaptureFailed {
                    samples: report.samples,
                    reason: format!(
                        "route {:?} captured {} samples but the WAV is missing or empty",
                        report.route_id, report.samples
                    ),
                });
            }
            Some(report.path.clone())
        }
    };

    let result = capture_video(
        tool,
        spec,
        capture,
        out,
        audio_input.as_deref(),
        encoder,
        duration_ms,
    );
    let _ = std::fs::remove_file(&wav_path);
    result.map(|mut report| {
        report.audio = audio;
        report
    })
}

/// The video half: open the item, stream real frames into the pinned encoder.
///
/// The first frame is pulled *before* the encoder is spawned, because FFmpeg's
/// `rawvideo` demuxer must be told the surface size up front and the only
/// honest source for that size is a frame the capture actually produced.
/// Declaring the profile size instead would silently mis-parse every frame of
/// a capture whose resolution differs from the profile.
#[allow(clippy::too_many_arguments)]
fn capture_video(
    tool: &FFmpegTool,
    spec: &MediaSpec,
    capture: &RealCaptureSpec,
    out: &Path,
    audio: Option<&Path>,
    encoder: &str,
    duration_ms: u64,
) -> Result<RealCapture, WgcError> {
    let (pipe, receiver, stats) = FramePipe::with_stats(capture.queue_frames);
    let handle = start_capture(capture.target, capture.target.region_rect(), pipe)?;
    SCREEN_SESSIONS_STARTED.fetch_add(1, Ordering::AcqRel);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(duration_ms);
    let cadence = &capture.cadence;

    // Wait for the first real frame, bounded by the same budget as everything
    // after it. Nothing captured means no segment.
    let first = loop {
        if Instant::now() >= deadline {
            let _ = handle.stop();
            return Err(WgcError::NoFramesCaptured);
        }
        if let Some(frame) = receiver.recv_timeout(POLL) {
            break frame;
        }
    };
    let size = (first.width, first.height);
    let mut last = first.rgba.clone();
    let mut written: u64 = 0;
    let mut repeated: u64 = 0;
    // When a *new* frame last arrived. The first one was at most one `POLL`
    // before this line, which is 5% of the default bound and errs toward
    // reporting the silence short, so the bound is the conservative side.
    let mut last_new = Instant::now();
    // The recording clock `deadline` is measured on, so `stale_at_ms` and
    // `info.duration_ms` are the same timeline.
    let mut stale_at_ms: Option<u64> = None;
    let mut pending = Some(first);

    // The closure is the consumer half: it owns the frame budget, so the
    // producer never has to make a stop decision. `last` is never empty here —
    // the first frame was already pulled — so a poll that comes back empty with
    // a live capture thread means the screen did not change, not that there is
    // nothing to send.
    let encode = tool.encode_from_frames(spec, size, duration_ms, encoder, audio, out, &mut || {
        if written >= capture.budget.max_frames || Instant::now() >= deadline {
            return None;
        }
        if let Some(frame) = pending.take() {
            last = frame.rgba;
            written += 1;
            return Some(last.clone());
        }
        match receiver.recv_timeout(POLL) {
            Some(frame) => {
                last_new = Instant::now();
                last = frame.rgba;
                written += 1;
                Some(last.clone())
            }
            // Windows Graphics Capture is change-driven: a static screen
            // delivers nothing. Holding the last real frame is what a
            // recorder should do, and it is not a synthetic pattern —
            // every byte came off the GPU. Counted apart from captured
            // frames so "how much actually changed" stays answerable.
            //
            // It is also, observationally, the same thing a minimized window
            // and a wedged capture thread look like, so the frame is held but
            // the claim is not: past the bound this records *when* the source
            // stopped being a source, and the report carries it from there.
            // Nothing here stops the stream, because a static desktop is
            // silent for as long as a dead one and stopping would break the
            // legitimate mostly-static capture. `degraded` is what separates
            // them, and only after the segment is long enough to mean it.
            None if !handle.is_finished() => {
                if stale_at_ms.is_none() && cadence.is_stale(last_new.elapsed()) {
                    stale_at_ms = Some(started.elapsed().as_millis() as u64);
                }
                repeated += 1;
                written += 1;
                Some(last.clone())
            }
            // The capture thread ended (item closed, or a handler error).
            // The stream ends and the encoder finalises what it has.
            None => None,
        }
    });

    // Whether the encode worked or not, the capture thread has to end. A
    // handler error (a mid-segment resize, a failed crop) is a real finding and
    // is reported rather than dropped on the floor.
    let stopped = handle.stop();
    let encoded = encode?;
    if let Err(error) = stopped {
        return Err(WgcError::TargetClosed(format!("capture thread: {error}")));
    }

    Ok(RealCapture {
        info: encoded.info,
        frames_written: encoded.frames_written,
        frames_dropped: stats.dropped(),
        frames_repeated: repeated,
        // The consumer's own counts, not the encoder's: the question is what the
        // source did, and a mid-segment encoder failure must not turn a dead
        // source into a healthy-looking one by shrinking the denominator.
        stale_at_ms,
        degraded: cadence.repeat_limit_exceeded(written, repeated),
        audio: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget() -> FrameBudget {
        FrameBudget::for_duration(60, 1_000)
    }

    #[test]
    fn a_spec_defaults_to_a_silent_single_frame_bounded_capture() {
        let spec = RealCaptureSpec::new(ScreenTarget::monitor(1), budget());
        assert!(spec.audio.is_none(), "audio is opt-in, never assumed");
        assert_eq!(spec.queue_frames, 1, "one frame in flight bounds memory");
        assert_eq!(spec.budget.max_frames, 60);
        // The silence bound is a configured number with a default, not a
        // constant inside the consumer loop.
        assert_eq!(spec.cadence, StalePolicy::default());
        assert_eq!(spec.cadence.stale_after, Duration::from_millis(2_000));
    }

    #[test]
    fn the_cadence_bound_is_configurable_by_a_caller_who_knows_its_target() {
        let slow = StalePolicy {
            stale_after: Duration::from_millis(10_000),
            degraded_repeat_permille: 900,
        };
        let spec = RealCaptureSpec::new(ScreenTarget::monitor(1), budget()).with_cadence(slow);
        assert_eq!(spec.cadence, slow);
        assert_ne!(spec.cadence, StalePolicy::default());

        let default = RealCaptureSpec::new(ScreenTarget::monitor(1), budget());
        assert_eq!(
            default.cadence,
            StalePolicy::default(),
            "the default is the documented policy, not an empty one"
        );
    }

    #[test]
    fn the_pipe_a_capture_builds_bounds_memory_by_frames_in_flight() {
        let (pipe, _receiver, stats) = FramePipe::with_stats(3);
        assert_eq!(pipe.capacity(), 3);
        assert_eq!(pipe.bound_bytes(1_920, 1_080), 3 * 1_920 * 1_080 * 4);
        assert_eq!(
            stats.dropped(),
            0,
            "a fresh pipe has dropped nothing, not 'dropped unknown'"
        );
    }

    #[test]
    fn a_zero_length_capture_is_refused_before_anything_is_opened() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let mut capture = RealCaptureSpec::new(ScreenTarget::monitor(1), budget());
        capture.budget.max_duration_ms = 0;

        let refused = run(
            &tool,
            &MediaSpec::hd1080p60(),
            &capture,
            &dir.path().join("out.mp4"),
            dir.path(),
            "libx264",
        );
        assert!(
            matches!(refused, Err(WgcError::TargetNotFound(_))),
            "a zero-length segment is refused, not encoded as an empty file: {refused:?}"
        );
        assert!(!dir.path().join("out.mp4").exists());
    }

    #[test]
    fn a_missing_target_is_a_named_error_and_never_a_synthetic_clip() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.mp4");
        // A HWND that is certainly not a top-level window.
        let capture = RealCaptureSpec::new(ScreenTarget::window(0xdead_beef), budget());

        let refused = run(
            &tool,
            &MediaSpec::hd1080p60(),
            &capture,
            &out,
            dir.path(),
            "libx264",
        );
        assert!(
            matches!(refused, Err(WgcError::TargetNotFound(_))),
            "a target that cannot be opened must name itself: {refused:?}"
        );
        assert!(
            !out.exists(),
            "the failure must not leave a file that reads as a recording"
        );
    }

    /// A measured-looking `MediaInfo` for the report-shaped tests below, which
    /// differ only in the two cadence facts.
    fn measured(duration_ms: u64, nb_frames: u64) -> MediaInfo {
        MediaInfo {
            codec: "h264".to_string(),
            width: 1_920,
            height: 1_080,
            fps_num: 60,
            fps_den: 1,
            duration_ms,
            nb_frames,
            has_audio: false,
        }
    }

    #[test]
    fn the_effective_rate_is_derived_from_what_was_measured() {
        let capture = RealCapture {
            info: measured(2_000, 100),
            frames_written: 100,
            frames_dropped: 0,
            frames_repeated: 0,
            // A capture that never lapsed reports exactly that: liveness was
            // claimed for the whole segment, and nothing is held to hide.
            stale_at_ms: None,
            degraded: false,
            audio: None,
        };
        assert!((capture.effective_fps() - 50.0).abs() < 0.001);
        assert!(
            capture.stale_at_ms.is_none() && !capture.degraded,
            "a live source must be reported as live, or the flag is noise"
        );

        let empty = RealCapture {
            info: MediaInfo {
                duration_ms: 0,
                ..capture.info.clone()
            },
            ..capture
        };
        assert_eq!(empty.effective_fps(), 0.0, "zero duration cannot divide");
    }

    #[test]
    fn a_frozen_segment_reports_when_the_source_went_away_and_is_called_degraded() {
        // The defect, restated as the report a consumer now gets: a 30 s
        // segment that is one real frame held for 28 s of it. It is still a
        // valid file — the pixels are real, and the `Err` path would have
        // deleted them — but it is not reported as a clean capture.
        let policy = StalePolicy::default();
        let frozen = RealCapture {
            info: measured(30_000, 1_800),
            frames_written: 1_800,
            frames_dropped: 0,
            frames_repeated: 1_799,
            stale_at_ms: Some(2_000),
            degraded: true,
            audio: None,
        };
        assert_eq!(frozen.stale_at_ms, Some(2_000));
        assert!(frozen.degraded);
        assert!(
            policy.repeat_limit_exceeded(frozen.frames_written, frozen.frames_repeated),
            "the report's own counts must justify the flag it carries"
        );
        assert!(
            frozen.stale_at_ms.unwrap() < frozen.info.duration_ms,
            "the source went away inside the segment, not after it"
        );
    }

    /// A short, cheap profile for the hardware probes below. The real path
    /// never rescales, so the profile supplies only the rate, the bitrate and
    /// the audio switch; the resolution comes from whatever the monitor is.
    fn probe_spec() -> MediaSpec {
        MediaSpec {
            width: 320,
            height: 240,
            fps: 30,
            bitrate_kbps: 2_000,
            segment_seconds: 1,
            audio: false,
            audio_sample_hz: 48_000,
        }
    }

    /// The guard is the only thing between a caller and a process fault, so the
    /// part of it that can be checked without a device is. The counter is
    /// read-only from here and the refusal names the constraint instead of
    /// faulting. The *device* half — that a WASAPI capture really is refused
    /// once a session has started — stays in
    /// `requires_real_hardware_…` below, where the real session counter is.
    #[test]
    fn the_session_guard_names_the_constraint_it_refuses() {
        let before = screen_sessions_started();
        assert_eq!(
            screen_sessions_started(),
            before,
            "reading the counter never opens a session"
        );
        let error = WgcError::CaptureSessionOrder {
            route_id: "mic-1".to_string(),
            sessions: 2,
        };
        let text = error.to_string();
        assert!(text.contains("mic-1"), "{text}");
        assert!(text.contains("WGC -> WASAPI -> WGC"), "{text}");
        // A refusal has to tell the caller what to do instead, and there is a
        // real one: capture the screen somewhere else.
        assert!(text.contains("sibling process"), "{text}");
    }

    /// Requires real hardware. One test, deliberately, and in a fixed order:
    /// every WASAPI probe runs *before* the first screen session, because the
    /// `WGC -> WASAPI -> WGC` interleaving has a history of faulting the
    /// process (see the `SCREEN_SESSIONS_STARTED` docs). Splitting these into
    /// separate `#[test]`s would hand the order to the harness and fault the
    /// process.
    ///
    /// It fails loudly by design, following `tests/system/wp06_recording.rs`: a
    /// host without a capturable display or an audio endpoint reports *which
    /// prerequisite is missing*, it never passes by skipping. A green run
    /// therefore means "a real monitor and a real endpoint were captured on this
    /// machine", not "the code compiled" — which is why it is *not* behind a
    /// feature flag. `probe_concurrency` is the experiment and that one is.
    #[test]
    fn requires_real_hardware_a_real_monitor_region_and_endpoints() {
        use crate::audio::{AudioRoute, RouteKind};
        use crate::wgc::frame::RegionRect;
        use crate::wgc::target::ItemTarget;

        let tool = FFmpegTool::discover().expect("pinned FFmpeg 8 must be installed");
        let dir = tempfile::tempdir().expect("a scratch directory");
        let encoder = tool.select_h264_encoder();

        // --- audio first: both endpoint kinds, before any screen session ---
        for (tag, kind) in [
            ("mic", RouteKind::Microphone),
            ("loopback", RouteKind::SystemLoopback),
        ] {
            let route = AudioRoute::new(format!("probe-{tag}"), kind, "");
            let wav = dir.path().join(format!("{tag}.wav"));
            let request = AudioCaptureRequest::new(route, &wav, 1_000);
            match audio::capture_to_wav(&request) {
                Ok(report) => {
                    // A loopback that opened and ran but measured zero is a
                    // quiet desktop, not a fault: a 44-byte header-only WAV is
                    // what FFmpeg decodes as silence. Same rule as the `Err`
                    // arm below. A microphone that returns no samples is a real
                    // failure and must not pass.
                    let exists = std::fs::metadata(&report.path).is_ok();
                    assert!(exists, "{tag}: the WAV must exist");
                    if kind == RouteKind::SystemLoopback && report.samples == 0 {
                        assert_eq!(
                            std::fs::metadata(&report.path)
                                .map(|m| m.len())
                                .unwrap_or(0),
                            44,
                            "[real-{tag}] a silent loopback must be a bare WAV header"
                        );
                        println!("[real-{tag}] loopback opened; the desktop was silent");
                    } else {
                        assert!(
                            audio::wav_is_usable(&report.path),
                            "{tag}: the WAV must exist and carry samples"
                        );
                        assert!(report.samples > 0, "{tag}: no samples were delivered");
                    }
                    println!(
                        "[real-{tag}] {:?} delivered {} samples ({} ms) at {} Hz / {} ch -> {}",
                        report.device,
                        report.samples,
                        report.duration_ms(),
                        report.sample_hz,
                        report.channels,
                        wav.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                // A silent loopback is a quiet desktop, not a fault: the capture
                // ran and measured zero. A microphone is different, and is
                // already an error by the time it gets here.
                Err(error) if kind == RouteKind::SystemLoopback => {
                    println!("[real-{tag}] no samples: {error}");
                }
                Err(error) => {
                    panic!("no {tag} endpoint could be captured here, and the reason is named: {error}")
                }
            }
        }

        // --- then the screen: the whole monitor, then a region of it ---
        let out = dir.path().join("monitor.mp4");
        let report = run(
            &tool,
            &probe_spec(),
            &RealCaptureSpec::new(
                ScreenTarget::monitor(1),
                FrameBudget::for_duration(30, 1_500),
            ),
            &out,
            dir.path(),
            &encoder,
        )
        .expect("a real monitor capture on this host");

        assert!(report.frames_written > 0, "a capture wrote no frames");
        assert_eq!(report.info.codec, "h264");
        assert!(!report.info.has_audio, "this probe requested no audio");
        // The output is the monitor's own resolution, not the 320x240 the probe
        // profile declared: the real path never rescales.
        assert!(
            report.info.width >= 320 && report.info.height >= 240,
            "a real monitor is not smaller than the probe profile: {}x{}",
            report.info.width,
            report.info.height
        );
        assert_eq!(
            report.info.width % 2,
            0,
            "yuv420p needs even dimensions; ffprobe measured {}x{}",
            report.info.width,
            report.info.height
        );
        let oracle = tool.decode_oracle(&out).expect("run the decode oracle");
        assert!(
            oracle.ok(),
            "the captured bytes must decode: {}",
            oracle.stderr
        );
        println!(
            "[real-monitor] {}x{} {} ms | {} frames written, {} dropped, {} repeated, {:.1} fps effective, {} bytes",
            report.info.width,
            report.info.height,
            report.info.duration_ms,
            report.frames_written,
            report.frames_dropped,
            report.frames_repeated,
            report.effective_fps(),
            std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0)
        );
        // The cadence facts are printed, not asserted. A monitor nobody is
        // touching legitimately trips both, and asserting either would make
        // this hardware test flaky for a reason that is not a fault — which is
        // exactly why they are recorded rather than enforced here.
        println!(
            "[real-monitor] cadence: stale_at_ms={:?} degraded={}",
            report.stale_at_ms, report.degraded
        );

        let rect = RegionRect::new(64, 64, 320, 240).expect("a region with area");
        let region_out = dir.path().join("region.mp4");
        let region = run(
            &tool,
            &probe_spec(),
            &RealCaptureSpec::new(
                ScreenTarget::region(ItemTarget::Monitor { index: 1 }, rect),
                FrameBudget::for_duration(30, 1_000),
            ),
            &region_out,
            dir.path(),
            &encoder,
        )
        .expect("a real region capture on this host");
        assert_eq!(
            (region.info.width, region.info.height),
            (rect.width, rect.height),
            "a region capture must carry the region's own size, not the item's"
        );
        assert!(
            tool.decode_oracle(&region_out).expect("decode oracle").ok(),
            "the cropped bytes must decode"
        );
        println!(
            "[real-region] {}x{} from monitor #1 at ({},{}), {} frames, {} bytes",
            region.info.width,
            region.info.height,
            rect.x,
            rect.y,
            region.frames_written,
            std::fs::metadata(&region_out).map(|m| m.len()).unwrap_or(0)
        );

        // The guard is armed now: a later audio capture must be refused by name
        // rather than faulting the process.
        assert!(
            screen_sessions_started() >= 2,
            "both screen sessions ran, so the audio-after-screen guard is armed"
        );
        let refused = run(
            &tool,
            &probe_spec(),
            &RealCaptureSpec::new(ScreenTarget::monitor(1), FrameBudget::for_duration(30, 500))
                .with_audio(AudioRoute::new("late", RouteKind::Microphone, "")),
            &dir.path().join("late.mp4"),
            dir.path(),
            &encoder,
        );
        assert!(
            matches!(
                refused,
                Err(WgcError::CaptureSessionOrder { sessions: 2, .. })
            ),
            "an audio route after a screen session must be a named refusal, \
             not a process fault: {refused:?}"
        );
        assert!(!dir.path().join("late.mp4").exists());
    }
}
