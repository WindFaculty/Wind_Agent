//! Native encoder/muxer bridge over a pinned FFmpeg (WP06, FND-05, AC12).
//!
//! The capture contract treats media generation as a port. This module is the
//! real implementation behind that port: it locates the pinned external FFmpeg
//! build (8.1.2 on the reference machine), encodes a source into real 1080p60
//! H.264/AAC, remuxes finalized segments into a master with the concat demuxer,
//! and — the point of FND-05 — verifies its own output with an *external* oracle
//! (`ffprobe` + `ffmpeg -f null -`). Nothing here renames an internal framing
//! container to `.mp4`; the bytes are produced by FFmpeg's muxer and validated by
//! FFmpeg's decoder.
//!
//! Two input sources, and they are not interchangeable:
//!
//! * [`FFmpegTool::encode_motion_clip`] generates a *synthetic* test pattern
//!   (`testsrc2` + a `sine` tone) inside FFmpeg. It proves the encoder, the
//!   muxer, the segment ledger and the oracle all work without a device. It is a
//!   fixture, and it is named as one.
//! * [`FFmpegTool::encode_from_frames`] takes *real* RGBA frames on stdin and a
//!   real WAV on disk. This is what `crate::wgc` drives.
//!
//! Neither ever falls back to the other. A device that cannot be opened is an
//! error, never a quiet downgrade to the test pattern: a synthetic clip
//! reported as a recording is the failure mode this split exists to prevent.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

/// The FFmpeg major version the reference machine pins (gyan.dev 8.1.2).
pub const PINNED_FFMPEG_MAJOR: u32 = 8;

/// Returned by [`FFmpegTool::select_h264_encoder`] when FFmpeg advertised no
/// H.264 encoder it could prove usable. Deliberately *not* a name any build has,
/// so the encode fails at once instead of running with a substitute nobody
/// asked for.
pub const NO_H264_ENCODER: &str = "";

/// The hardware H.264 encoder. Compiled into the Windows FFmpeg build whether or
/// not a GPU is present, so it is the only candidate that needs a functional
/// probe.
const NVENC_NAME: &str = "h264_nvenc";

/// The software H.264 encoder. It has no device to be missing, so its presence
/// in `ffmpeg -encoders` is proof enough.
const SOFTWARE_NAME: &str = "libx264";

/// The H.264 encoders this module will use, most preferred first. The `bool` is
/// `true` for hardware, which is exactly the set that must survive a probe.
const H264_CANDIDATES: &[(&str, bool)] = &[(NVENC_NAME, true), (SOFTWARE_NAME, false)];

/// The probe input: one frame of a solid colour. The smallest thing that forces
/// the encoder to initialise, because the only question is "can this run at all".
const PROBE_SIZE: &str = "64x64";

/// One chosen H.264 encoder, with the evidence behind the choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264EncoderChoice {
    /// What to pass to `ffmpeg -c:v`. Always a name this FFmpeg advertised.
    pub name: &'static str,
    /// True only for a hardware encoder that passed the one-frame probe.
    pub hardware: bool,
    /// Why a more preferred encoder was dropped, carrying the failing encoder's
    /// own diagnostic. `None` when nothing was dropped, so a software choice on
    /// a software-only machine is not reported as a downgrade.
    pub reason: Option<String>,
}

impl H264EncoderChoice {
    fn new(name: &'static str, hardware: bool, reason: Option<String>) -> Self {
        Self {
            name,
            hardware,
            reason,
        }
    }
}

