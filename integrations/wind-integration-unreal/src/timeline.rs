//! Shot timeline, per-shot dirty rebuild and FFmpeg master export (WP11.5).
//!
//! FILM-ACCEPT-01 only re-renders what changed. [`ShotTimeline`] tracks each
//! shot's clip and a dirty flag; [`render_timeline`] re-encodes dirty or missing
//! shots and reuses every clean clip. [`MasterEncoder`] remuxes the per-shot
//! clips with the FFmpeg concat demuxer (`-c copy`) and verifies the result with
//! the external `ffmpeg -f null -` decode oracle.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::checksum::sha256_file;
use crate::error::UnrealError;
use crate::render::{
    resume_shot_render, FrameRange, FrameRenderer, RenderSettings, ShotRenderPlan,
};

/// One shot on the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotTimelineEntry {
    pub shot_id: String,
    pub revision: u32,
    pub frame_range: FrameRange,
    pub clip_path: PathBuf,
    pub clip_sha256: Option<String>,
    pub dirty: bool,
}

impl ShotTimelineEntry {
    pub fn new(
        shot_id: impl Into<String>,
        revision: u32,
        frame_range: FrameRange,
        clip_path: PathBuf,
    ) -> Self {
        Self {
            shot_id: shot_id.into(),
            revision,
            frame_range,
            clip_path,
            clip_sha256: None,
            dirty: true,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.clip_sha256 = None;
    }

    pub fn plan(
        &self,
        settings: &RenderSettings,
        frame_root: &Path,
    ) -> Result<ShotRenderPlan, UnrealError> {
        ShotRenderPlan::new(
            self.shot_id.clone(),
            self.revision,
            self.frame_range,
            settings.clone(),
            frame_root.join(&self.shot_id),
        )
    }
}

/// The ordered shots of one film timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotTimeline {
    pub timeline_id: String,
    pub settings: RenderSettings,
    shots: Vec<ShotTimelineEntry>,
}

impl ShotTimeline {
    pub fn new(
        timeline_id: impl Into<String>,
        settings: RenderSettings,
    ) -> Result<Self, UnrealError> {
        settings.validate()?;
        Ok(Self {
            timeline_id: timeline_id.into(),
            settings,
            shots: Vec::new(),
        })
    }

    pub fn add_shot(&mut self, entry: ShotTimelineEntry) -> Result<(), UnrealError> {
        if self.shots.iter().any(|shot| shot.shot_id == entry.shot_id) {
            return Err(UnrealError::Invalid(format!(
                "timeline {} already has shot {}",
                self.timeline_id, entry.shot_id
            )));
        }
        self.shots.push(entry);
        Ok(())
    }

    pub fn shots(&self) -> &[ShotTimelineEntry] {
        &self.shots
    }

    pub fn shot(&self, shot_id: &str) -> Option<&ShotTimelineEntry> {
        self.shots.iter().find(|shot| shot.shot_id == shot_id)
    }

    pub fn shot_mut(&mut self, shot_id: &str) -> Option<&mut ShotTimelineEntry> {
        self.shots.iter_mut().find(|shot| shot.shot_id == shot_id)
    }

    /// Mark exactly one shot dirty because an asset it uses changed.
    pub fn mark_asset_changed(&mut self, shot_id: &str) -> Result<(), UnrealError> {
        match self.shot_mut(shot_id) {
            Some(shot) => {
                shot.mark_dirty();
                Ok(())
            }
            None => Err(UnrealError::Invalid(format!(
                "timeline {} has no shot {shot_id}",
                self.timeline_id
            ))),
        }
    }

    pub fn dirty_shots(&self) -> Vec<String> {
        self.shots
            .iter()
            .filter(|shot| shot.dirty)
            .map(|shot| shot.shot_id.clone())
            .collect()
    }

    pub fn total_frames(&self) -> u32 {
        self.shots.iter().map(|shot| shot.frame_range.len()).sum()
    }

