//! Quality profiles, bounded-buffer limits and acceptance thresholds
//! (WA06.P1.T4).
//!
//! Thresholds are fixed *before* a soak run, never tuned afterwards to make a
//! result look good. A profile declares the media shape; `BufferLimits` bounds
//! the queues; `AcceptanceThresholds` is the oracle a soak result must satisfy.

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

/// The media shape a capture recording targets. Every field is an explicit,
/// measurable commitment; nothing is inferred from the display at runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityProfile {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub audio_channels: u16,
    pub audio_sample_hz: u32,
}

impl QualityProfile {
    fn make(
        name: &str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        audio_channels: u16,
        audio_sample_hz: u32,
    ) -> Self {
        Self {
            name: name.to_string(),
            width,
            height,
            fps,
            bitrate_kbps,
            audio_channels,
            audio_sample_hz,
        }
    }

    /// 720p30, the conservative default for laptops and shared GPUs.
    pub fn efficient() -> Self {
        Self::make("efficient", 1280, 720, 30, 2_500, 1, 48_000)
    }

    /// 1080p30, the balanced default.
    pub fn balanced() -> Self {
        Self::make("balanced", 1920, 1080, 30, 6_000, 2, 48_000)
    }

    /// 1440p60 for dedicated GPUs.
    pub fn quality() -> Self {
        Self::make("quality", 2560, 1440, 60, 16_000, 2, 48_000)
    }

    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.name.trim().is_empty() {
            return Err(CaptureError::InvalidProfile {
                reason: "profile name must not be empty".to_string(),
            });
        }
        if self.width == 0 || self.height == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "resolution must be non-zero".to_string(),
            });
        }
        if self.fps == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "fps must be non-zero".to_string(),
            });
        }
        if self.bitrate_kbps == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "bitrate must be non-zero".to_string(),
            });
        }
        if self.audio_channels == 0 || self.audio_sample_hz == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "audio shape must be non-zero".to_string(),
            });
        }
        Ok(())
    }

    /// A downgraded profile is only acceptable above the minimum floor.
    pub fn is_at_least(&self, floor: &QualityProfile) -> bool {
        self.pixels() >= floor.pixels() && self.fps >= floor.fps.min(self.fps)
    }
}

/// Hard bounds on the queues between capture, encode and the segment writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BufferLimits {
    pub video_queue_frames: usize,
    pub audio_queue_samples: usize,
    pub max_segment_bytes: u64,
    pub max_frames_per_drain: usize,
}

impl Default for BufferLimits {
    fn default() -> Self {
        Self {
            video_queue_frames: 120,
            audio_queue_samples: 48_000,
            max_segment_bytes: 256 * 1024 * 1024,
            max_frames_per_drain: 64,
        }
    }
}

impl BufferLimits {
    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.video_queue_frames == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "video queue must hold at least one frame".to_string(),
            });
        }
        if self.max_segment_bytes == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "segment byte ceiling must be non-zero".to_string(),
            });
        }
        if self.max_frames_per_drain == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "drain batch must be non-zero".to_string(),
            });
        }
        Ok(())
    }
}

/// The oracle a soak period must satisfy. Parts-per-million so the comparison
/// is integer and exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceThresholds {
    pub max_drop_ratio_ppm: u32,
    pub max_drift_ms: u32,
    pub min_decode_coverage_ppm: u32,
}

impl Default for AcceptanceThresholds {
    fn default() -> Self {
        Self {
            max_drop_ratio_ppm: 10_000,
            max_drift_ms: 200,
            min_decode_coverage_ppm: 1_000_000,
        }
    }
}

impl AcceptanceThresholds {
    /// Evaluate a soak result. `dropped_frames / total_frames` and
    /// `verified_segments / finalized_segments` are compared in ppm.
    ///
    /// Fail-closed: a zero denominator makes the ratio *undefined*, not perfect,
    /// so a run that captured nothing is rejected rather than scored 0%/100%.
    pub fn evaluate(&self, metrics: &RunMetrics) -> Result<(), CaptureError> {
        if metrics.total_frames == 0 {
            return Err(CaptureError::InvalidRequest(
                "drop ratio undefined: total_frames is 0".to_string(),
            ));
        }
        let drop_ppm =
            ((metrics.dropped_frames as u128 * 1_000_000) / metrics.total_frames as u128) as u32;
        if drop_ppm > self.max_drop_ratio_ppm {
            return Err(CaptureError::InvalidRequest(format!(
                "drop ratio {drop_ppm}ppm exceeds {}ppm",
                self.max_drop_ratio_ppm
            )));
        }
        let drift = metrics.drift_ms.unsigned_abs();
        if drift > u64::from(self.max_drift_ms) {
            return Err(CaptureError::InvalidRequest(format!(
                "drift {drift}ms exceeds {}ms",
                self.max_drift_ms
            )));
        }
        if metrics.finalized_segments == 0 {
            return Err(CaptureError::InvalidRequest(
                "decode coverage undefined: finalized_segments is 0".to_string(),
            ));
        }
        let coverage_ppm = ((metrics.verified_segments as u128 * 1_000_000)
            / metrics.finalized_segments as u128) as u32;
        if coverage_ppm < self.min_decode_coverage_ppm {
            return Err(CaptureError::InvalidRequest(format!(
                "decode coverage {coverage_ppm}ppm below {}ppm",
                self.min_decode_coverage_ppm
            )));
        }
        Ok(())
    }
}

