//! Real audio capture over WASAPI: microphone, or system loopback.
//!
//! A route is opened under the device id the caller already holds a grant for
//! (`crate::audio::AudioRoute::device`), which is the endpoint id WASAPI calls
//! `Device::get_id` — a stable GUID string, not an index. An empty device string
//! means "the default endpoint for this route's direction", which is the only
//! case where the choice is implicit.
//!
//! Samples are streamed to a plain RIFF/WAVE file next to the segment. FFmpeg
//! reads that file as the audio input, so the container is produced by the
//! pinned encoder while the samples come from a real device. Nothing here
//! synthesises a tone: if the endpoint cannot be opened, the capture fails.
//!
//! # Why the file and not a second pipe
//!
//! FFmpeg has one stdin and it is already carrying raw video. A second
//! concurrent input would need a second stream the demuxer can follow, and
//! racing a growing file against a reader that stats its length is a real way
//! to ship a silently truncated audio track. So `super::run` captures audio to
//! a complete file *first* and video second, both bounded by the same duration,
//! and hands FFmpeg one finished WAV plus a live rawvideo pipe. The cost is
//! that a segment takes about twice its duration in wall time; the fix is a
//! concurrent mux (see the `ponytail:` note in `super::run`).

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::audio::{AudioRoute, RouteKind};

use super::error::{classify_audio_failure, WgcError};

/// The capture format this crate asks for. 16-bit signed PCM is what the
/// `aac` encoder wants and what a WAV carries without conversion.
const BITS_PER_SAMPLE: usize = 16;

/// How long one event wait may block before the loop re-checks the stop flag.
const EVENT_WAIT_MS: u32 = 100;

/// What one finished audio capture measured. `samples` is what the endpoint
/// actually delivered, never what was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCaptureReport {
    pub route_id: String,
    pub kind: RouteKind,
    /// Friendly name when WASAPI could report one, else the requested id.
    pub device: String,
    pub sample_hz: u32,
    pub channels: u16,
    pub samples: u64,
    pub path: PathBuf,
}

impl AudioCaptureReport {
    /// The captured span in milliseconds, measured from the delivered samples.
    pub fn duration_ms(&self) -> u64 {
        if self.sample_hz == 0 {
            return 0;
        }
        self.samples.saturating_mul(1_000) / u64::from(self.sample_hz)
    }
}

/// Which endpoint WASAPI opens. Owned here rather than reusing `wasapi::Direction`
/// so the routing rule and its tests exist on every platform, not just where the
/// bindings do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointDirection {
    Capture,
    Render,
}

impl EndpointDirection {
    fn wasapi(self) -> wasapi::Direction {
        match self {
            EndpointDirection::Capture => wasapi::Direction::Capture,
            EndpointDirection::Render => wasapi::Direction::Render,
        }
    }
}

/// A request to capture one route for a bounded duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCaptureRequest {
    pub route: AudioRoute,
    pub sample_hz: u32,
    pub channels: u16,
    /// Where to write the WAV. The caller owns the file and its removal.
    pub wav: PathBuf,
    pub max_duration_ms: u64,
}

impl AudioCaptureRequest {
    pub fn new(route: AudioRoute, wav: impl Into<PathBuf>, max_duration_ms: u64) -> Self {
        Self {
            route,
            sample_hz: 48_000,
            channels: 2,
            wav: wav.into(),
            max_duration_ms,
        }
    }

    /// The endpoint direction WASAPI opens for this route.
    ///
    /// Loopback inverts it: the *render* endpoint is opened and then captured,
    /// which is how the audio engine's `AUDCLNT_STREAMFLAGS_LOOPBACK` flag gets
    /// set (the crate derives it from render-endpoint + capture-stream).
    pub fn endpoint_direction(&self) -> EndpointDirection {
        match self.route.kind {
            RouteKind::Microphone => EndpointDirection::Capture,
            RouteKind::SystemLoopback => EndpointDirection::Render,
        }
    }

    pub fn requested_device(&self) -> &str {
        self.route.device.as_str()
    }
}

/// The 44-byte canonical RIFF/WAVE header, written up front with placeholder
/// sizes and patched with the real ones when the capture stops.
fn wav_header(data_bytes: u32, sample_hz: u32, channels: u16) -> [u8; 44] {
    let byte_rate = sample_hz * (channels as u32) * (BITS_PER_SAMPLE as u32 / 8);
    let block_align = channels * (BITS_PER_SAMPLE as u16 / 8);
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&sample_hz.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&(BITS_PER_SAMPLE as u16).to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    header
}

