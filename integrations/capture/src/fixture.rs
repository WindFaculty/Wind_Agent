//! Deterministic capture fixtures (WA06.P1.T1 gate).
//!
//! Real Windows Graphics Capture, WASAPI and hardware encoders are backend
//! work behind the ports. These fixtures give the contract, worker and
//! recovery paths a repeatable runway: a probe list, a target, a grant, a
//! frame stream and a decoder that verifies a segment container.

use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

use crate::audio::{AudioRoute, RouteKind};
use crate::control::{CaptureTarget, RecordingSpec, TargetKind};
use crate::encoding::{Codec, EncoderProbe};
use crate::profile::QualityProfile;
use crate::segments::container;
use crate::video::Frame;

/// A realistic probe set: one hardware 1440p H264, one software AV1.
pub fn probes() -> Vec<EncoderProbe> {
    vec![
        EncoderProbe::new(Codec::H264, true, 2560, 1440),
        EncoderProbe::new(Codec::Av1, false, 1920, 1080),
    ]
}

pub fn target() -> CaptureTarget {
    CaptureTarget::new("monitor-1", TargetKind::Monitor, "Primary Display")
}

pub fn microphone() -> AudioRoute {
    AudioRoute::new("mic-1", RouteKind::Microphone, "rode-usb")
}

/// A grant set for the fixture target and microphone.
pub fn grant() -> GrantSet {
    GrantSet {
        grants: vec![
            ResourceGrant {
                grant_id: "grant-screen".to_string(),
                resource: target().resource(),
                scope: GrantScope::Shared,
                lease_id: None,
                fencing_token: None,
                expires_at_ms: None,
            },
            ResourceGrant {
                grant_id: "grant-mic".to_string(),
                resource: microphone().resource(),
                scope: GrantScope::Shared,
                lease_id: None,
                fencing_token: None,
                expires_at_ms: None,
            },
        ],
    }
}

pub fn spec(recording_id: &str, with_audio: bool) -> RecordingSpec {
    let mut spec = RecordingSpec::new(recording_id, target(), QualityProfile::efficient())
        .with_output_dir("artifacts/recordings")
        .with_segment_limits(5_000, 8 * 1024 * 1024);
    if with_audio {
        spec = spec.with_audio_routes(vec![microphone()]);
    }
    spec
}

/// A deterministic frame stream at `fps`, starting at `start_ms`.
pub fn frame_stream(fps: u32, start_ms: u64, count: u64) -> impl Iterator<Item = Frame> {
    let step = if fps == 0 { 33 } else { 1_000 / u64::from(fps) };
    (0..count)
        .map(move |sequence| Frame::new(sequence, start_ms + sequence * step, sequence % 30 == 0))
}

/// Decode a fixture segment: valid magic, matching duration and payload.
pub fn decode_ok(bytes: &[u8]) -> Option<u32> {
    container::decode(bytes)
        .ok()
        .map(|header| header.duration_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_grant_covers_the_spec_resources() {
        let grants = grant();
        let resources: Vec<&str> = grants.grants.iter().map(|g| g.resource.as_str()).collect();
        assert!(resources.contains(&target().resource().as_str()));
        assert!(resources.contains(&microphone().resource().as_str()));
    }

    #[test]
    fn the_frame_stream_is_deterministic() {
        let frames: Vec<Frame> = frame_stream(30, 0, 3).collect();
        assert_eq!(frames[0].timestamp_ms, 0);
        assert_eq!(frames[1].timestamp_ms, 33);
        assert!(frames[0].keyframe);
    }
}
