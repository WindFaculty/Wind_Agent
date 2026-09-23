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
        let _ = now_ms;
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
    pub fn drift_ms(&self, now_ms: u64) -> i64 {
        self.tracks
            .iter()
            .map(|track| track.drift_ms(now_ms))
            .max_by_key(|drift| drift.unsigned_abs())
            .unwrap_or(0)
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
#[derive(Debug, Clone)]
pub struct AvSyncMonitor {
    tolerance_ms: i64,
    samples: Vec<AvSyncSample>,
    device_losses: Vec<String>,
}

impl AvSyncMonitor {
    /// The WP06 acceptance bound: |A/V offset| <= 80 ms.
    pub const DEFAULT_TOLERANCE_MS: i64 = 80;

    pub fn new(tolerance_ms: i64) -> Self {
        Self {
            tolerance_ms: tolerance_ms.max(0),
            samples: Vec::new(),
            device_losses: Vec::new(),
        }
    }

    pub fn with_default_tolerance() -> Self {
        Self::new(Self::DEFAULT_TOLERANCE_MS)
    }

    pub fn tolerance_ms(&self) -> i64 {
        self.tolerance_ms
    }

    pub fn samples(&self) -> &[AvSyncSample] {
        &self.samples
    }

    /// Record one video/audio timecode pair, returning the signed offset.
    pub fn observe(&mut self, at_ms: u64, video_timecode_ms: i64, audio_timecode_ms: i64) -> i64 {
        let sample = AvSyncSample {
            at_ms,
            video_timecode_ms,
            audio_timecode_ms,
        };
        let offset = sample.offset_ms();
        self.samples.push(sample);
        offset
    }

    pub fn max_abs_offset_ms(&self) -> i64 {
        self.samples
            .iter()
            .map(|sample| sample.offset_ms())
            .max_by_key(|offset| offset.unsigned_abs())
            .map(|offset| offset.abs())
            .unwrap_or(0)
    }

    pub fn latest_offset_ms(&self) -> Option<i64> {
        self.samples.last().map(AvSyncSample::offset_ms)
    }

    pub fn drifted_samples(&self) -> usize {
        self.samples
            .iter()
            .filter(|sample| sample.offset_ms().abs() > self.tolerance_ms)
            .count()
    }

    /// True when every measured pair stays within the tolerance band.
    pub fn within_tolerance(&self) -> bool {
        self.max_abs_offset_ms() <= self.tolerance_ms
    }

    /// Record a device loss. The monitor never substitutes another device; it
    /// only makes the loss explicit for the recording receipt.
    pub fn on_device_loss(&mut self, device: &str) {
        self.device_losses.push(device.to_string());
    }

    pub fn device_losses(&self) -> &[String] {
        &self.device_losses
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
}
