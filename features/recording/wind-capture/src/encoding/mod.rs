//! Encoder probe and fallback selection (WA06.P1.T2, WA06.P2.T2).
//!
//! The capture worker never assumes a codec exists. Probes are collected on
//! the target machine; selection either satisfies the requested profile, picks
//! an explicit, bounded downgrade (reported as `degraded`), or fails with
//! [`CaptureError::EncoderUnavailable`]. There is no silent fallback.
//!
//! ## Why the FFmpeg selector is not this one
//!
//! [`FFmpegTool::h264_encoder`](crate::media::FFmpegTool::h264_encoder)
//! answers the same question — which H.264 encoder can this machine actually
//! run — and deliberately stays a separate function rather than building
//! [`EncoderProbe`]s and delegating here. Two reasons, both about what each
//! side is:
//!
//! * This is a *pure* function over a capability list the caller already holds.
//!   The FFmpeg side has to **acquire** that list by spawning a process, parsing
//!   `ffmpeg -encoders` and probing hardware — turning this pure function
//!   impure and making it untestable without the pinned FFmpeg installed.
//! * [`EncoderProbe`] describes a resolution envelope and cannot carry the
//!   command-line encoder *name*: `h264_nvenc` and `libx264` are the same
//!   `Codec::H264`. Adding a `name` field to a `deny_unknown_fields` type also
//!   means touching every producer — `fixture::probes` and
//!   `wind-capture-plugin::encoder_probes` — which is a wider diff than the
//!   defect it would fix.
//!
//! What is shared is the *character*: neither guesses, both name the reason for
//! a downgrade, and both return [`CaptureError::EncoderUnavailable`] rather
//! than an encoder neither verified.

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

