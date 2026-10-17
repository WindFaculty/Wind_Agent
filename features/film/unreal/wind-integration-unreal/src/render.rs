//! Movie Render Queue frame export and AC21 crash resume (WP11.4).
//!
//! A shot renders an inclusive frame range to a PNG/EXR sequence. When the
//! render is interrupted — editor crash, GPU reset, host restart — the resume
//! path scans the frames already on disk, verifies the contiguous prefix and
//! renders *only* the missing ranges. It never asks any upstream provider to
//! recreate an asset: `ShotRenderReport::asset_creations` is always zero.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::discovery::UnrealInstall;
use crate::error::UnrealError;

/// An inclusive frame range (`start..=end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameRange {
    pub start: u32,
    pub end: u32,
}

impl FrameRange {
    pub fn new(start: u32, end: u32) -> Result<Self, UnrealError> {
        if end < start {
            Err(UnrealError::Invalid(format!(
                "frame range {start}..{end} ends before it starts"
            )))
        } else {
            Ok(Self { start, end })
        }
    }

    /// Number of frames in the range (always >= 1).
    pub fn len(&self) -> u32 {
        self.end - self.start + 1
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn contains(&self, frame: u32) -> bool {
        (self.start..=self.end).contains(&frame)
    }

    pub fn frames(&self) -> impl Iterator<Item = u32> {
        self.start..=self.end
    }

    /// The frames present from `start` with no gap, in order.
    pub fn contiguous_prefix(&self, existing: &BTreeSet<u32>) -> Vec<u32> {
        let mut prefix = Vec::new();
        for frame in self.frames() {
            if existing.contains(&frame) {
                prefix.push(frame);
            } else {
                break;
            }
        }
        prefix
    }

    /// Every missing frame grouped into maximal contiguous ranges.
    pub fn missing(&self, existing: &BTreeSet<u32>) -> Vec<FrameRange> {
        let mut ranges = Vec::new();
        let mut current: Option<FrameRange> = None;
        for frame in self.frames() {
            if existing.contains(&frame) {
                if let Some(range) = current.take() {
                    ranges.push(range);
                }
            } else {
                current = match current {
                    Some(range) => Some(FrameRange {
                        start: range.start,
                        end: frame,
                    }),
                    None => Some(FrameRange {
                        start: frame,
                        end: frame,
                    }),
                };
            }
        }
        if let Some(range) = current {
            ranges.push(range);
        }
        ranges
    }
}

/// The measurable render profile the master must satisfy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Frame sequence format (`png`/`exr`).
    pub output_format: String,
    /// Master encode codec (`h264`).
    pub encoder: String,
}

impl RenderSettings {
    /// The FILM-ACCEPT-01 output: 1920x1080 at 60 fps.
    pub fn hd1080p60() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            output_format: "png".to_string(),
            encoder: "h264".to_string(),
        }
    }

    pub fn duration_ms(&self, frames: u32) -> u64 {
        if self.fps == 0 {
            return 0;
        }
        (u64::from(frames) * 1_000) / u64::from(self.fps)
    }

    pub fn validate(&self) -> Result<(), UnrealError> {
        if self.width == 0 || self.height == 0 || self.fps == 0 {
            return Err(UnrealError::Invalid(
                "render settings need non-zero width, height and fps".to_string(),
            ));
        }
        Ok(())
    }
}

/// Everything needed to render one shot.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotRenderPlan {
    pub shot_id: String,
    pub revision: u32,
    pub frame_range: FrameRange,
    pub settings: RenderSettings,
    pub output_dir: PathBuf,
    pub frame_prefix: String,
}

impl ShotRenderPlan {
    pub fn new(
        shot_id: impl Into<String>,
        revision: u32,
        frame_range: FrameRange,
        settings: RenderSettings,
        output_dir: PathBuf,
    ) -> Result<Self, UnrealError> {
        settings.validate()?;
        let shot_id = shot_id.into();
        let frame_prefix = format!("{shot_id}_rev{revision}");
        Ok(Self {
            shot_id,
            revision,
            frame_range,
            settings,
            output_dir,
            frame_prefix,
        })
    }

    /// The output file for one frame, e.g. `shot_01_rev1_0007.png`.
    pub fn frame_file(&self, frame: u32) -> PathBuf {
        self.output_dir.join(format!(
            "{}_{:04}.{}",
            self.frame_prefix, frame, self.settings.output_format
        ))
    }

