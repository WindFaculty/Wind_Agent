//! The real-input side of the encoder port: captured RGBA frames in, real
//! H.264/AAC MP4 out (FND-05, ARCHITECTURE.md invariant 9).
//!
//! super::encode_motion_clip generates its own test pattern and needs no
//! device. This module takes frames the capture actually produced, streams them
//! into the pinned FFmpeg on stdin, and hands back whatever fprobe measures.
//! It never generates anything: zero frames is an error, not a fallback.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use crate::error::CaptureError;
use crate::media::{first_error, first_line, FFmpegTool, MediaInfo, MediaSpec};

/// Byte length of one tightly packed RGBA frame of `size`. FFmpeg's `rawvideo`
/// demuxer counts in exactly these bytes, so a mismatch shifts the whole stream.
pub const fn rgba_frame_bytes(size: (u32, u32)) -> usize {
    size.0 as usize * size.1 as usize * 4
}

/// Build the argv that encodes real RGBA frames arriving on stdin, optionally
/// muxed with a real WAV.
///
/// This is deliberately a pure function of its arguments: it is the only place
/// that names the real input, so a test can assert the synthetic generators
/// (`testsrc2`, `sine`, `lavfi`) never appear here.
pub fn real_capture_args(
    spec: &MediaSpec,
    size: (u32, u32),
    duration_ms: u64,
    encoder: &str,
    audio: Option<&Path>,
    out: &Path,
) -> Vec<String> {
    let duration = format!("{:.3}", duration_ms as f64 / 1_000.0);
    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-v".to_string(),
        "error".to_string(),
        // The real video source: raw RGBA on stdin, at the size the capture
        // actually produced.
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pixel_format".to_string(),
        "rgba".to_string(),
        "-video_size".to_string(),
        format!("{}x{}", size.0, size.1),
        "-framerate".to_string(),
        spec.fps.to_string(),
        "-i".to_string(),
        "pipe:0".to_string(),
    ];
    if let Some(wav) = audio {
        args.extend(["-i".to_string(), wav.to_string_lossy().to_string()]);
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
        // Constant frame rate. A change-driven source does not deliver exactly
        // `fps` frames per second, so this is what makes the output a real CFR
        // H.264 stream at the profile rate.
        "-r".to_string(),
        spec.fps.to_string(),
        "-g".to_string(),
        (spec.fps * 2).to_string(),
    ]);
    if spec.audio && audio.is_some() {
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
    args
}

/// Take the child's pipes and start draining them concurrently.
///
/// A Windows pipe buffer is 64 KiB. If the parent writes frames to the child's
/// stdin while the child is blocked writing its own diagnostics into a 64 KiB
/// buffer that nobody is reading, both sides wait forever. Draining stdout and
/// stderr on their own threads for the whole life of the child is the only
/// correct answer, and it is the bug this type exists to prevent — see
/// `docs/audit/README.md` and the `PipeDrain` precedent in
/// `wind-integration-blender/src/scripting.rs`.
struct PipeDrain {
    stdout: JoinHandle<std::io::Result<String>>,
    stderr: JoinHandle<std::io::Result<String>>,
}

impl PipeDrain {
    fn start(child: &mut Child) -> Option<Self> {
        Some(Self {
            stdout: spawn_reader(child.stdout.take()?),
            stderr: spawn_reader(child.stderr.take()?),
        })
    }

    /// Block until both pipes reach EOF. Consuming `self` is deliberate: the
    /// abort paths drop it instead, which detaches the reader threads rather
    /// than blocking on a writer that may outlive us.
    fn join(self) -> (String, String) {
        (collect(self.stdout), collect(self.stderr))
    }
}

fn spawn_reader<R: Read + Send + 'static>(pipe: R) -> JoinHandle<std::io::Result<String>> {
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let mut pipe = pipe;
        pipe.read_to_end(&mut raw)?;
        Ok(String::from_utf8_lossy(&raw).to_string())
    })
}

fn collect(reader: JoinHandle<std::io::Result<String>>) -> String {
    match reader.join() {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => format!("<unreadable encoder output: {error}>"),
        Err(_) => "<encoder output reader panicked>".to_string(),
    }
}

/// What one real-input encode produced. Every number here is measured, never
/// requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipedEncode {
    /// The `ffprobe`-measured output shape.
    pub info: MediaInfo,
    pub frames_written: u64,
    pub bytes_written: u64,
}

impl PipedEncode {
    /// True when the captured resolution matches the declared profile. The
    /// real path never rescales, so a 1440p monitor recorded under a 1080p60
    /// profile reports `false` here instead of quietly claiming conformance.
    pub fn matches_profile(&self, spec: &MediaSpec) -> bool {
        self.info.width == spec.width
            && self.info.height == spec.height
            && self.info.fps_num == spec.fps
            && self.info.fps_den == 1
    }
}

