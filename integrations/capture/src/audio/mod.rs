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
            .ok_or_else(|| CaptureError::InvalidRequest(format!("unknown audio route {route_id:?}")))?;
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
            .ok_or_else(|| CaptureError::InvalidRequest(format!("unknown audio route {route_id:?}")))?;
        *track = AudioTrack::new(replacement, sample_hz, channels, now_ms);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mic() -> AudioRoute {
        AudioRoute::new("mic-1", RouteKind::Microphone, "rode-usb")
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