    /// The FFmpeg image2 pattern token, e.g. `shot_01_rev1_%04d.png`.
    pub fn frame_pattern(&self) -> String {
        self.output_dir
            .join(format!(
                "{}_{}.{}",
                self.frame_prefix, "%04d", self.settings.output_format
            ))
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// Frames already present on disk inside this plan's range.
    pub fn scan_existing(&self) -> Result<BTreeSet<u32>, UnrealError> {
        let mut existing = BTreeSet::new();
        for frame in self.frame_range.frames() {
            if self.frame_file(frame).is_file() {
                existing.insert(frame);
            }
        }
        Ok(existing)
    }

    pub fn missing_ranges(&self) -> Result<Vec<FrameRange>, UnrealError> {
        let existing = self.scan_existing()?;
        Ok(self.frame_range.missing(&existing))
    }

    /// The MRQ argument vector after the executable/project prefix. Exposed so
    /// the plugin's `HeadlessRunner::run` (which builds the command itself) uses
    /// exactly the vector `headless_command` would, instead of a second copy
    /// that can drift.
    pub fn headless_extra(&self) -> Vec<String> {
        let level_sequence = format!("/Game/Cinematics/Sequences/{}", self.shot_id);
        vec![
            format!("-LevelSequence={level_sequence}"),
            format!("-ShotID={}", self.shot_id),
            format!("-SequenceRevision={}", self.revision),
            format!("-FrameStart={}", self.frame_range.start),
            format!("-FrameEnd={}", self.frame_range.end),
            format!("-ResX={}", self.settings.width),
            format!("-ResY={}", self.settings.height),
            format!("-FPS={}", self.settings.fps),
            format!("-OutputFormat={}", self.settings.output_format),
            format!("-OutputDir={}", self.output_dir.display()),
        ]
    }

    /// The headless MRQ command for this shot (asset references are pinned).
    pub fn headless_command(&self, install: &UnrealInstall, project: &Path) -> Vec<String> {
        install.headless_command(
            project,
            crate::discovery::MRQ_COMMANDLET,
            &self.headless_extra(),
        )
    }
}

/// The wire arguments of `unreal.render_shot` (the plugin's tool schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotRenderArgs {
    /// Film identity, carried for receipts/payloads; the render itself keys on
    /// the shot.
    #[serde(default)]
    pub film_id: Option<String>,
    pub shot_id: String,
    pub project_path: String,
    pub output_dir: String,
    pub frame_start: u32,
    pub frame_end: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: String,
    pub revision: u32,
}

impl ShotRenderArgs {
    /// Validate and turn the arguments into the render plan. A range that ends
    /// before it starts, or zero-valued settings, is an `INVALID` call.
    pub fn to_plan(&self) -> Result<ShotRenderPlan, UnrealError> {
        let frame_range = FrameRange::new(self.frame_start, self.frame_end)?;
        let settings = RenderSettings {
            width: self.width,
            height: self.height,
            fps: self.fps,
            output_format: self.format.clone(),
            encoder: "h264".to_string(),
        };
        ShotRenderPlan::new(
            self.shot_id.clone(),
            self.revision,
            frame_range,
            settings,
            PathBuf::from(&self.output_dir),
        )
    }
}

/// A port that renders one frame.
pub trait FrameRenderer {
    fn render_frame(&mut self, plan: &ShotRenderPlan, frame: u32) -> Result<(), UnrealError>;

    fn name(&self) -> &str {
        "frame-renderer"
    }
}

/// A deterministic frame renderer for CI (writes a tiny PPM per frame).
#[derive(Debug, Clone, Default)]
pub struct FixtureFrameRenderer {
    fail_at: Option<u32>,
    rendered: Vec<u32>,
}

impl FixtureFrameRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fail exactly at `frame` to model an interrupted render.
    pub fn failing_at(frame: u32) -> Self {
        Self {
            fail_at: Some(frame),
            rendered: Vec::new(),
        }
    }

    pub fn rendered_frames(&self) -> &[u32] {
        &self.rendered
    }
}

impl FrameRenderer for FixtureFrameRenderer {
    fn render_frame(&mut self, plan: &ShotRenderPlan, frame: u32) -> Result<(), UnrealError> {
        if self.fail_at == Some(frame) {
            return Err(UnrealError::RenderInterrupted {
                shot_id: plan.shot_id.clone(),
                frame,
            });
        }
        let path = plan.frame_file(frame);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| UnrealError::Io {
                message: format!("cannot create {}: {error}", parent.display()),
            })?;
        }
        let bytes = match plan.settings.output_format.as_str() {
            "png" => placeholder_png(frame),
            _ => placeholder_ppm(frame),
        };
        std::fs::write(&path, bytes).map_err(|error| UnrealError::Io {
            message: format!("cannot write {}: {error}", path.display()),
        })?;
        self.rendered.push(frame);
        Ok(())
    }
}

const PLACEHOLDER_WIDTH: u32 = 32;
const PLACEHOLDER_HEIGHT: u32 = 18;

/// The per-frame colour bytes (RGB), seeded by the frame number.
fn placeholder_pixels(frame: u32) -> Vec<u8> {
    let seed = (frame & 0xff) as u8;
    let mut raw = Vec::with_capacity((PLACEHOLDER_WIDTH * PLACEHOLDER_HEIGHT * 3) as usize);
    for pixel in 0..(PLACEHOLDER_WIDTH * PLACEHOLDER_HEIGHT) {
        raw.push(seed);
        raw.push(seed.wrapping_add((pixel / PLACEHOLDER_WIDTH) as u8));
        raw.push(seed.wrapping_add((pixel % PLACEHOLDER_WIDTH) as u8));
    }
    raw
}