impl FFmpegTool {
    /// Encode real captured frames, streamed into the pinned FFmpeg on stdin.
    ///
    /// `next_frame` is called until it returns `None`, which is the single
    /// signal that the stream is finished; each value must be exactly one
    /// tightly packed RGBA frame of `size`. `audio`, when given, must be a WAV
    /// the caller already finished writing.
    ///
    /// Three rules this function will not bend:
    ///
    /// 1. The child's stdout and stderr are drained on their own threads for
    ///    the whole run (see [`PipeDrain`]).
    /// 2. Zero frames is an error and the partial output is removed. There is
    ///    no fallback to a generated pattern.
    /// 3. The result is whatever `ffprobe` measures, not what the caller hoped.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_from_frames(
        &self,
        spec: &MediaSpec,
        size: (u32, u32),
        duration_ms: u64,
        encoder: &str,
        audio: Option<&Path>,
        out: &Path,
        next_frame: &mut dyn FnMut() -> Option<Vec<u8>>,
    ) -> Result<PipedEncode, CaptureError> {
        spec.validate()?;
        let expected = rgba_frame_bytes(size);
        if expected == 0 {
            return Err(CaptureError::InvalidProfile {
                reason: format!("capture size {}x{} carries no pixels", size.0, size.1),
            });
        }
        if audio.is_some() && !spec.audio {
            return Err(CaptureError::InvalidProfile {
                reason: "an audio input was supplied but the profile declares no audio".to_string(),
            });
        }

        let args = real_capture_args(spec, size, duration_ms, encoder, audio, out);
        let mut child = Command::new(&self.ffmpeg)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                CaptureError::FFmpegUnavailable(format!("{}: {error}", self.ffmpeg.display()))
            })?;

        let drain = PipeDrain::start(&mut child);
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| CaptureError::MediaCommandFailed {
                command: format!("{} encode", self.ffmpeg.display()),
                reason: "the encoder child was spawned without a stdin pipe".to_string(),
            })?;

        let mut frames_written: u64 = 0;
        let mut bytes_written: u64 = 0;
        let mut write_error: Option<CaptureError> = None;
        while let Some(frame) = next_frame() {
            if frame.len() != expected {
                write_error = Some(CaptureError::MediaProfileMismatch {
                    reason: format!(
                        "a frame carried {} bytes, the {size:?} rawvideo input needs {expected}",
                        frame.len()
                    ),
                });
                break;
            }
            if let Err(error) = stdin.write_all(&frame) {
                // The child died or closed stdin. Its own diagnostic, drained
                // below, is the useful part; this is only the symptom.
                write_error = Some(CaptureError::MediaCommandFailed {
                    command: format!("{} encode", self.ffmpeg.display()),
                    reason: format!("writing frame {frames_written}: {error}"),
                });
                break;
            }
            frames_written += 1;
            bytes_written += frame.len() as u64;
        }

        // Closing stdin is what makes FFmpeg finalise the file.
        drop(stdin);
        let status = child
            .wait()
            .map_err(|error| CaptureError::MediaCommandFailed {
                command: format!("{} encode", self.ffmpeg.display()),
                reason: error.to_string(),
            })?;
        let (stdout, stderr) = drain.map(PipeDrain::join).unwrap_or_default();

        if let Some(error) = write_error {
            let _ = std::fs::remove_file(out);
            return Err(error);
        }
        if !status.success() {
            let _ = std::fs::remove_file(out);
            return Err(CaptureError::MediaCommandFailed {
                command: format!("{} encode", self.ffmpeg.display()),
                reason: if stderr.trim().is_empty() {
                    first_line(stdout.as_bytes())
                } else {
                    first_error(stderr.as_bytes())
                },
            });
        }
        if frames_written == 0 {
            // The whole point: no real frames means no file, not a test pattern.
            let _ = std::fs::remove_file(out);
            return Err(CaptureError::MediaCommandFailed {
                command: format!("{} encode", self.ffmpeg.display()),
                reason: "no real frames were captured, so nothing was encoded".to_string(),
            });
        }

        let info = match self.probe(out) {
            Ok(info) => info,
            Err(error) => {
                let _ = std::fs::remove_file(out);
                return Err(error);
            }
        };
        Ok(PipedEncode {
            info,
            frames_written,
            bytes_written,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaInfo;
    use std::path::Path;

    // --- real input path (WGC frames + WASAPI audio) ---

    /// A child that writes far more to **stderr** than a 64 KiB Windows pipe
    /// buffer holds. If nothing drains it, the child blocks and this test hangs
    /// — which is exactly the bug the drain exists for.
    fn noisy_child() -> (String, Vec<String>) {
        #[cfg(windows)]
        {
            // `1>&2` sends echo's stdout to stderr: the pipe under test.
            (
                "cmd".to_string(),
                vec![
                    "/C".to_string(),
                    "for /L %i in (1,1,20000) do @echo 01234567890123456789012345678901 1>&2"
                        .to_string(),
                ],
            )
        }
        #[cfg(not(windows))]
        {
            (
                "sh".to_string(),
                vec![
                    "-c".to_string(),
                    "i=0; while [ $i -lt 20000 ]; do echo 01234567890123456789012345678901 >&2; i=$((i+1)); done"
                        .to_string(),
                ],
            )
        }
    }

    #[test]
    fn the_drain_reads_a_child_that_writes_past_the_64_kib_pipe_buffer() {
        let (program, args) = noisy_child();
        let mut child = Command::new(&program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn the noisy child");

        // Started before the wait, drained for its whole life: this ordering is
        // the whole fix. Joining afterwards merely collects what it read.
        let drain = PipeDrain::start(&mut child).expect("the child has both pipes");
        let status = child.wait().expect("reap the noisy child");
        let (_stdout, stderr) = PipeDrain::join(drain);

        assert!(status.success(), "{program} should have run to completion");
        assert!(
            stderr.len() > 64 * 1024,
            "only {} bytes came back: a 64 KiB pipe buffer that was never drained \
             would have truncated here instead of hanging",
            stderr.len()
        );
    }

    #[test]
    fn the_real_input_args_name_a_device_and_never_a_generator() {
        let spec = MediaSpec::hd1080p60();
        let args = real_capture_args(
            &spec,
            (1_920, 1_080),
            5_000,
            "libx264",
            None,
            Path::new("seg-000001.mp4"),
        );
        let joined = args.join(" ");

        for generator in ["testsrc2", "sine=", "lavfi"] {
            assert!(
                !joined.contains(generator),
                "the real input path must not name the synthetic generator {generator:?}: {joined}"
            );
        }
        assert!(joined.contains("-f rawvideo"), "{joined}");
        assert!(joined.contains("-pixel_format rgba"), "{joined}");
        assert!(joined.contains("pipe:0"), "{joined}");
        assert!(joined.contains("-video_size 1920x1080"), "{joined}");
        assert!(joined.contains("seg-000001.mp4"), "{joined}");
    }

    #[test]
    fn the_real_input_args_carry_the_measured_capture_size_not_the_profile_size() {
        let spec = MediaSpec::hd1080p60();
        let args = real_capture_args(
            &spec,
            (2_560, 1_600),
            5_000,
            "h264_nvenc",
            None,
            Path::new("out.mp4"),
        );
        let joined = args.join(" ");
        assert!(
            joined.contains("-video_size 2560x1600"),
            "the demuxer must be told the real surface: {joined}"
        );
        assert!(
            !joined.contains("-video_size 1920x1080"),
            "the profile size is not the capture size: {joined}"
        );
        // No scaling is invented; conformance is reported, not faked.
        assert!(!joined.contains("-vf"), "{joined}");
        assert!(!joined.contains("scale="), "{joined}");
    }

    #[test]
    fn an_audio_input_is_requested_only_when_a_real_wav_exists() {
        let spec = MediaSpec::hd1080p60();
        let out = Path::new("out.mp4");
        let silent = real_capture_args(&spec, (640, 480), 1_000, "libx264", None, out);
        assert!(
            !silent.join(" ").contains("-c:a"),
            "no audio track without audio"
        );
        assert_eq!(silent.iter().filter(|arg| *arg == "-i").count(), 1);

        let with_audio = real_capture_args(
            &spec,
            (640, 480),
            1_000,
            "libx264",
            Some(Path::new("mic.wav")),
            out,
        );
        let joined = with_audio.join(" ");
        assert!(joined.contains("mic.wav"), "{joined}");
        assert!(joined.contains("-c:a aac"), "{joined}");
        assert_eq!(with_audio.iter().filter(|arg| *arg == "-i").count(), 2);
    }

    #[test]
    fn a_rgba_frame_is_exactly_four_bytes_per_pixel() {
        assert_eq!(rgba_frame_bytes((1_920, 1_080)), 1_920 * 1_080 * 4);
        assert_eq!(rgba_frame_bytes((64, 64)), 16_384);
        assert_eq!(rgba_frame_bytes((0, 1080)), 0);
    }

    #[test]
    fn conformance_is_reported_and_never_assumed() {
        let spec = MediaSpec::hd1080p60();
        let mut encode = PipedEncode {
            info: MediaInfo {
                codec: "h264".to_string(),
                width: 2_560,
                height: 1_600,
                fps_num: 60,
                fps_den: 1,
                duration_ms: 5_000,
                nb_frames: 300,
                has_audio: true,
            },
            frames_written: 300,
            bytes_written: 1_000,
        };
        assert!(
            !encode.matches_profile(&spec),
            "a 1440p capture under a 1080p60 profile must not read as conforming"
        );
        encode.info.width = spec.width;
        encode.info.height = spec.height;
        assert!(encode.matches_profile(&spec));
    }

    /// The real path, driven by real bytes, must produce a real file. This is
    /// the anti-fallback guard with teeth: the pixels are generated here, but
    /// they go through the *same* pipe the capture uses, so a silent
    /// reintroduced test pattern would still show up as a measured shape.
    #[test]
    fn a_piped_encode_produces_a_decodable_mp4_from_the_rawvideo_input() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("real.mp4");
        let spec = MediaSpec::hd1080p60();
        let size = (320u32, 240u32);
        let mut served = 0u32;
        let encode = tool
            .encode_from_frames(
                &spec,
                size,
                1_000,
                &tool.select_h264_encoder(),
                None,
                &out,
                &mut || {
                    if served >= 30 {
                        return None;
                    }
                    served += 1;
                    // A moving ramp, so the encoder has real motion to spend
                    // bits on and the file is not a still.
                    let mut pixels = vec![0u8; rgba_frame_bytes(size)];
                    for x in 0..size.0 {
                        for y in 0..size.1 {
                            let at = ((y * size.0 + x) * 4) as usize;
                            pixels[at] = (x + served) as u8;
                            pixels[at + 1] = y as u8;
                            pixels[at + 2] = served as u8;
                            pixels[at + 3] = 0xFF;
                        }
                    }
                    Some(pixels)
                },
            )
            .expect("the real pipe path encodes");

        assert_eq!(encode.frames_written, 30);
        assert_eq!(encode.bytes_written, 30 * rgba_frame_bytes(size) as u64);
        assert_eq!(
            encode.info.codec, "h264",
            "real H.264, not a renamed container"
        );
        assert_eq!(encode.info.width, size.0);
        assert_eq!(encode.info.height, size.1);
        assert!(!encode.info.has_audio, "no audio was supplied");
        assert!(
            tool.decode_oracle(&out)
                .expect("run the decode oracle")
                .ok(),
            "the published bytes must decode"
        );
        assert!(
            !encode.matches_profile(&spec),
            "320x240 is not the 1080p60 profile"
        );
    }

    /// Zero frames must fail and leave no file behind. If a synthetic pattern
    /// were ever reintroduced as a fallback, this returns `Ok` and goes green
    /// on a file that claims to be a recording — so it is the canary.
    #[test]
    fn a_capture_that_delivered_no_frames_is_refused_and_publishes_nothing() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nothing.mp4");

        let refused = tool.encode_from_frames(
            &MediaSpec::hd1080p60(),
            (320, 240),
            1_000,
            &tool.select_h264_encoder(),
            None,
            &out,
            &mut || None,
        );
        assert!(
            matches!(refused, Err(CaptureError::MediaCommandFailed { .. })),
            "no frames must be an error, never a generated pattern: {refused:?}"
        );
        assert!(
            !out.exists(),
            "a failed capture must not leave a file that reads as a recording"
        );
    }

    #[test]
    fn a_frame_that_does_not_match_the_declared_size_is_refused() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("mismatched.mp4");

        let refused = tool.encode_from_frames(
            &MediaSpec::hd1080p60(),
            (320, 240),
            1_000,
            &tool.select_h264_encoder(),
            None,
            &out,
            &mut || Some(vec![0u8; 10]),
        );
        assert!(
            matches!(refused, Err(CaptureError::MediaProfileMismatch { .. })),
            "a short frame would shift the rawvideo stream: {refused:?}"
        );
        assert!(!out.exists());
    }

    #[test]
    fn a_zero_sized_capture_is_refused_before_a_child_is_spawned() {
        let tool = FFmpegTool::discover().expect("pinned ffmpeg on PATH");
        let dir = tempfile::tempdir().unwrap();
        let refused = tool.encode_from_frames(
            &MediaSpec::hd1080p60(),
            (0, 240),
            1_000,
            "libx264",
            None,
            &dir.path().join("zero.mp4"),
            &mut || None,
        );
        assert!(matches!(refused, Err(CaptureError::InvalidProfile { .. })));
    }
}