/// Byte length a WAV of `samples` frames at this geometry must carry, header
/// included. Pure, so the header arithmetic is testable without a device.
pub const fn wav_file_bytes(samples: u64, channels: u16) -> u64 {
    44 + samples * (channels as u64) * (BITS_PER_SAMPLE as u64 / 8)
}

/// A zero-length placeholder header, for when a capture fails before any sample
/// arrived. A WAV with no data is a valid, silent, zero-length file.
pub fn empty_wav_header(sample_hz: u32, channels: u16) -> [u8; 44] {
    wav_header(0, sample_hz, channels)
}

#[cfg(windows)]
fn open_client(
    request: &AudioCaptureRequest,
) -> Result<(wasapi::Device, wasapi::AudioClient), WgcError> {
    use super::error::AudioOpenFailure;

    let enumerator =
        wasapi::DeviceEnumerator::new().map_err(|error| WgcError::AudioDeviceUnavailable {
            device: request.requested_device().to_string(),
            reason: error.to_string(),
        })?;

    let wanted = request.requested_device();
    let device = if wanted.is_empty() {
        enumerator
            .get_default_device(&request.endpoint_direction().wasapi())
            .map_err(|error| WgcError::AudioDeviceUnavailable {
                device: "<default>".to_string(),
                reason: error.to_string(),
            })?
    } else {
        enumerator
            .get_device(wanted)
            .map_err(|error| WgcError::AudioDeviceUnavailable {
                device: wanted.to_string(),
                reason: error.to_string(),
            })?
    };

    let client = device.get_iaudioclient().map_err(|error| {
        let reason = error.to_string();
        match classify_audio_failure(&reason) {
            AudioOpenFailure::InUse(code) => WgcError::AudioDeviceInUse {
                device: wanted.to_string(),
                code,
            },
            AudioOpenFailure::Invalidated(code) => WgcError::AudioDeviceLost {
                device: wanted.to_string(),
                samples: 0,
                code,
            },
            AudioOpenFailure::Unavailable => WgcError::AudioDeviceUnavailable {
                device: wanted.to_string(),
                reason,
            },
        }
    })?;

    Ok((device, client))
}