/// The decision, given what FFmpeg advertised and what the hardware candidate's
/// probe reported. Pure, so it is testable without the pinned FFmpeg installed.
///
/// A candidate that was not advertised is not a candidate: an FFmpeg that cannot
/// offer H.264 at all yields an error rather than a name it never mentioned. The
/// probe verdict is only read when `NVENC_NAME` advertised itself, so the caller
/// pays for it only when it can change the answer.
fn choose_h264_encoder(
    advertised: &[String],
    nvenc_probe: Result<(), String>,
) -> Result<H264EncoderChoice, CaptureError> {
    let mut reason: Option<String> = None;
    for &(name, hardware) in H264_CANDIDATES {
        if !advertised.iter().any(|found| found.as_str() == name) {
            continue;
        }
        if hardware {
            if let Err(diagnostic) = &nvenc_probe {
                reason = Some(format!(
                    "{name} is advertised but would not encode one frame: {diagnostic}"
                ));
                continue;
            }
        }
        return Ok(H264EncoderChoice::new(name, hardware, reason));
    }
    Err(CaptureError::EncoderUnavailable {
        // `EncoderUnavailable` carries only a profile name, so the evidence
        // rides in that field and reaches the caller through the message. Without
        // it "the list was never read" and "the list held no H.264" are the same
        // error, which is the ambiguity this whole function exists to remove.
        profile: format!("h264; ffmpeg advertised: {}", advertised.join(", ")),
    })
}

/// Read the major version out of an `ffmpeg -version` banner, which always
/// starts `ffmpeg version <major>...`. Anything else is not provably the pinned
/// build — another program, a truncated line, or a git build that reports
/// `N-<rev>` and no release number — so it yields `None` and the caller refuses.
fn ffmpeg_major(banner: &str) -> Option<u32> {
    let mut tokens = banner.split_whitespace();
    if tokens.next()? != "ffmpeg" || tokens.next()? != "version" {
        return None;
    }
    tokens.next()?.split('.').next()?.parse().ok()
}

/// Locate an executable by explicit env override or by PATH.
fn locate(env_var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(env_var)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(fallback))
}

fn run(program: &Path, args: &[String]) -> Result<std::process::Output, CaptureError> {
    Command::new(program)
        .args(args)
        .output()
        .map_err(|error| CaptureError::FFmpegUnavailable(format!("{}: {error}", program.display())))
}

/// Shared with `super::real` for the same reason as [`first_error`].
pub(crate) fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The pinned FFmpeg tool pair (`ffmpeg` + `ffprobe`).
#[derive(Debug, Clone)]
pub struct FFmpegTool {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    version: String,
}

impl FFmpegTool {
    /// Discover FFmpeg from `WIND_FFMPEG`/`WIND_FFPROBE` or the PATH, failing
    /// explicitly when the binary cannot be executed, exits non-zero, or does
    /// not report the pinned major.
    pub fn discover() -> Result<Self, CaptureError> {
        let ffmpeg = locate("WIND_FFMPEG", "ffmpeg");
        let ffprobe = locate("WIND_FFPROBE", "ffprobe");
        let output = run(&ffmpeg, &["-version".to_string()])?;
        if !output.status.success() {
            return Err(CaptureError::FFmpegUnavailable(format!(
                "{} -version exited with {}",
                ffmpeg.display(),
                output.status
            )));
        }
        let version = first_line(&output.stdout);
        let found = ffmpeg_major(&version);
        if found != Some(PINNED_FFMPEG_MAJOR) {
            return Err(CaptureError::FFmpegUnavailable(format!(
                "{} is not the pinned FFmpeg {PINNED_FFMPEG_MAJOR} (major {found:?}): {version:?}",
                ffmpeg.display()
            )));
        }
        Ok(Self {
            ffmpeg,
            ffprobe,
            version,
        })
    }

    pub fn ffmpeg_path(&self) -> &Path {
        &self.ffmpeg
    }

    pub fn ffprobe_path(&self) -> &Path {
        &self.ffprobe
    }

    /// The full `ffmpeg -version` banner (first line).
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn version_major(&self) -> Option<u32> {
        ffmpeg_major(&self.version)
    }

    /// The encoder names FFmpeg advertises, or an empty list when FFmpeg could
    /// not be asked.
    ///
    /// An empty list means **unknown**, not "none": a binary that could not be
    /// spawned and a binary that advertises nothing are indistinguishable here,
    /// so this is not a licence to pick a name. Callers that need an encoder use
    /// [`FFmpegTool::h264_encoder`], which turns both cases into errors.
    pub fn encoders(&self) -> Vec<String> {
        self.advertised_encoders().unwrap_or_default()
    }