/// A probe that declares no frame-rate ceiling, because it was never asked how
/// fast the encoder can go. [`EncoderProbe::new`] sets this so a caller that has
/// not measured a rate keeps the resolution-only behaviour it had before the
/// field existed — but it is a *claim*, not a measurement, and a probe built
/// from a real machine should set [`EncoderProbe::with_max_fps`].
pub const FPS_UNBOUNDED: u32 = u32::MAX;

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
    /// The highest frame rate this encoder was measured to accept, or
    /// [`FPS_UNBOUNDED`] when it was not measured.
    pub max_fps: u32,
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
            max_fps: FPS_UNBOUNDED,
        }
    }

    /// Declare the measured frame-rate ceiling, so a downgrade cannot silently
    /// keep a rate this encoder was measured not to deliver.
    pub fn with_max_fps(mut self, max_fps: u32) -> Self {
        self.max_fps = max_fps;
        self
    }

    pub fn unavailable(mut self) -> Self {
        self.available = false;
        self
    }

    /// True when this probe meets `profile` exactly.
    ///
    /// The frame rate is part of the shape, not a detail: a probe that meets
    /// the resolution but declares a lower rate has not satisfied the request,
    /// and calling that an exact match is how a downgrade kept the requested fps
    /// while reporting `degraded: false`.
    fn supports(&self, profile: &QualityProfile) -> bool {
        self.available
            && self.max_width >= profile.width
            && self.max_height >= profile.height
            && self.max_fps >= profile.fps
    }

    fn max_pixels(&self) -> u64 {
        u64::from(self.max_width) * u64::from(self.max_height)
    }

    /// The largest shape this probe can deliver that is still within
    /// `requested`. Clamped per dimension, so the result is a real downscale
    /// rather than an aspect-ratio guess.
    fn downgrade(&self, requested: &QualityProfile) -> QualityProfile {
        let mut effective = requested.clone();
        effective.width = self.max_width.min(requested.width);
        effective.height = self.max_height.min(requested.height);
        effective.fps = self.max_fps.min(requested.fps);
        effective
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

/// True when `effective` meets `floor` in every dimension.
///
/// `QualityProfile::is_at_least` is deliberately not reused here: its frame-rate
/// clause is `self.fps >= floor.fps.min(self.fps)`, which holds for *any* fps
/// and so cannot detect an fps shortfall. The floor is a promise about what is
/// delivered, so each dimension is compared on its own.
fn clears_floor(effective: &QualityProfile, floor: &QualityProfile) -> bool {
    effective.width >= floor.width && effective.height >= floor.height && effective.fps >= floor.fps
}

/// Select an encoder for `requested`, never going below `floor`.
///
/// Order of preference: an available probe that satisfies the requested
/// profile (hardware first), then the largest available downgrade whose
/// *delivered* shape still clears the floor, then an explicit error.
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

    // The floor is checked against the shape the probe would actually deliver,
    // not against the probe's own pixel count. A 3840x1000 probe has more
    // pixels than a 2560x1440 floor, yet clamping it into a 1920x1080 request
    // yields 1920x1000 — below the floor in both dimensions. Filtering on the
    // probe alone admitted that and called it a downgrade. The floor is also a
    // claim about the request: a request already under the floor can never be
    // satisfied, and saying so beats handing back a selection that ignores it.
    let mut candidates: Vec<(&EncoderProbe, QualityProfile)> = probes
        .iter()
        .filter(|p| p.available)
        .filter_map(|p| {
            let effective = p.downgrade(requested);
            clears_floor(&effective, floor).then_some((p, effective))
        })
        .collect();
    candidates.sort_by_key(|(p, _)| std::cmp::Reverse(p.max_pixels()));
    if let Some((probe, effective)) = candidates.first() {
        return Ok(EncoderSelection {
            codec: probe.codec,
            container: probe.container.clone(),
            hardware: probe.hardware,
            degraded: true,
            effective: effective.clone(),
            reason: Some(format!(
                "requested {}x{}@{} exceeds encoder {}x{}@{}; downgraded to {}x{}@{}",
                requested.width,
                requested.height,
                requested.fps,
                probe.max_width,
                probe.max_height,
                probe.max_fps,
                effective.width,
                effective.height,
                effective.fps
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

    /// A probe can hold more pixels than the floor and still deliver fewer. The
    /// old filter compared `probe.max_pixels()` against `floor.pixels()`, so
    /// 3840x1000 cleared a 2560x1440 floor on paper; clamping it into a
    /// 1920x1080 request yields 1920x1000, below the floor in *both*
    /// dimensions. The floor is checked on the delivered shape, so it is
    /// rejected.
    #[test]
    fn a_downgrade_that_would_land_below_the_floor_is_rejected() {
        let probes = vec![EncoderProbe::new(Codec::H264, true, 3840, 1000)];
        assert!(
            probes[0].max_pixels() >= QualityProfile::quality().pixels(),
            "the probe passes the old pixel-count filter, which is the point"
        );
        assert!(matches!(
            select_encoder(
                &probes,
                &QualityProfile::balanced(),
                &QualityProfile::quality()
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));
    }

    /// A downgrade that cannot reach the requested frame rate is refused rather
    /// than accepted at that rate: the encoder would be told to deliver a rate
    /// it was measured not to support, and `effective.fps` would claim the
    /// request while the reason said nothing about it. Every successful
    /// selection therefore still reports exactly the requested fps.
    #[test]
    fn a_downgrade_that_cannot_meet_the_requested_fps_is_rejected() {
        let slow = vec![EncoderProbe::new(Codec::H264, true, 1280, 720).with_max_fps(24)];
        assert!(matches!(
            select_encoder(
                &slow,
                &QualityProfile::balanced(),
                &QualityProfile::efficient()
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));

        // The same probe that does reach the floor's rate is accepted, and the
        // delivered rate is the one it declared.
        let ok = vec![EncoderProbe::new(Codec::H264, true, 1280, 720).with_max_fps(30)];
        let selection = select_encoder(
            &ok,
            &QualityProfile::balanced(),
            &QualityProfile::efficient(),
        )
        .unwrap();
        assert!(selection.degraded);
        assert_eq!(selection.effective.width, 1280);
        assert_eq!(selection.effective.height, 720);
        assert_eq!(selection.effective.fps, 30);
    }

    /// The ceiling is enforced in the exact-match predicate too. Without it, a
    /// probe that met the resolution but declared 24 fps was chosen for a 30
    /// fps request as a *non*-degraded exact match.
    #[test]
    fn a_probe_under_the_requested_fps_is_never_an_exact_match() {
        let probes = vec![EncoderProbe::new(Codec::H264, true, 1920, 1080).with_max_fps(24)];
        assert!(!probes[0].supports(&QualityProfile::balanced()));
        assert!(matches!(
            select_encoder(
                &probes,
                &QualityProfile::balanced(),
                &QualityProfile::efficient()
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));
    }

    /// `new` declares no ceiling, so a caller that never measured one keeps the
    /// resolution-only behaviour it had before the field existed. That is an
    /// explicit claim, not silence: it is now written down in the type.
    #[test]
    fn a_probe_with_no_measured_fps_ceiling_is_unbounded() {
        let probe = EncoderProbe::new(Codec::H264, false, 1920, 1080);
        assert_eq!(probe.max_fps, FPS_UNBOUNDED);
        let selection = select_encoder(
            &[probe],
            &QualityProfile::balanced(),
            &QualityProfile::efficient(),
        )
        .unwrap();
        assert!(!selection.degraded);
        assert_eq!(selection.effective.fps, 30);
    }
}