/// Open the route, stream `max_duration_ms` of real samples into the WAV, then
/// patch the header. Blocks; run it on a thread.
#[cfg(windows)]
pub fn capture_to_wav(request: &AudioCaptureRequest) -> Result<AudioCaptureReport, WgcError> {
    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

    // COM has to be initialised on the thread that uses it. Returning a negative
    // HRESULT here means the apartment could not be set up at all.
    if wasapi::initialize_mta().is_err() {
        return Err(WgcError::AudioCaptureFailed {
            samples: 0,
            reason: "the audio thread could not initialise a COM apartment".to_string(),
        });
    }

    let (_device, mut client) = open_client(request)?;

    let format = WaveFormat::new(
        BITS_PER_SAMPLE,
        BITS_PER_SAMPLE,
        &SampleType::Int,
        request.sample_hz as usize,
        request.channels as usize,
        None,
    );
    let (_default_period, min_period) =
        client
            .get_device_period()
            .map_err(|error| WgcError::AudioCaptureFailed {
                samples: 0,
                reason: format!("device period: {error}"),
            })?;

    // `autoconvert` asks the audio engine to resample/convert to the format
    // above, which is what makes a 48 kHz stereo s16 request legal on a device
    // whose native mix format is 44.1 kHz float.
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };
    // Loopback endpoints are captured by asking for Direction::Capture on a
    // render endpoint, which is how the crate sets AUDCLNT_STREAMFLAGS_LOOPBACK.
    client
        .initialize_client(&format, &Direction::Capture, &mode)
        .map_err(|error| {
            let reason = error.to_string();
            match classify_audio_failure(&reason) {
                super::error::AudioOpenFailure::InUse(code) => WgcError::AudioDeviceInUse {
                    device: request.requested_device().to_string(),
                    code,
                },
                super::error::AudioOpenFailure::Invalidated(code) => WgcError::AudioDeviceLost {
                    device: request.requested_device().to_string(),
                    samples: 0,
                    code,
                },
                super::error::AudioOpenFailure::Unavailable => WgcError::AudioDeviceUnavailable {
                    device: request.requested_device().to_string(),
                    reason,
                },
            }
        })?;

    let event = client
        .set_get_eventhandle()
        .map_err(|error| WgcError::AudioCaptureFailed {
            samples: 0,
            reason: format!("event handle: {error}"),
        })?;
    let capture =
        client
            .get_audiocaptureclient()
            .map_err(|error| WgcError::AudioCaptureFailed {
                samples: 0,
                reason: format!("capture client: {error}"),
            })?;

    let block_align = format.get_blockalign() as usize;
    let mut file =
        std::fs::File::create(&request.wav).map_err(|error| WgcError::AudioCaptureFailed {
            samples: 0,
            reason: format!("cannot create {}: {error}", request.wav.display()),
        })?;
    file.write_all(&empty_wav_header(request.sample_hz, request.channels))
        .map_err(|error| WgcError::AudioCaptureFailed {
            samples: 0,
            reason: format!("cannot write header: {error}"),
        })?;

    client
        .start_stream()
        .map_err(|error| WgcError::AudioCaptureFailed {
            samples: 0,
            reason: format!("start: {error}"),
        })?;

    let deadline = Instant::now() + Duration::from_millis(request.max_duration_ms);
    let mut samples: u64 = 0;
    let mut scratch = Vec::new();
    let mut outcome: Result<(), WgcError> = Ok(());

    'outer: while Instant::now() < deadline {
        if event.wait_for_event(EVENT_WAIT_MS).is_err() {
            // A wait timeout only means "nothing yet"; the deadline decides.
            continue;
        }
        loop {
            let frames = match capture.get_next_packet_size() {
                Ok(Some(frames)) => frames,
                Ok(None) => break,
                Err(error) => {
                    outcome = Err(WgcError::AudioCaptureFailed {
                        samples,
                        reason: format!("next packet: {error}"),
                    });
                    break 'outer;
                }
            };
            if frames == 0 {
                break;
            }
            let needed = frames as usize * block_align;
            if scratch.len() < needed {
                scratch.resize(needed, 0);
            }
            match capture.read_from_device(&mut scratch[..needed]) {
                Ok((read_frames, _info)) => {
                    let len = read_frames as usize * block_align;
                    samples += u64::from(read_frames);
                    if let Err(error) = file.write_all(&scratch[..len]) {
                        outcome = Err(WgcError::AudioCaptureFailed {
                            samples,
                            reason: format!("write: {error}"),
                        });
                        break 'outer;
                    }
                }
                Err(error) => {
                    outcome = Err(WgcError::AudioCaptureFailed {
                        samples,
                        reason: format!("read: {error}"),
                    });
                    break 'outer;
                }
            }
        }
    }

    // Stopping is not optional: an abandoned WASAPI client keeps the endpoint
    // open for every other process, and dropping a client whose stream is still
    // running is how the audio engine ends up touching released state.
    if let Err(error) = client.stop_stream() {
        return Err(WgcError::AudioCaptureFailed {
            samples,
            reason: format!("stop: {error}"),
        });
    }
    drop(client);
    drop(event);
    drop(capture);
    drop(_device);

    let data_bytes = u32::try_from(samples.saturating_mul(block_align as u64)).unwrap_or(u32::MAX);
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.write_all(&wav_header(data_bytes, request.sample_hz, request.channels)))
        .map_err(|error| WgcError::AudioCaptureFailed {
            samples,
            reason: format!("cannot patch header: {error}"),
        })?;
    drop(file);

    outcome?;

    // Zero samples means different things per route, and the difference is the
    // whole reason this is not one blanket error:
    //
    // * a microphone that delivers nothing is muted, unplugged, or held. That
    //   is a fault and the segment must not claim an audio track.
    // * a loopback endpoint that delivers nothing means nothing was playing.
    //   The capture worked; it captured silence. Failing here would make a
    //   recording of a quiet desktop impossible, so it is reported as a
    //   measured zero and the caller sees `samples == 0` plus no audio stream.
    if samples == 0 && request.route.kind == RouteKind::Microphone {
        return Err(WgcError::AudioCaptureFailed {
            samples,
            reason: format!(
                "microphone {:?} delivered no samples in {} ms: muted, unplugged, or held by another application",
                request.requested_device(),
                request.max_duration_ms
            ),
        });
    }

    // The enumerator is only needed to resolve a friendly name; a name is a
    // nicety, never a reason to fail a capture that already produced samples.
    let device_name = DeviceEnumerator::new()
        .ok()
        .and_then(|enumerator| {
            let wanted = request.requested_device();
            let device = if wanted.is_empty() {
                enumerator
                    .get_default_device(&request.endpoint_direction().wasapi())
                    .ok()?
            } else {
                enumerator.get_device(wanted).ok()?
            };
            device.get_friendlyname().ok()
        })
        .unwrap_or_else(|| request.route.device.clone());

    // Balance the apartment this function initialised. Left unbalanced, the COM
    // reference outlives the capture and the next subsystem to touch this thread
    // inherits a half-released apartment.
    wasapi::deinitialize();

    Ok(AudioCaptureReport {
        route_id: request.route.route_id.clone(),
        kind: request.route.kind,
        device: device_name,
        sample_hz: request.sample_hz,
        channels: request.channels,
        samples,
        path: request.wav.clone(),
    })
}