    /// The advertised encoder names, or the reason the list is unavailable.
    /// A non-zero exit is refused rather than parsed: the list is truncated or
    /// wrong on exactly the machines where it matters most.
    fn advertised_encoders(&self) -> Result<Vec<String>, CaptureError> {
        let args = vec!["-hide_banner".to_string(), "-encoders".to_string()];
        let output = run(&self.ffmpeg, &args)?;
        if !output.status.success() {
            return Err(CaptureError::FFmpegUnavailable(format!(
                "{} -encoders exited with {}",
                self.ffmpeg.display(),
                output.status
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .map(str::to_string)
            .collect())
    }

    /// Can FFmpeg actually run `encoder` right now? One frame of a solid 64x64
    /// pattern, through the real encoder, discarded to null.
    ///
    /// Advertising is not usability: the Windows FFmpeg build carries
    /// `h264_nvenc` compiled in whether or not an NVIDIA GPU exists, so a name
    /// lookup hands hardware to a machine that has none and every encode then
    /// fails at run time. One frame through the encoder is the only cheap way to
    /// tell those apart, and it is proportionate here: well under a second, and
    /// paid once per recorder rather than once per segment. A full-length encode
    /// probe would answer the same question far more expensively.
    fn probe_encoder(&self, encoder: &str) -> Result<(), String> {
        let args = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            format!("color=size={}:rate=1", PROBE_SIZE),
            "-frames:v".to_string(),
            "1".to_string(),
            "-c:v".to_string(),
            encoder.to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ];
        let output = run(&self.ffmpeg, &args)
            .map_err(|error| format!("{}: {error}", self.ffmpeg.display()))?;
        if output.status.success() {
            return Ok(());
        }
        Err(first_error(&output.stderr))
    }

    /// The H.264 encoder this machine can actually run, or why it has none.
    ///
    /// Hardware first, but only once a one-frame probe clears it. A software
    /// encoder has no device to be missing, so its advertised name is proof
    /// enough — and when hardware was dropped for it, that comes back as
    /// `hardware: false` *with* a reason, never as a silent swap. No usable
    /// candidate is an error; this never returns a name FFmpeg did not report.
    pub fn h264_encoder(&self) -> Result<H264EncoderChoice, CaptureError> {
        let advertised = self.advertised_encoders()?;
        // Probing costs a process spawn, so it is asked for only when there is a
        // hardware candidate that advertised itself.
        let nvenc_probe = if advertised.iter().any(|name| name.as_str() == NVENC_NAME) {
            self.probe_encoder(NVENC_NAME)
        } else {
            Err(format!("{} was not advertised", NVENC_NAME))
        };
        choose_h264_encoder(&advertised, nvenc_probe)
    }

    /// The H.264 encoder name to pass to `-c:v`, or [`NO_H264_ENCODER`] when
    /// FFmpeg advertised none it could prove usable.
    ///
    /// This is the compatibility shim for the call sites that want a bare name
    /// and cannot carry a `Result`. It cannot report *why* it has nothing, so it
    /// hands back a value no FFmpeg build has: `-c:v ""` fails immediately with
    /// `Unknown encoder`. That is louder and safer than quietly encoding with a
    /// different encoder, and it is still not a guess. New code should call
    /// [`FFmpegTool::h264_encoder`].
    pub fn select_h264_encoder(&self) -> String {
        match self.h264_encoder() {
            Ok(choice) => choice.name.to_string(),
            Err(_) => NO_H264_ENCODER.to_string(),
        }
    }

    /// Encode a real moving H.264/AAC clip into `out` (the caller owns staging
    /// and atomic publish). The output container is always MP4.
    pub fn encode_motion_clip(
        &self,
        spec: &MediaSpec,
        out: &Path,
        duration_ms: u64,
        encoder: &str,
    ) -> Result<MediaInfo, CaptureError> {
        spec.validate()?;
        let duration = format!("{:.3}", duration_ms as f64 / 1_000.0);
        let mut args = vec![
            "-y".to_string(),
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            format!(
                "testsrc2=size={}x{}:rate={}",
                spec.width, spec.height, spec.fps
            ),
        ];
        if spec.audio {
            args.extend([
                "-f".to_string(),
                "lavfi".to_string(),
                "-i".to_string(),
                format!("sine=frequency=1000:sample_rate={}", spec.audio_sample_hz),
            ]);
        }
        args.extend([
            "-t".to_string(),
            duration,
            "-c:v".to_string(),
            encoder.to_string(),
        ]);
        if encoder == "libx264" {
            args.extend(["-preset".to_string(), "ultrafast".to_string()]);
        }
        args.extend([
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-b:v".to_string(),
            format!("{}k", spec.bitrate_kbps),
            "-r".to_string(),
            spec.fps.to_string(),
            "-g".to_string(),
            (spec.fps * 2).to_string(),
        ]);
        if spec.audio {
            args.extend([
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                "128k".to_string(),
                "-ar".to_string(),
                spec.audio_sample_hz.to_string(),
                "-ac".to_string(),
                "2".to_string(),
            ]);
        }
        args.extend([
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            out.to_string_lossy().to_string(),
        ]);
        let output = run(&self.ffmpeg, &args)?;
        if !output.status.success() {
            return Err(CaptureError::MediaCommandFailed {
                command: format!("{} encode", self.ffmpeg.display()),
                reason: first_error(&output.stderr),
            });
        }
        self.probe(out)
    }

    /// Probe a media file and return its measured shape.
    pub fn probe(&self, path: &Path) -> Result<MediaInfo, CaptureError> {
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_streams".to_string(),
            "-show_format".to_string(),
            "-of".to_string(),
            "json".to_string(),
            path.to_string_lossy().to_string(),
        ];
        let output = run(&self.ffprobe, &args).map_err(|error| CaptureError::MediaProbeFailed {
            path: path.to_string_lossy().to_string(),
            reason: error.to_string(),
        })?;
        if !output.status.success() {
            return Err(CaptureError::MediaProbeFailed {
                path: path.to_string_lossy().to_string(),
                reason: first_error(&output.stderr),
            });
        }
        parse_probe(path, &output.stdout)
    }

    /// The external decode oracle: decode the whole file to null.
    pub fn decode_oracle(&self, path: &Path) -> Result<DecodeReport, CaptureError> {
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-i".to_string(),
            path.to_string_lossy().to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ];
        let output = run(&self.ffmpeg, &args)?;
        Ok(DecodeReport {
            exit_code: output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }

    /// Remux finalized MP4 segments into a master file with the concat
    /// demuxer (`-c copy`): a real remux, never a byte join.
    pub fn concat_copy(
        &self,
        sources: &[PathBuf],
        list_file: &Path,
        out: &Path,
    ) -> Result<MediaInfo, CaptureError> {
        if sources.is_empty() {
            return Err(CaptureError::ExportRejected {
                reason: "no finalized segments to export".to_string(),
            });
        }
        let mut list = String::new();
        for source in sources {
            let normalized = source
                .to_string_lossy()
                .replace('\\', "/")
                .replace('\'', "'\\''");
            list.push_str(&format!("file '{normalized}'\n"));
        }
        std::fs::write(list_file, list).map_err(|error| CaptureError::StoreIo {
            path: list_file.to_string_lossy().to_string(),
            reason: error.to_string(),
        })?;
        let args = vec![
            "-y".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-f".to_string(),
            "concat".to_string(),
            "-safe".to_string(),
            "0".to_string(),
            "-i".to_string(),
            list_file.to_string_lossy().to_string(),
            "-c".to_string(),
            "copy".to_string(),
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            out.to_string_lossy().to_string(),
        ];
        let output = run(&self.ffmpeg, &args)?;
        if !output.status.success() {
            return Err(CaptureError::MediaCommandFailed {
                command: format!("{} concat", self.ffmpeg.display()),
                reason: first_error(&output.stderr),
            });
        }
        self.probe(out)
    }
}

/// Shared with `super::real`: a failing encode is reported by the child's own
/// first diagnostic line, not by a guess.
pub(crate) fn first_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no diagnostic");
    line.to_string()
}

pub mod real;
pub use real::{real_capture_args, rgba_frame_bytes, PipedEncode};

fn parse_probe(path: &Path, bytes: &[u8]) -> Result<MediaInfo, CaptureError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| CaptureError::MediaProbeFailed {
            path: path.to_string_lossy().to_string(),
            reason: format!("invalid ffprobe json: {error}"),
        })?;
    let streams = value
        .get("streams")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let video = streams
        .iter()
        .find(|stream| stream.get("codec_type").and_then(|v| v.as_str()) == Some("video"))
        .ok_or_else(|| CaptureError::MediaProbeFailed {
            path: path.to_string_lossy().to_string(),
            reason: "no video stream".to_string(),
        })?;
    let has_audio = streams
        .iter()
        .any(|stream| stream.get("codec_type").and_then(|v| v.as_str()) == Some("audio"));
    let (fps_num, fps_den) = parse_ratio(
        video
            .get("r_frame_rate")
            .and_then(|value| value.as_str())
            .unwrap_or("0/1"),
    );
    let duration_ms = value
        .get("format")
        .and_then(|format| format.get("duration"))
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .map(|seconds| (seconds * 1_000.0).round() as u64)
        .unwrap_or(0);
    Ok(MediaInfo {
        codec: video
            .get("codec_name")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_string(),
        width: video
            .get("width")
            .and_then(|value| value.as_u64())
            .unwrap_or(0) as u32,
        height: video
            .get("height")
            .and_then(|value| value.as_u64())
            .unwrap_or(0) as u32,
        fps_num,
        fps_den,
        duration_ms,
        nb_frames: video
            .get("nb_frames")
            .and_then(|value| value.as_str())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0),
        has_audio,
    })
}

