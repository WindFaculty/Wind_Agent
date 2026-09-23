//! Encoder probe and fallback selection (WA06.P1.T2, WA06.P2.T2).
//!
//! The capture worker never assumes a codec exists. Probes are collected on
//! the target machine; selection either satisfies the requested profile, picks
//! an explicit, bounded downgrade (reported as `degraded`), or fails with
//! [`CaptureError::EncoderUnavailable`]. There is no silent fallback.

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;
use crate::profile::QualityProfile;

/// Supported encoder codecs. The container is derived from the codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Codec {
    H264,
    H265,
    Av1,
}

impl Codec {
    pub fn as_str(self) -> &'static str {
        match self {
            Codec::H264 => "H264",
            Codec::H265 => "H265",
            Codec::Av1 => "AV1",
        }
    }

    pub fn container(self) -> &'static str {
        "fmp4"
    }
}

/// One probed encoder on the target machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncoderProbe {
    pub codec: Codec,
    pub container: String,
    pub available: bool,
    pub hardware: bool,
    pub max_width: u32,
    pub max_height: u32,
}

impl EncoderProbe {
    pub fn new(codec: Codec, hardware: bool, max_width: u32, max_height: u32) -> Self {
        Self {
            codec,
            container: codec.container().to_string(),
            available: true,
            hardware,
            max_width,
            max_height,
        }
    }

    pub fn unavailable(mut self) -> Self {
        self.available = false;
        self
    }

    fn supports(&self, profile: &QualityProfile) -> bool {
        self.available && self.max_width >= profile.width && self.max_height >= profile.height
    }

    fn max_pixels(&self) -> u64 {
        u64::from(self.max_width) * u64::from(self.max_height)
    }
}

/// The encoder the worker committed to for one recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderSelection {
    pub codec: Codec,
    pub container: String,
    pub hardware: bool,
    /// The profile actually used (may be below the requested one).
    pub effective: QualityProfile,
    pub degraded: bool,
    pub reason: Option<String>,
}

/// Select an encoder for `requested`, never going below `floor`.
///
/// Order of preference: an available probe that satisfies the requested
/// profile (hardware first), then the largest available downgrade still at or
/// above the floor, then an explicit error.
pub fn select_encoder(
    probes: &[EncoderProbe],
    requested: &QualityProfile,
    floor: &QualityProfile,
) -> Result<EncoderSelection, CaptureError> {
    requested.validate()?;

    let mut exact: Vec<&EncoderProbe> = probes.iter().filter(|p| p.supports(requested)).collect();
    exact.sort_by_key(|p| (!p.hardware, p.codec));
    if let Some(probe) = exact.first() {
        return Ok(EncoderSelection {
            codec: probe.codec,
            container: probe.container.clone(),
            hardware: probe.hardware,
            effective: requested.clone(),
            degraded: false,
            reason: None,
        });
    }

    let mut candidates: Vec<&EncoderProbe> = probes
        .iter()
        .filter(|p| p.available)
        .filter(|p| p.max_pixels() >= floor.pixels())
        .collect();
    candidates.sort_by_key(|p| std::cmp::Reverse(p.max_pixels()));
    if let Some(probe) = candidates.first() {
        let mut effective = requested.clone();
        effective.width = probe.max_width.min(requested.width);
        effective.height = probe.max_height.min(requested.height);
        return Ok(EncoderSelection {
            codec: probe.codec,
            container: probe.container.clone(),
            hardware: probe.hardware,
            degraded: true,
            effective,
            reason: Some(format!(
                "requested {}x{} exceeds encoder {}x{}; downgraded",
                requested.width, requested.height, probe.max_width, probe.max_height
            )),
        });
    }

    Err(CaptureError::EncoderUnavailable {
        profile: requested.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_hardware_encoder_wins() {
        let probes = vec![
            EncoderProbe::new(Codec::H264, false, 1920, 1080),
            EncoderProbe::new(Codec::H265, true, 3840, 2160),
        ];
        let selection = select_encoder(
            &probes,
            &QualityProfile::balanced(),
            &QualityProfile::efficient(),
        )
        .unwrap();
        assert_eq!(selection.codec, Codec::H265);
        assert!(selection.hardware);
        assert!(!selection.degraded);
    }

    #[test]
    fn a_bounded_downgrade_is_reported() {
        let probes = vec![EncoderProbe::new(Codec::H264, true, 1280, 720)];
        let selection = select_encoder(
            &probes,
            &QualityProfile::balanced(),
            &QualityProfile::efficient(),
        )
        .unwrap();
        assert!(selection.degraded);
        assert_eq!(selection.effective.width, 1280);
        assert!(selection.reason.is_some());
    }

    #[test]
    fn an_unavailable_or_too_small_encoder_fails_explicitly() {
        let probes = vec![EncoderProbe::new(Codec::H264, true, 1280, 720).unavailable()];
        assert!(matches!(
            select_encoder(
                &probes,
                &QualityProfile::balanced(),
                &QualityProfile::efficient()
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));

        let tiny = vec![EncoderProbe::new(Codec::H264, true, 320, 240)];
        assert!(matches!(
            select_encoder(
                &tiny,
                &QualityProfile::balanced(),
                &QualityProfile::efficient()
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));
    }
}
