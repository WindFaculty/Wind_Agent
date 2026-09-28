//! Typed real-capture errors.
//!
//! Every way a real capture can fail names its cause. There is deliberately no
//! "fall back to a synthetic pattern" variant: a test pattern is not a
//! recording, and encoding one here would reintroduce the exact bug the real
//! input path exists to remove. Failure is the only honest outcome.

use crate::error::CaptureError;

/// Why a real capture attempt ended. Wraps [`CaptureError`] so the pinned
/// encoder's own failures keep their type on the way out.
#[derive(Debug, thiserror::Error)]
pub enum WgcError {
    #[error("windows graphics capture is not supported on this host")]
    UnsupportedPlatform,

    #[error("no capture target: {0}")]
    TargetNotFound(String),

    #[error(
        "capture region {rect} does not fit inside the {item_width}x{item_height} capture item"
    )]
    RegionOutOfBounds {
        rect: String,
        item_width: u32,
        item_height: u32,
    },

    #[error("the capture item closed before the segment finished: {0}")]
    TargetClosed(String),

    #[error("the capture produced no frames; nothing was encoded")]
    NoFramesCaptured,

    #[error("capture frame size changed mid-segment: {first} then {later}")]
    FrameSizeChanged { first: String, later: String },

    #[error("audio endpoint {device:?} is unavailable: {reason}")]
    AudioDeviceUnavailable { device: String, reason: String },

    #[error("audio endpoint {device:?} is held by another application (HRESULT {code})")]
    AudioDeviceInUse { device: String, code: u32 },

    #[error("audio endpoint {device:?} disappeared mid-capture after {samples} samples (HRESULT {code})")]
    AudioDeviceLost {
        device: String,
        samples: u64,
        code: u32,
    },

    #[error("audio capture failed after {samples} samples: {reason}")]
    AudioCaptureFailed { samples: u64, reason: String },

    #[error("the encoder pipe failed: {0}")]
    EncoderPipe(String),

    /// A WASAPI session cannot be opened once a screen-capture session has run
    /// in this process.
    ///
    /// The guard is a *policy*, kept fail-closed: the interleaving it forbids
    /// (`WGC -> WASAPI -> WGC`) used to take the whole process down with a
    /// `STATUS_ACCESS_VIOLATION`, and a catchable refusal is the only version
    /// of that a recorder survives. The fault has not reproduced since
    /// `probe_concurrency` ran it clean in fourteen configurations, so this is
    /// belt-and-braces rather than a current bug — see `super::screen_sessions_started`.
    #[error("cannot open audio route {route_id:?} after {sessions} screen-capture session(s) in this process: this module refuses the WGC -> WASAPI -> WGC interleaving on purpose. Capture audio before the first screen session (which is what `run` does), or capture the screen in a sibling process")]
    CaptureSessionOrder { route_id: String, sessions: u64 },

    #[error(transparent)]
    Media(#[from] CaptureError),
}

/// The three `IAudioClient` HRESULTs that mean "you are not going to get this
/// endpoint", as they appear in the `windows_core::Error` Display string
/// (which renders the code in parentheses, e.g. `... (0x8882000A)`).
const DEVICE_IN_USE: u32 = 0x8882_000A;
const EXCLUSIVE_MODE_NOT_ALLOWED: u32 = 0x8882_001E;
const DEVICE_INVALIDATED: u32 = 0x8882_0004;

/// Which bucket a failed audio endpoint open falls into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioOpenFailure {
    /// Another application holds the endpoint exclusively.
    InUse(u32),
    /// The endpoint vanished (unplugged, disabled, adapter removed).
    Invalidated(u32),
    /// Anything else, including "no such device". The verbatim reason travels
    /// with the error, so an unrecognised HRESULT is still reported honestly.
    Unavailable,
}

/// Pull a `(0x...)` HRESULT out of a Windows error message, if it carries one.
fn hresult_in(text: &str) -> Option<u32> {
    let lowered = text.to_ascii_lowercase();
    let start = lowered.find("0x")?;
    let digits: String = lowered[start + 2..]
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .collect();
    if digits.len() < 4 {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok()
}

/// Classify a failed endpoint open by HRESULT, with a documented fallback.
pub fn classify_audio_failure(reason: &str) -> AudioOpenFailure {
    match hresult_in(reason) {
        Some(DEVICE_IN_USE) | Some(EXCLUSIVE_MODE_NOT_ALLOWED) => {
            AudioOpenFailure::InUse(hresult_in(reason).unwrap_or(0))
        }
        Some(DEVICE_INVALIDATED) => AudioOpenFailure::Invalidated(hresult_in(reason).unwrap_or(0)),
        _ => AudioOpenFailure::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exclusive_holder_is_named_as_in_use_not_as_missing() {
        // AUDCLNT_E_DEVICE_IN_USE and AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED.
        for code in ["0x8882000A", "0x8882001e"] {
            let reason = format!("Windows returned an error: Access denied. ({code})");
            assert_eq!(
                classify_audio_failure(&reason),
                AudioOpenFailure::InUse(hresult_in(&reason).unwrap()),
                "{reason} must name the exclusive holder"
            );
        }
    }

    #[test]
    fn a_vanished_endpoint_is_named_as_lost() {
        let reason =
            "Windows returned an error: The audio endpoint has been invalidated. (0x88820004)";
        assert_eq!(
            classify_audio_failure(reason),
            AudioOpenFailure::Invalidated(0x8882_0004)
        );
    }

    #[test]
    fn an_unrecognised_or_code_less_failure_stays_unavailable_and_keeps_its_text() {
        for reason in [
            "Unable to find device with name: nope",
            "Windows returned an error: Access denied. (0x80070005)",
            "Windows returned an error: something new. (0x1234)",
            "",
        ] {
            assert_eq!(
                classify_audio_failure(reason),
                AudioOpenFailure::Unavailable,
                "{reason:?} must not be guessed into a bucket"
            );
        }
    }

    #[test]
    fn the_hresult_scanner_tolerates_uppercase_and_short_hex() {
        assert_eq!(hresult_in("(0X8882000A)"), Some(0x8882_000A));
        assert_eq!(hresult_in("no code here"), None);
        assert_eq!(hresult_in("0x12"), None, "too short to be an HRESULT");
    }

    #[test]
    fn a_media_failure_keeps_its_own_type_inside_the_capture_error() {
        let error = WgcError::from(CaptureError::FFmpegUnavailable("no ffmpeg".into()));
        assert!(matches!(
            error,
            WgcError::Media(CaptureError::FFmpegUnavailable(_))
        ));
        assert!(error.to_string().contains("no ffmpeg"));
    }
}