fn parse_ratio(value: &str) -> (u32, u32) {
    let mut parts = value.split('/');
    let num = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let den = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1);
    (num, den.max(1))
}

/// A measurable media shape the encoder must satisfy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub segment_seconds: u32,
    pub audio: bool,
    pub audio_sample_hz: u32,
}

impl MediaSpec {
    /// The WP06 reference profile: 1920x1080, 60/1 fps, 5 second segments.
    pub fn hd1080p60() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 12_000,
            segment_seconds: 5,
            audio: true,
            audio_sample_hz: 48_000,
        }
    }

    pub fn segment_ms(&self) -> u64 {
        u64::from(self.segment_seconds) * 1_000
    }

    /// A conservative byte estimate for disk admission before encoding.
    pub fn estimated_segment_bytes(&self) -> u64 {
        (u64::from(self.bitrate_kbps) * 1_000 / 8) * u64::from(self.segment_seconds) * 2
            + 1024 * 1024
    }

    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.width == 0 || self.height == 0 || self.fps == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "media dimensions and fps must be non-zero".to_string(),
            });
        }
        if self.segment_seconds == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: "segment duration must be non-zero".to_string(),
            });
        }
        Ok(())
    }

    /// Fails when `info` is not 1080p60 H.264 — the AC12 oracle.
    pub fn require_hd1080p60(&self, info: &MediaInfo) -> Result<(), CaptureError> {
        if info.codec != "h264" {
            return Err(CaptureError::MediaProfileMismatch {
                reason: format!("codec is {} not h264", info.codec),
            });
        }
        if info.width != self.width || info.height != self.height {
            return Err(CaptureError::MediaProfileMismatch {
                reason: format!(
                    "resolution is {}x{} not {}x{}",
                    info.width, info.height, self.width, self.height
                ),
            });
        }
        if info.fps_num != self.fps || info.fps_den != 1 {
            return Err(CaptureError::MediaProfileMismatch {
                reason: format!(
                    "fps is {}/{} not {}/1",
                    info.fps_num, info.fps_den, self.fps
                ),
            });
        }
        Ok(())
    }
}