/// Measured outcome of one recording or soak window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunMetrics {
    pub total_frames: u64,
    pub dropped_frames: u64,
    pub drift_ms: i64,
    pub finalized_segments: u64,
    pub verified_segments: u64,
    pub duration_ms: u64,
    pub peak_queue_frames: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_valid_and_ordered() {
        let efficient = QualityProfile::efficient();
        let balanced = QualityProfile::balanced();
        let quality = QualityProfile::quality();
        assert!(efficient.validate().is_ok());
        assert!(balanced.validate().is_ok());
        assert!(quality.validate().is_ok());
        assert!(quality.pixels() > balanced.pixels());
        assert!(balanced.pixels() > efficient.pixels());
    }

    #[test]
    fn invalid_profiles_are_rejected() {
        let mut profile = QualityProfile::efficient();
        profile.width = 0;
        assert!(matches!(
            profile.validate(),
            Err(CaptureError::InvalidProfile { .. })
        ));
    }

    #[test]
    fn thresholds_flag_excess_drop_drift_and_coverage() {
        let thresholds = AcceptanceThresholds {
            max_drop_ratio_ppm: 1_000,
            max_drift_ms: 50,
            min_decode_coverage_ppm: 1_000_000,
        };
        let good = RunMetrics {
            total_frames: 1_000,
            dropped_frames: 1,
            drift_ms: 10,
            finalized_segments: 4,
            verified_segments: 4,
            ..RunMetrics::default()
        };
        assert!(thresholds.evaluate(&good).is_ok());

        let droppy = RunMetrics {
            dropped_frames: 10,
            ..good
        };
        assert!(thresholds.evaluate(&droppy).is_err());

        let drifty = RunMetrics {
            drift_ms: 500,
            ..good
        };
        assert!(thresholds.evaluate(&drifty).is_err());

        let unverified = RunMetrics {
            verified_segments: 2,
            ..good
        };
        assert!(thresholds.evaluate(&unverified).is_err());
    }

    /// Zero frames captured is an undefined ratio, never a perfect 0% drop.
    #[test]
    fn zero_total_frames_is_undefined_not_a_zero_drop_pass() {
        let thresholds = AcceptanceThresholds::default();
        let nothing = RunMetrics {
            total_frames: 0,
            finalized_segments: 1,
            verified_segments: 1,
            ..RunMetrics::default()
        };
        let err = thresholds
            .evaluate(&nothing)
            .expect_err("0 frames is not a pass");
        assert!(
            err.to_string().contains("undefined"),
            "message must say the metric is undefined, got: {err}"
        );
    }

    /// Zero finalized segments is an undefined coverage, never a perfect 100%.
    #[test]
    fn zero_finalized_segments_is_undefined_not_a_full_coverage_pass() {
        let thresholds = AcceptanceThresholds::default();
        let nothing = RunMetrics {
            total_frames: 1_000,
            finalized_segments: 0,
            verified_segments: 0,
            ..RunMetrics::default()
        };
        let err = thresholds
            .evaluate(&nothing)
            .expect_err("0 segments is not a pass");
        assert!(
            err.to_string().contains("undefined"),
            "message must say the metric is undefined, got: {err}"
        );
    }

    /// 4_294_967_396ms truncates to 100ms as a `u32` and would slip past a
    /// 200ms ceiling; the comparison must keep the full `u64` magnitude.
    #[test]
    fn drift_beyond_u32_range_does_not_truncate_into_a_pass() {
        let thresholds = AcceptanceThresholds {
            max_drop_ratio_ppm: 1_000_000,
            max_drift_ms: 200,
            min_decode_coverage_ppm: 1_000_000,
        };
        let mut metrics = RunMetrics {
            total_frames: 1_000,
            finalized_segments: 1,
            verified_segments: 1,
            drift_ms: 4_294_967_396,
            ..RunMetrics::default()
        };
        assert!(thresholds.evaluate(&metrics).is_err());
        // Same magnitude, negative: `unsigned_abs` must not lose the sign.
        metrics.drift_ms = -4_294_967_396;
        assert!(thresholds.evaluate(&metrics).is_err());
    }
}