/// A tiny valid PNG (8-bit RGB) whose colour encodes the frame number.
fn placeholder_png(frame: u32) -> Vec<u8> {
    let pixels = placeholder_pixels(frame);
    let stride = (PLACEHOLDER_WIDTH * 3) as usize;
    let mut raw =
        Vec::with_capacity(stride * PLACEHOLDER_HEIGHT as usize + PLACEHOLDER_HEIGHT as usize);
    for row in pixels.chunks(stride) {
        raw.push(0);
        raw.extend_from_slice(row);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&PLACEHOLDER_WIDTH.to_be_bytes());
    ihdr.extend_from_slice(&PLACEHOLDER_HEIGHT.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &zlib_store(&raw));
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc_input);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn zlib_store(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut offset = 0usize;
    loop {
        let chunk = (raw.len() - offset).min(65_535);
        let final_block = offset + chunk == raw.len();
        out.push(u8::from(final_block));
        out.extend_from_slice(&(chunk as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk as u16)).to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + chunk]);
        offset += chunk;
        if final_block {
            break;
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// A tiny valid P6 PPM whose colour encodes the frame number.
fn placeholder_ppm(frame: u32) -> Vec<u8> {
    let mut bytes = format!("P6\n{PLACEHOLDER_WIDTH} {PLACEHOLDER_HEIGHT}\n255\n").into_bytes();
    bytes.extend_from_slice(&placeholder_pixels(frame));
    bytes
}

/// The result of resuming one shot's frame render.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotRenderReport {
    pub shot_id: String,
    pub revision: u32,
    pub requested: FrameRange,
    /// The contiguous frames that survived the crash.
    pub present_before: Vec<u32>,
    /// The ranges that still had to be rendered.
    pub missing_before: Vec<FrameRange>,
    /// The first frame the restart rendered.
    pub resumed_from: Option<u32>,
    pub rendered: Vec<u32>,
    pub output_dir: String,
    /// Upstream paid assets recreated by this render: always zero.
    pub asset_creations: usize,
}

impl ShotRenderReport {
    pub fn rendered_all(&self) -> bool {
        self.missing_before.is_empty()
    }

    pub fn frames_after_resume(&self) -> usize {
        self.rendered.len()
    }
}

/// Resume (or start) a shot render, rendering only the missing frames.
pub fn resume_shot_render<R: FrameRenderer>(
    plan: &ShotRenderPlan,
    renderer: &mut R,
) -> Result<ShotRenderReport, UnrealError> {
    let existing = plan.scan_existing()?;
    let present_before = plan.frame_range.contiguous_prefix(&existing);
    let missing_before = plan.frame_range.missing(&existing);
    let resumed_from = missing_before.first().map(|range| range.start);

    let mut rendered = Vec::new();
    for range in &missing_before {
        for frame in range.frames() {
            renderer.render_frame(plan, frame)?;
            rendered.push(frame);
        }
    }

    Ok(ShotRenderReport {
        shot_id: plan.shot_id.clone(),
        revision: plan.revision,
        requested: plan.frame_range,
        present_before,
        missing_before,
        resumed_from,
        rendered,
        output_dir: plan.output_dir.display().to_string(),
        // Rendering only ever consumes already-ingested assets.
        asset_creations: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range() -> FrameRange {
        FrameRange::new(1, 60).unwrap()
    }

    #[test]
    fn missing_ranges_are_grouped_and_contiguous() {
        let existing: BTreeSet<u32> = (1..=34).collect();
        let missing = range().missing(&existing);
        assert_eq!(missing, vec![FrameRange { start: 35, end: 60 }]);
        assert_eq!(range().contiguous_prefix(&existing).len(), 34);

        let mut holed: BTreeSet<u32> = (1..=10).collect();
        holed.insert(15);
        let missing = range().missing(&holed);
        assert_eq!(
            missing,
            vec![
                FrameRange { start: 11, end: 14 },
                FrameRange { start: 16, end: 60 }
            ]
        );
    }

    #[test]
    fn a_crashed_render_resumes_the_exact_missing_frames() {
        let dir = tempfile::tempdir().unwrap();
        let plan = ShotRenderPlan::new(
            "shot_02",
            1,
            range(),
            RenderSettings::hd1080p60(),
            dir.path().to_path_buf(),
        )
        .unwrap();

        let mut crashing = FixtureFrameRenderer::failing_at(35);
        assert_eq!(
            resume_shot_render(&plan, &mut crashing).unwrap_err().code(),
            "UNREAL_RENDER_INTERRUPTED"
        );
        assert_eq!(plan.scan_existing().unwrap().len(), 34);

        let mut resuming = FixtureFrameRenderer::new();
        let report = resume_shot_render(&plan, &mut resuming).unwrap();
        assert_eq!(report.present_before.len(), 34);
        assert_eq!(report.resumed_from, Some(35));
        assert_eq!(report.rendered, (35..=60).collect::<Vec<u32>>());
        assert_eq!(report.asset_creations, 0);
        assert!(plan.missing_ranges().unwrap().is_empty());
    }
}