/// The measured shape of a media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_ms: u64,
    pub nb_frames: u64,
    pub has_audio: bool,
}

/// The result of decoding a file to null with FFmpeg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeReport {
    pub exit_code: i32,
    pub stderr: String,
}

impl DecodeReport {
    pub fn ok(&self) -> bool {
        self.exit_code == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hd_profile_is_1080p60_and_measures_itself() {
        let spec = MediaSpec::hd1080p60();
        assert!(spec.validate().is_ok());
        assert_eq!(spec.segment_ms(), 5_000);
        assert!(spec.estimated_segment_bytes() > 0);

        let good = MediaInfo {
            codec: "h264".to_string(),
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            duration_ms: 5_000,
            nb_frames: 300,
            has_audio: true,
        };
        assert!(spec.require_hd1080p60(&good).is_ok());

        let mut low_fps = good.clone();
        low_fps.fps_num = 30;
        assert!(matches!(
            spec.require_hd1080p60(&low_fps),
            Err(CaptureError::MediaProfileMismatch { .. })
        ));

        let mut wrong_codec = good.clone();
        wrong_codec.codec = "hevc".to_string();
        assert!(spec.require_hd1080p60(&wrong_codec).is_err());
    }

    #[test]
    fn ratios_parse_and_fall_back() {
        assert_eq!(parse_ratio("60/1"), (60, 1));
        assert_eq!(parse_ratio("30000/1001"), (30000, 1001));
        assert_eq!(parse_ratio("garbage"), (0, 1));
    }

    fn is_pinned(banner: &str) -> bool {
        ffmpeg_major(banner) == Some(PINNED_FFMPEG_MAJOR)
    }

    fn release_banner(major: u32) -> String {
        format!("ffmpeg version {major}.1.2 Copyright (c) 2000-2024 the FFmpeg developers")
    }

    #[test]
    fn a_release_banner_reports_its_major_and_only_8_is_pinned() {
        assert_eq!(ffmpeg_major(&release_banner(8)), Some(8));
        assert_eq!(ffmpeg_major(&release_banner(7)), Some(7));
        assert_eq!(ffmpeg_major(&release_banner(9)), Some(9));
        assert_eq!(ffmpeg_major("ffmpeg version 8.1.2"), Some(8));

        assert!(is_pinned(&release_banner(8)));
        assert!(!is_pinned(&release_banner(7)));
        assert!(!is_pinned(&release_banner(9)));
    }

    #[test]
    fn an_unreadable_banner_is_refused_rather_than_assumed_pinned() {
        for banner in ["", "   ", "no version here", "8.1.2", "version 8.1.2"] {
            assert_eq!(ffmpeg_major(banner), None, "{banner:?} must not parse");
            assert!(!is_pinned(banner), "{banner:?} must not be accepted");
        }
    }

    #[test]
    fn another_program_is_not_mistaken_for_the_pinned_ffmpeg() {
        // `curl 8.1.1` parses as major 8 under a scan-the-tokens rule, so the
        // banner identity is what actually rejects it.
        assert!(!is_pinned(
            "curl 8.1.1 (x86_64-pc-windows-msvc) libcurl/8.1.1"
        ));
        assert!(!is_pinned("Python 3.11.5"));
        assert!(!is_pinned("ffprobe version 8.1.2 Copyright (c) 2000-2024"));
        assert!(!is_pinned("ffmpeg 8.1.2"));
    }

    #[test]
    fn a_git_build_reports_no_release_number_and_is_refused() {
        let git = "ffmpeg version N-108022-g7bf5f4c Copyright (c) 2000-2024";
        assert_eq!(ffmpeg_major(git), None);
        assert!(
            !is_pinned(git),
            "a git build proves no major, so it is refused"
        );
    }

    // --- encoder selection: an advertised name is not a usable encoder ---

    fn advertised(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    /// The defect, restated as the number a caller used to be handed: an
    /// unreadable list still produced `"libx264"`, a name nobody had checked.
    /// The list being empty is now an error, and its message carries the
    /// evidence so "could not be read" is not confused with "held no H.264".
    #[test]
    fn an_absent_encoder_list_is_an_error_not_a_guess() {
        for list in [Vec::new(), advertised(&["h264_qsv", "mpeg4", "libx265"])] {
            let error = choose_h264_encoder(&list, Err("never probed".to_string()))
                .expect_err("no usable H.264 encoder is not a choice");
            assert!(matches!(error, CaptureError::EncoderUnavailable { .. }));
            let message = error.to_string();
            assert!(
                message.contains("advertised"),
                "the message must report what was actually seen: {message}"
            );
            for candidate in H264_CANDIDATES {
                assert!(
                    !message.contains(candidate.0),
                    "{candidate:?} must not be offered when it was not advertised"
                );
            }
        }
    }

    /// The shim's "nothing" value must be a name no build has, or it becomes
    /// the guess all over again. `-c:v ""` fails at once, so this is fail-closed.
    #[test]
    fn the_nothing_value_is_not_an_encoder_name() {
        assert_eq!(NO_H264_ENCODER, "");
        for &(name, _) in H264_CANDIDATES {
            assert_ne!(NO_H264_ENCODER, name);
        }
    }

    /// A machine with no NVIDIA GPU still has `h264_nvenc` in its FFmpeg build.
    /// With the probe failing, hardware must be dropped in favour of the
    /// software encoder *and the reason recorded* — the old code returned NVENC
    /// here and every encode failed at run time.
    #[test]
    fn an_unusable_hardware_encoder_becomes_a_reported_software_downgrade() {
        let choice = choose_h264_encoder(
            &advertised(&["h264_nvenc", "libx264"]),
            Err("Cannot load library nvcuda.dll".to_string()),
        )
        .expect("libx264 is advertised and needs no device");
        assert_eq!(choice.name, "libx264");
        assert!(!choice.hardware);
        let reason = choice.reason.expect("a downgrade must say why");
        assert!(reason.contains("h264_nvenc"), "{reason}");
        assert!(reason.contains("nvcuda"), "{reason}");
    }

    /// Hardware that passes its probe is still preferred, and nothing was
    /// dropped, so there is no reason to invent.
    #[test]
    fn a_probed_hardware_encoder_wins_with_no_downgrade() {
        let choice = choose_h264_encoder(&advertised(&["libx264", "h264_nvenc"]), Ok(()))
            .expect("the probe cleared NVENC");
        assert_eq!(choice.name, "h264_nvenc");
        assert!(choice.hardware);
        assert_eq!(choice.reason, None);
    }

    /// A software-only machine is a labelled software choice, not a downgrade:
    /// nothing was offered up and taken away, so claiming one would be a lie
    /// about what happened.
    #[test]
    fn software_only_is_a_labelled_choice_not_a_downgrade() {
        let choice = choose_h264_encoder(
            &advertised(&["libx264"]),
            Err("h264_nvenc was not advertised".to_string()),
        )
        .expect("libx264 needs no device");
        assert_eq!(choice.name, "libx264");
        assert!(!choice.hardware);
        assert_eq!(choice.reason, None);
    }

    /// NVENC advertised and unusable, with no software fallback: there is
    /// nothing left to offer, so it is an error rather than a silent drop to a
    /// name FFmpeg never reported.
    #[test]
    fn an_unusable_hardware_encoder_with_no_fallback_is_refused() {
        assert!(matches!(
            choose_h264_encoder(
                &advertised(&["h264_nvenc"]),
                Err("no CUDA device".to_string())
            ),
            Err(CaptureError::EncoderUnavailable { .. })
        ));
    }
}