    pub fn total_duration_ms(&self) -> u64 {
        self.settings.duration_ms(self.total_frames())
    }
}

/// The encoded clip of one shot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotClipInfo {
    pub shot_id: String,
    pub revision: u32,
    pub path: String,
    pub frames: u32,
    pub duration_ms: u64,
    pub sha256: String,
}

/// A port that renders one shot's clip (frames first, then encode).
pub trait ShotClipRenderer {
    fn render_shot(
        &mut self,
        plan: &ShotRenderPlan,
        out: &Path,
    ) -> Result<ShotClipInfo, UnrealError>;
}

/// Which clips were re-rendered and which were reused by a timeline pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRenderReport {
    pub rendered: Vec<String>,
    pub reused: Vec<String>,
    pub clips: Vec<ShotClipInfo>,
}

/// Render the timeline: dirty/missing shots are rendered, clean ones reused.
pub fn render_timeline<C: ShotClipRenderer>(
    timeline: &mut ShotTimeline,
    frame_root: &Path,
    renderer: &mut C,
) -> Result<TimelineRenderReport, UnrealError> {
    let settings = timeline.settings.clone();
    let mut report = TimelineRenderReport {
        rendered: Vec::new(),
        reused: Vec::new(),
        clips: Vec::new(),
    };

    for entry in timeline.shots.iter_mut() {
        let plan = entry.plan(&settings, frame_root)?;
        let needs_render = entry.dirty || entry.clip_sha256.is_none() || !entry.clip_path.is_file();
        if needs_render {
            let info = renderer.render_shot(&plan, &entry.clip_path)?;
            entry.clip_sha256 = Some(info.sha256.clone());
            entry.dirty = false;
            report.rendered.push(entry.shot_id.clone());
            report.clips.push(info);
        } else {
            let sha256 = match &entry.clip_sha256 {
                Some(sha) => sha.clone(),
                None => sha256_file(&entry.clip_path)?,
            };
            report.reused.push(entry.shot_id.clone());
            report.clips.push(ShotClipInfo {
                shot_id: entry.shot_id.clone(),
                revision: entry.revision,
                path: entry.clip_path.display().to_string(),
                frames: entry.frame_range.len(),
                duration_ms: settings.duration_ms(entry.frame_range.len()),
                sha256,
            });
        }
    }

    Ok(report)
}

/// A shot clip renderer that exports the frame sequence, then encodes it.
#[derive(Debug, Clone)]
pub struct FrameSequenceClipRenderer<R: FrameRenderer> {
    encoder: MasterEncoder,
    inner: R,
}

impl<R: FrameRenderer> FrameSequenceClipRenderer<R> {
    pub fn new(encoder: MasterEncoder, inner: R) -> Self {
        Self { encoder, inner }
    }

    pub fn inner(&self) -> &R {
        &self.inner
    }
}

impl<R: FrameRenderer> ShotClipRenderer for FrameSequenceClipRenderer<R> {
    fn render_shot(
        &mut self,
        plan: &ShotRenderPlan,
        out: &Path,
    ) -> Result<ShotClipInfo, UnrealError> {
        let _ = resume_shot_render(plan, &mut self.inner)?;
        self.encoder.encode_frames(plan, out)?;
        let sha256 = sha256_file(out)?;
        Ok(ShotClipInfo {
            shot_id: plan.shot_id.clone(),
            revision: plan.revision,
            path: out.display().to_string(),
            frames: plan.frame_range.len(),
            duration_ms: plan.settings.duration_ms(plan.frame_range.len()),
            sha256,
        })
    }
}

/// The external decode oracle result.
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

