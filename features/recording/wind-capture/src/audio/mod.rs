//! Audio routes, monotonic sync and drift tracking (WA06.P2.T3).
//!
//! Each route is captured under its own grant. A lost device is an explicit
//! error: the pipeline never silently switches to another microphone or to
//! system loopback. Switching is a separate, granted control call.

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RouteKind {
    Microphone,
    SystemLoopback,
}

/// One audio source. `device` is stable identity, not an index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioRoute {
    pub route_id: String,
    pub kind: RouteKind,
    pub device: String,
}

impl AudioRoute {
    pub fn new(route_id: impl Into<String>, kind: RouteKind, device: impl Into<String>) -> Self {
        Self {
            route_id: route_id.into(),
            kind,
            device: device.into(),
        }
    }

    /// The grant resource this route requires.
    pub fn resource(&self) -> String {
        format!("audio:{}", self.device)
    }
}

/// One audio track with a monotonic sample clock and drift measurement.
#[derive(Debug, Clone)]
pub struct AudioTrack {
    route: AudioRoute,
    sample_hz: u32,
    channels: u16,
    started_at_ms: u64,
    samples_ingested: u64,
    /// The recording clock at the last real sample count. `None` until
    /// something actually reported one.
    last_ingest_ms: Option<u64>,
    device_lost: bool,
}

impl AudioTrack {
    pub fn new(route: AudioRoute, sample_hz: u32, channels: u16, started_at_ms: u64) -> Self {
        Self {
            route,
            sample_hz: sample_hz.max(1),
            channels,
            started_at_ms,
            samples_ingested: 0,
            last_ingest_ms: None,
            device_lost: false,
        }
    }

    pub fn route(&self) -> &AudioRoute {
        &self.route
    }

    pub fn samples_ingested(&self) -> u64 {
        self.samples_ingested
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn device_lost(&self) -> bool {
        self.device_lost
    }

    /// Ingest `samples` measured at `now_ms` on the recording clock.
    pub fn ingest(&mut self, samples: u64, now_ms: u64) -> Result<(), CaptureError> {
        if self.device_lost {
            return Err(CaptureError::DeviceLost {
                device: self.route.device.clone(),
            });
        }
        self.samples_ingested += samples;
        self.last_ingest_ms = Some(now_ms);
        Ok(())
    }

    /// Signed drift in ms between the samples produced and the elapsed
    /// monotonic timeline. Positive means the device is ahead.
    pub fn drift_ms(&self, now_ms: u64) -> i64 {
        let elapsed = now_ms.saturating_sub(self.started_at_ms);
        let expected = (u128::from(self.sample_hz) * u128::from(elapsed)) / 1_000;
        let expected = expected.min(u128::from(u64::MAX)) as u64;
        let drift_samples = self.samples_ingested as i128 - expected as i128;
        ((drift_samples * 1_000) / self.sample_hz as i128) as i64
    }

    /// The drift **as measured**, or `None` when no sample count has ever been
    /// reported.
    ///
    /// `drift_ms(now)` asks a question about a clock. Asked of a track nobody
    /// ever fed, it answers `-(elapsed)` — a number derived from no
    /// measurement at all, which is why every production run failed the
    /// 200 ms acceptance bound. Asked later than the last measurement it
    /// extrapolates a device that stopped delivering. This is the honest
    /// reading: the drift at the instant the count arrived, or nothing.
    pub fn measured_drift_ms(&self) -> Option<i64> {
        self.last_ingest_ms.map(|at| self.drift_ms(at))
    }

    /// A lost device is terminal until a granted switch. Never auto-switches.
    pub fn on_device_lost(&mut self, device: &str) {
        if self.route.device == device {
            self.device_lost = true;
        }
    }
}

/// All audio tracks for one recording.
#[derive(Debug, Clone)]
pub struct AudioPipeline {
    tracks: Vec<AudioTrack>,
}

impl AudioPipeline {
    pub fn new(tracks: Vec<AudioTrack>) -> Self {
        Self { tracks }
    }

    pub fn tracks(&self) -> &[AudioTrack] {
        &self.tracks
    }