#[cfg(not(windows))]
/// Off Windows there is no WASAPI. The typed error is the whole behaviour.
pub fn capture_to_wav(_request: &AudioCaptureRequest) -> Result<AudioCaptureReport, WgcError> {
    Err(WgcError::UnsupportedPlatform)
}

/// Does this WAV exist and carry at least a header? Used before FFmpeg is asked
/// to read it, so a failed capture is never presented as a silent track.
pub fn wav_is_usable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() > 44)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: RouteKind, device: &str) -> AudioCaptureRequest {
        let route = AudioRoute::new("audio-1", kind, device);
        let mut request = AudioCaptureRequest::new(route, "audio.wav", 1_000);
        request.sample_hz = 48_000;
        request.channels = 2;
        request
    }

    #[test]
    fn the_route_decides_which_endpoint_direction_is_opened() {
        // A microphone is a capture endpoint; system loopback is a render
        // endpoint captured in reverse. Getting this backwards captures nothing.
        assert_eq!(
            request(RouteKind::Microphone, "mic").endpoint_direction(),
            EndpointDirection::Capture
        );
        assert_eq!(
            request(RouteKind::SystemLoopback, "").endpoint_direction(),
            EndpointDirection::Render
        );
    }

    #[test]
    fn a_microphone_is_not_silently_replaced_by_loopback_or_another_device() {
        let mic = request(RouteKind::Microphone, "rode-usb");
        assert_eq!(mic.requested_device(), "rode-usb");
        let loopback = request(RouteKind::SystemLoopback, "");
        assert_eq!(
            loopback.requested_device(),
            "",
            "an empty device means the default endpoint for that direction"
        );
        assert_ne!(
            mic.endpoint_direction(),
            loopback.endpoint_direction(),
            "switching route is a granted control call, not a fallback"
        );
    }

    #[test]
    fn the_wav_header_carries_the_real_format_and_the_real_sizes() {
        let header = wav_header(48_000 * 2 * 2, 48_000, 2);
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(&header[8..12], b"WAVE");
        assert_eq!(&header[12..16], b"fmt ");
        assert_eq!(&header[36..40], b"data");
        assert_eq!(u16::from_le_bytes([header[20], header[21]]), 1, "PCM");
        assert_eq!(u16::from_le_bytes([header[22], header[23]]), 2, "channels");
        assert_eq!(
            u32::from_le_bytes([header[24], header[25], header[26], header[27]]),
            48_000
        );
        assert_eq!(
            u16::from_le_bytes([header[34], header[35]]),
            BITS_PER_SAMPLE as u16
        );
        assert_eq!(
            u32::from_le_bytes([header[40], header[41], header[42], header[43]]),
            48_000 * 2 * 2,
            "data size must be the byte count, not the frame count"
        );
    }

    #[test]
    fn a_finished_capture_reports_its_measured_span_not_the_requested_one() {
        let report = AudioCaptureReport {
            route_id: "mic-1".to_string(),
            kind: RouteKind::Microphone,
            device: "Rode".to_string(),
            sample_hz: 48_000,
            channels: 2,
            samples: 48_000 * 3,
            path: PathBuf::from("a.wav"),
        };
        assert_eq!(report.duration_ms(), 3_000);
        assert_eq!(
            wav_file_bytes(report.samples, report.channels),
            44 + 3 * 48_000 * 4
        );

        // Half a second of samples is half a second of recording, whatever was
        // asked for.
        let short = AudioCaptureReport {
            samples: 24_000,
            ..report
        };
        assert_eq!(short.duration_ms(), 500);
        assert_ne!(short.duration_ms(), 1_000);
    }

    #[test]
    fn a_zero_sample_capture_measures_zero_and_says_so() {
        let report = AudioCaptureReport {
            route_id: "mic-1".to_string(),
            kind: RouteKind::Microphone,
            device: "Rode".to_string(),
            sample_hz: 0,
            channels: 2,
            samples: 0,
            path: PathBuf::from("a.wav"),
        };
        assert_eq!(report.duration_ms(), 0, "a zero rate cannot divide");
    }

    #[test]
    fn a_header_only_file_is_not_a_usable_audio_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        std::fs::write(&path, empty_wav_header(48_000, 2)).unwrap();
        assert!(
            !wav_is_usable(&path),
            "a silent zero-length track is not a capture"
        );
        std::fs::write(&path, [0u8; 4_096]).unwrap();
        assert!(wav_is_usable(&path));
        assert!(!wav_is_usable(&dir.path().join("missing.wav")));
    }
}