/// The pinned FFmpeg binary pair used to encode and remux the master.
#[derive(Debug, Clone)]
pub struct MasterEncoder {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl MasterEncoder {
    /// Locate FFmpeg from `WIND_FFMPEG`/`WIND_FFPROBE` or the `PATH`.
    pub fn discover() -> Result<Self, UnrealError> {
        let ffmpeg = std::env::var_os("WIND_FFMPEG")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));
        let ffprobe = std::env::var_os("WIND_FFPROBE")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("ffprobe"));
        let output = run(&ffmpeg, &["-version".to_string()])?;
        if !output.status.success() {
            return Err(UnrealError::Media {
                command: format!("{} -version", ffmpeg.display()),
                reason: first_error(&output.stderr),
            });
        }
        Ok(Self { ffmpeg, ffprobe })
    }

    pub fn ffmpeg_path(&self) -> &Path {
        &self.ffmpeg
    }

    /// Encode a rendered frame sequence into an H.264 MP4 clip.
    pub fn encode_frames(&self, plan: &ShotRenderPlan, out: &Path) -> Result<(), UnrealError> {
        let pattern = plan.frame_pattern();
        let duration = format!(
            "{:.3}",
            f64::from(plan.frame_range.len()) / f64::from(plan.settings.fps.max(1))
        );
        let args = vec![
            "-y".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-framerate".to_string(),
            plan.settings.fps.to_string(),
            "-start_number".to_string(),
            plan.frame_range.start.to_string(),
            "-i".to_string(),
            pattern,
            "-vf".to_string(),
            format!(
                "scale={}:{}:flags=neighbor,format=yuv420p",
                plan.settings.width, plan.settings.height
            ),
            "-c:v".to_string(),
            "libx264".to_string(),
            "-preset".to_string(),
            "ultrafast".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-r".to_string(),
            plan.settings.fps.to_string(),
            "-t".to_string(),
            duration,
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            out.to_string_lossy().to_string(),
        ];
        run_checked(&self.ffmpeg, &args, "encode")
    }

    /// Remux finalized clips into a master with the concat demuxer (`-c copy`).
    pub fn concat_copy(
        &self,
        sources: &[PathBuf],
        list_file: &Path,
        out: &Path,
    ) -> Result<(), UnrealError> {
        if sources.is_empty() {
            return Err(UnrealError::Media {
                command: "concat".to_string(),
                reason: "no clips to remux".to_string(),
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
        std::fs::write(list_file, list).map_err(|error| UnrealError::Io {
            message: format!("cannot write {}: {error}", list_file.display()),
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
        run_checked(&self.ffmpeg, &args, "concat")
    }

    /// Measured duration of a media file in milliseconds.
    pub fn probe_duration_ms(&self, path: &Path) -> Result<u64, UnrealError> {
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_entries".to_string(),
            "format=duration".to_string(),
            "-of".to_string(),
            "default=noprint_wrappers=1:nokey=1".to_string(),
            path.to_string_lossy().to_string(),
        ];
        let output = run(&self.ffprobe, &args).map_err(|error| UnrealError::Media {
            command: format!("{} probe", self.ffprobe.display()),
            reason: error.to_string(),
        })?;
        if !output.status.success() {
            return Err(UnrealError::Media {
                command: format!("{} probe", self.ffprobe.display()),
                reason: first_error(&output.stderr),
            });
        }
        let seconds: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap_or(0.0);
        Ok((seconds * 1_000.0).round() as u64)
    }

    /// The external decode oracle: decode the whole file to null.
    pub fn decode_oracle(&self, path: &Path) -> Result<DecodeReport, UnrealError> {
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
}

fn run(program: &Path, args: &[String]) -> Result<std::process::Output, UnrealError> {
    Command::new(program)
        .args(args)
        .output()
        .map_err(|error| UnrealError::Media {
            command: program.display().to_string(),
            reason: error.to_string(),
        })
}

fn run_checked(program: &Path, args: &[String], label: &str) -> Result<(), UnrealError> {
    let output = run(program, args)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(UnrealError::Media {
            command: format!("{} {label}", program.display()),
            reason: first_error(&output.stderr),
        })
    }
}

fn first_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no diagnostic")
        .to_string()
}