    pub fn routes(&self) -> Vec<&AudioRoute> {
        self.tracks.iter().map(AudioTrack::route).collect()
    }

    /// The largest absolute drift across tracks at `now_ms`.
    ///
    /// Extrapolates the recording clock, so it is only meaningful for a caller
    /// that feeds [`AudioPipeline::ingest`]. Prefer
    /// [`AudioPipeline::measured_drift_ms`], which reports what was measured.
    pub fn drift_ms(&self, now_ms: u64) -> i64 {
        self.tracks
            .iter()
            .map(|track| track.drift_ms(now_ms))
            .max_by_key(|drift| drift.unsigned_abs())
            .unwrap_or(0)
    }

    /// The largest absolute **measured** drift across tracks, or `None` when no
    /// track has reported a sample count. `None` is undefined, not zero: a
    /// `0` here would read as "in sync" for a recording that captured no audio
    /// at all.
    pub fn measured_drift_ms(&self) -> Option<i64> {
        self.tracks
            .iter()
            .filter_map(AudioTrack::measured_drift_ms)
            .max_by_key(|drift| drift.unsigned_abs())
    }

    pub fn ingest(
        &mut self,
        route_id: &str,
        samples: u64,
        now_ms: u64,
    ) -> Result<(), CaptureError> {
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.route.route_id == route_id)
            .ok_or_else(|| {
                CaptureError::InvalidRequest(format!("unknown audio route {route_id:?}"))
            })?;
        track.ingest(samples, now_ms)
    }

    /// Mark a device lost. Every track on that device becomes unusable; no
    /// other route is selected in its place.
    pub fn on_device_lost(&mut self, device: &str) -> Result<(), CaptureError> {
        let mut lost = false;
        for track in &mut self.tracks {
            if track.route.device == device {
                track.on_device_lost(device);
                lost = true;
            }
        }
        if lost {
            Err(CaptureError::DeviceLost {
                device: device.to_string(),
            })
        } else {
            Ok(())
        }
    }

    /// Explicitly replace a route. Only allowed when the caller already holds
    /// the grant for the replacement (`granted`).
    pub fn switch_route(
        &mut self,
        route_id: &str,
        replacement: AudioRoute,
        sample_hz: u32,
        channels: u16,
        granted: bool,
        now_ms: u64,
    ) -> Result<(), CaptureError> {
        if !granted {
            return Err(CaptureError::Ungranted {
                resource: replacement.resource(),
            });
        }
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.route.route_id == route_id)
            .ok_or_else(|| {
                CaptureError::InvalidRequest(format!("unknown audio route {route_id:?}"))
            })?;
        *track = AudioTrack::new(replacement, sample_hz, channels, now_ms);
        Ok(())
    }
}

/// One audio/video timecode pairing on the shared monotonic recording clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvSyncSample {
    pub at_ms: u64,
    pub video_timecode_ms: i64,
    pub audio_timecode_ms: i64,
}

impl AvSyncSample {
    /// Signed A/V offset; positive means audio is ahead of video.
    pub fn offset_ms(&self) -> i64 {
        self.audio_timecode_ms - self.video_timecode_ms
    }
}

/// Measures the A/V offset against the shared monotonic clock and records
/// device loss. A lost route is never silently replaced; the monitor only
/// reports the drift it actually measured.
///
/// Every field here is bounded. Both lists were unbounded and both had no
/// caller, which is the only reason that was safe: `observe` runs once per
/// frame, so an uncapped list is a recording's own length in the heap.
#[derive(Debug, Clone)]
pub struct AvSyncMonitor {
    tolerance_ms: i64,
    /// The **most recent** [`Self::MAX_SAMPLES`] pairings, kept for inspection.
    /// A window, never the run: a reader that needs every pairing reads the
    /// aggregates, which truncation cannot change.
    samples: Vec<AvSyncSample>,
    /// Pairings observed and no longer retained, so a reader of
    /// [`Self::samples`] can tell the list is not the whole run.
    dropped_samples: u64,
    /// Aggregates over *every* pairing this monitor saw. Kept separately from
    /// the window on purpose: a verdict computed from the window would shrink
    /// with it, and `within_tolerance` would start passing by forgetting the
    /// drift that made it fail.
    max_abs_offset: i64,
    drifted: u64,
    /// Distinct devices reported lost. A set, not an event log — the same
    /// device twice is one fact, and a caller summing this list for a count
    /// would be counting a device's paranoia.
    device_losses: Vec<String>,
    /// Devices dropped for want of room. See [`Self::MAX_DEVICE_LOSSES`].
    dropped_device_losses: u64,
}

