//! Native encoder/muxer bridge over a pinned FFmpeg (WP06, FND-05, AC12).
//!
//! The capture contract treats media generation as a port. This module is the
//! real implementation behind that port: it locates the pinned external FFmpeg
//! build (8.1.2 on the reference machine), generates a real moving 1080p60
//! H.264/AAC source, remuxes finalized segments into a master with the concat
//! demuxer, and — the point of FND-05 — verifies its own output with an
//! *external* oracle (`ffprobe` + `ffmpeg -f null -`). Nothing here renames an
//! internal framing container to `.mp4`; the bytes are produced by FFmpeg's
//! muxer and validated by FFmpeg's decoder.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

/// The FFmpeg major version the reference machine pins (gyan.dev 8.1.2).
pub const PINNED_FFMPEG_MAJOR: u32 = 8;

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

fn first_line(bytes: &[u8]) -> String {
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
    /// explicitly when the binary cannot be executed.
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
        self.version
            .split_whitespace()
            .find_map(|token| token.split('.').next()?.parse::<u32>().ok())
    }

    /// The encoder names FFmpeg advertises.
    pub fn encoders(&self) -> Vec<String> {
        let args = vec!["-hide_banner".to_string(), "-encoders".to_string()];
        let Ok(output) = run(&self.ffmpeg, &args) else {
            return Vec::new();
        };
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .map(str::to_string)
            .collect()
    }

    /// Prefer the proven hardware NVENC H.264 path, fall back to libx264.
    pub fn select_h264_encoder(&self) -> String {
        let encoders = self.encoders();
        if encoders.iter().any(|name| name == "h264_nvenc") {
            "h264_nvenc".to_string()
        } else {
            "libx264".to_string()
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

fn first_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no diagnostic");
    line.to_string()
}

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
}