impl AvSyncMonitor {
    /// The WP06 acceptance bound: |A/V offset| <= 80 ms.
    pub const DEFAULT_TOLERANCE_MS: i64 = 80;

    /// Pairings kept for inspection. Sized against the capture this crate
    /// actually runs: `MediaSpec::hd1080p60` is 60 fps and a segment is 5 s
    /// (`worker::recording::DEFAULT_SEGMENT_MS`), so one segment is 300
    /// pairings. 1024 holds that segment with room for the previous boundary,
    /// and costs a flat ~24 KiB for a recording of any length.
    pub const MAX_SAMPLES: usize = 1_024;

    /// Distinct lost devices kept. A recording declares its audio routes
    /// itself, so this is bounded by hardware in any real system; the cap
    /// exists so a caller feeding it a stream cannot grow it without end.
    pub const MAX_DEVICE_LOSSES: usize = 64;

    pub fn new(tolerance_ms: i64) -> Self {
        Self {
            tolerance_ms: tolerance_ms.max(0),
            samples: Vec::new(),
            dropped_samples: 0,
            max_abs_offset: 0,
            drifted: 0,
            device_losses: Vec::new(),
            dropped_device_losses: 0,
        }
    }

    pub fn with_default_tolerance() -> Self {
        Self::new(Self::DEFAULT_TOLERANCE_MS)
    }

    pub fn tolerance_ms(&self) -> i64 {
        self.tolerance_ms
    }

    /// The retained window, **not** every pairing. A non-zero
    /// [`Self::dropped_samples`] means the older pairings are gone; the
    /// aggregates below are unaffected by that.
    pub fn samples(&self) -> &[AvSyncSample] {
        &self.samples
    }

    /// Pairings observed and no longer retained by the window.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped_samples
    }

    /// The most recent pairing's offset. This is never `None` while the window
    /// is non-empty, because the window always keeps the newest.
    pub fn latest_offset_ms(&self) -> Option<i64> {
        self.samples.last().map(AvSyncSample::offset_ms)
    }

    /// The largest absolute offset over **every** pairing observed, so a
    /// truncated window cannot make a past drift disappear from the verdict.
    pub fn max_abs_offset_ms(&self) -> i64 {
        self.max_abs_offset
    }

    /// Pairings outside the tolerance band, over every pairing observed.
    pub fn drifted_samples(&self) -> usize {
        usize::try_from(self.drifted).unwrap_or(usize::MAX)
    }

    /// True when every measured pair stayed within the tolerance band.
    pub fn within_tolerance(&self) -> bool {
        self.max_abs_offset_ms() <= self.tolerance_ms
    }

    /// Record one video/audio timecode pair, returning the signed offset.
    pub fn observe(&mut self, at_ms: u64, video_timecode_ms: i64, audio_timecode_ms: i64) -> i64 {
        let sample = AvSyncSample {
            at_ms,
            video_timecode_ms,
            audio_timecode_ms,
        };
        let offset = sample.offset_ms();
        let magnitude = offset.unsigned_abs();
        self.max_abs_offset = self
            .max_abs_offset
            .max(i64::try_from(magnitude).unwrap_or(i64::MAX));
        if magnitude > u64::try_from(self.tolerance_ms).unwrap_or(0) {
            self.drifted = self.drifted.saturating_add(1);
        }
        // The window keeps the newest, so `latest_offset_ms` stays current.
        // ponytail: `remove(0)` shifts the window, so a push at capacity is
        // O(MAX_SAMPLES). 24 KiB of memmove per observation on a telemetry
        // list is not the thing to profile; a ring index if it ever is.
        if self.samples.len() >= Self::MAX_SAMPLES {
            self.samples.remove(0);
            self.dropped_samples = self.dropped_samples.saturating_add(1);
        }
        self.samples.push(sample);
        offset
    }

    /// Record a device loss. The monitor never substitutes another device; it
    /// only makes the loss explicit for the recording receipt. A device already
    /// in the set is not listed twice.
    pub fn on_device_loss(&mut self, device: &str) {
        if self
            .device_losses
            .iter()
            .any(|lost| lost.as_str() == device)
        {
            return;
        }
        if self.device_losses.len() >= Self::MAX_DEVICE_LOSSES {
            self.dropped_device_losses = self.dropped_device_losses.saturating_add(1);
            return;
        }
        self.device_losses.push(device.to_string());
    }

    /// The distinct devices reported lost. See [`Self::dropped_device_losses`]
    /// for whether this is the whole set.
    pub fn device_losses(&self) -> &[String] {
        &self.device_losses
    }

    /// Distinct devices dropped for want of room in the set.
    pub fn dropped_device_losses(&self) -> u64 {
        self.dropped_device_losses
    }

    pub fn device_lost(&self) -> bool {
        !self.device_losses.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mic() -> AudioRoute {
        AudioRoute::new("mic-1", RouteKind::Microphone, "rode-usb")
    }

    #[test]
    fn av_offset_is_measured_against_the_declared_tolerance() {
        let mut monitor = AvSyncMonitor::with_default_tolerance();
        assert_eq!(monitor.observe(0, 1_000, 1_000), 0);
        assert_eq!(monitor.observe(100, 1_100, 1_140), 40);
        assert!(monitor.within_tolerance());
        assert_eq!(monitor.max_abs_offset_ms(), 40);

        // Audio falls 120 ms behind video: out of the 80 ms band.
        assert_eq!(monitor.observe(200, 1_200, 1_080), -120);
        assert!(!monitor.within_tolerance());
        assert_eq!(monitor.drifted_samples(), 1);
        assert_eq!(monitor.latest_offset_ms(), Some(-120));
    }

    #[test]
    fn a_device_loss_is_explicit_and_never_swaps_the_route() {
        let mut monitor = AvSyncMonitor::with_default_tolerance();
        assert!(!monitor.device_lost());
        monitor.on_device_loss("rode-usb");
        assert!(monitor.device_lost());
        assert_eq!(monitor.device_losses(), &["rode-usb".to_string()]);
    }

    #[test]
    fn drift_is_signed_and_measured_against_the_monotonic_clock() {
        let mut track = AudioTrack::new(mic(), 48_000, 1, 1_000);
        track.ingest(48_000, 2_000).unwrap();
        assert_eq!(track.drift_ms(2_000), 0);
        // The device produced only half a second of samples over one second.
        track.ingest(24_000, 3_000).unwrap();
        assert_eq!(track.drift_ms(3_000), -500);
    }

    /// The defect, restated as the number a caller used to be handed. With no
    /// sample count ever reported, `drift_ms(now)` answered `-(elapsed)` — a
    /// constant derived from no measurement, which failed the acceptance bound
    /// on every production run. The measured reading is undefined instead.
    #[test]
    fn an_unmeasured_track_has_no_drift_rather_than_a_constant_negative() {
        let track = AudioTrack::new(mic(), 48_000, 1, 1_000);
        assert_eq!(
            track.measured_drift_ms(),
            None,
            "nothing was measured, so there is no drift to report"
        );
        // The old answer, kept visible because it is what used to ship.
        assert_eq!(track.drift_ms(11_000), -10_000);

        let mut pipeline = AudioPipeline::new(vec![AudioTrack::new(mic(), 48_000, 1, 1_000)]);
        assert_eq!(pipeline.measured_drift_ms(), None);
        assert_eq!(pipeline.drift_ms(11_000), -10_000);

        // Once a real count arrives, the measurement is the drift *at that
        // instant* — not a value that keeps growing as the caller asks later.
        pipeline.ingest("mic-1", 48_000, 2_000).unwrap();
        assert_eq!(pipeline.measured_drift_ms(), Some(0));
        assert_eq!(
            pipeline.drift_ms(9_000),
            -7_000,
            "the extrapolated reading still walks away from the measurement"
        );
        assert_eq!(pipeline.measured_drift_ms(), Some(0));
    }

    #[test]
    fn a_lost_device_is_terminal_and_never_auto_switches() {
        let mut pipeline = AudioPipeline::new(vec![AudioTrack::new(mic(), 48_000, 1, 0)]);
        assert!(matches!(
            pipeline.on_device_lost("rode-usb"),
            Err(CaptureError::DeviceLost { .. })
        ));
        assert!(pipeline.tracks()[0].device_lost());
        assert_eq!(pipeline.routes()[0].device, "rode-usb");
        // An ungranted switch is refused; the route stays the same.
        let replacement = AudioRoute::new("mic-2", RouteKind::SystemLoopback, "loopback");
        assert!(matches!(
            pipeline.switch_route("mic-1", replacement.clone(), 48_000, 2, false, 10),
            Err(CaptureError::Ungranted { .. })
        ));
        assert_eq!(pipeline.routes()[0].device, "rode-usb");
        assert!(pipeline
            .switch_route("mic-1", replacement, 48_000, 2, true, 10)
            .is_ok());
    }

    /// The window is a window: a reader must be able to tell it is incomplete,
    /// and overwriting the oldest pairings must never let a past drift stop
    /// deciding the verdict.
    #[test]
    fn the_sample_window_is_bounded_and_names_what_it_dropped() {
        let mut monitor = AvSyncMonitor::with_default_tolerance();
        // The only drift is the very first pair, which the window will drop.
        assert_eq!(monitor.observe(0, 0, -500), -500);
        assert!(!monitor.within_tolerance());
        let tail = u64::try_from(AvSyncMonitor::MAX_SAMPLES).expect("a usize is a u64");
        for index in 1..=tail {
            let at = i64::try_from(index).expect("a small index fits");
            assert_eq!(monitor.observe(index, at, at), 0);
        }

        assert_eq!(monitor.samples().len(), AvSyncMonitor::MAX_SAMPLES);
        assert_eq!(
            monitor.dropped_samples(),
            1,
            "a reader can tell the list is not the whole run"
        );
        assert_eq!(
            monitor.samples().first().map(|sample| sample.at_ms),
            Some(1),
            "the oldest surviving pair is the second one"
        );
        assert_eq!(
            monitor.latest_offset_ms(),
            Some(0),
            "the window keeps the newest, so this never goes stale"
        );

        // The dropped drift still decides the verdict. Truncating the window
        // must never turn a failing run green.
        assert!(!monitor.within_tolerance());
        assert_eq!(monitor.max_abs_offset_ms(), 500);
        assert_eq!(monitor.drifted_samples(), 1);
    }

    /// The loss list is a set of devices, not a log: the same device reported
    /// ten times is one fact, and a stream of distinct names cannot grow the
    /// set without bound.
    #[test]
    fn a_repeated_device_loss_is_one_fact_and_the_set_is_bounded() {
        let mut monitor = AvSyncMonitor::with_default_tolerance();
        for _ in 0..10 {
            monitor.on_device_loss("rode-usb");
        }
        assert_eq!(monitor.device_losses(), &["rode-usb".to_string()]);
        assert_eq!(
            monitor.dropped_device_losses(),
            0,
            "a duplicate is not a drop"
        );
        assert!(monitor.device_lost());

        // Fill the set to its cap: `rode-usb` plus `MAX_DEVICE_LOSSES - 1`.
        let fill = u64::try_from(AvSyncMonitor::MAX_DEVICE_LOSSES).expect("fits") - 1;
        for index in 0..fill {
            monitor.on_device_loss(&format!("device-{index}"));
        }
        assert_eq!(
            monitor.device_losses().len(),
            AvSyncMonitor::MAX_DEVICE_LOSSES
        );
        monitor.on_device_loss("one-past-the-cap");
        assert_eq!(
            monitor.device_losses().len(),
            AvSyncMonitor::MAX_DEVICE_LOSSES
        );
        assert_eq!(
            monitor.dropped_device_losses(),
            1,
            "the device past the cap is named, not silently swallowed"
        );
    }
}
