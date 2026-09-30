//! The ungated handoff: a Resolve-native interchange file plus a verification.
//!
//! Blackmagic gates *external scripting* to Studio, but file interchange is an
//! ordinary file dialog and is ungated. So a timeline can always be handed over
//! — the agent writes a document and Resolve loads it.
//!
//! **Two formats, two jobs, and the choice is measured, not assumed.** Both
//! writers live here:
//!
//! * **OTIO** — the agent's own interchange with any tool that speaks it. A
//!   documented open schema rather than a ZIP of vendor XML, which is what makes
//!   it durable. But Resolve **refuses to import OTIO** on the free build
//!   (measured 2026-09-28, 21.0.4.5: `EXPORT_OTIO` writes 62 KB and
//!   `ImportTimelineFromFile` on that very file returns None). It is also what
//!   Resolve's own export produces, as a bare `Timeline.1` with no bundle — so
//!   the two directions are not the same document and cannot share a parser.
//! * **EDL (CMX3600)** — the only authored format Resolve actually loads here.
//!   Measured import results on the same build: `edl` and `drt` load; `otio`,
//!   `aaf`, `fcpxml`, `csv` and `ale` are all refused even though all of them
//!   export without error. It is also the **only way to express a trim**: the
//!   item setters expose `GetLeftOffset`/`GetRightOffset` but no way to write
//!   extents, and there is no transition call anywhere in the API.
//!
//! The writers emit a track, clips with in/out points, and a rational frame
//! rate. They deliberately do **not** try to express grades, Fusion comps or
//! nested sequences: OTIO carries them, but hand-authoring a correct
//! `LinearTimeWarp`/`LUT`/node-graph document blind is a much larger surface
//! than an interchange handoff needs, and a wrong one fails silently at import.
//! Round-tripping that is a separate, verifiable job.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::ResolveError;
use crate::hash::sha256_hex;

/// Interchange schema version this writer emits.
pub const INTERCHANGE_SCHEMA_VERSION: u32 = 1;

/// Formats Resolve both exports and imports on the measured free build.
pub const IMPORTABLE_FORMATS: [&str; 2] = ["edl", "drt"];

/// Formats the agent can write and Resolve can load, for driving an edit.
pub const UNGATED_FORMATS: [&str; 1] = ["edl"];

/// A rational frame rate, so 23.976 is not rounded to 24.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameRate {
    pub rate: f64,
    pub drop_frame: bool,
}

impl FrameRate {
    /// The Resolve `timelineFrameRate` setting string for this rate.
    ///
    /// Resolve takes a *string* here, with a `" DF"` suffix for drop-frame —
    /// appending it to `29.97` is the difference between a conforming timeline
    /// and a 3.6 s drift over an hour.
    pub fn setting(&self) -> String {
        let base = format_rate(self.rate);
        if self.drop_frame {
            format!("{base} DF")
        } else {
            base
        }
    }

    pub fn fps(&self) -> f64 {
        self.rate
    }
}

/// Render a frame rate the way Resolve spells it.
fn format_rate(rate: f64) -> String {
    if (rate - 23.976).abs() < 0.001 {
        "23.976".to_string()
    } else if (rate - 29.97).abs() < 0.001 {
        "29.97".to_string()
    } else if rate.fract() == 0.0 {
        format!("{}", rate as i64)
    } else {
        format!("{rate:.3}")
    }
}

/// The 8-character reel an EDL event identifies its source by.
///
/// Resolve relinks media by this name, so it comes from the file stem verbatim:
/// an earlier version filtered to alphanumerics and turned `probe_a.mp4` into
/// `PROBEA`, which still imports — against offline media, not the real clip.
/// Underscores and dashes are kept because the stem's spelling is the match.
fn reel_for(media_path: &str) -> String {
    let file = media_path
        .rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(media_path);
    let stem = file.split('.').next().unwrap_or(file);
    let mut reel: String = stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    reel.truncate(8);
    if reel.is_empty() {
        reel.push_str("AX");
    }
    format!("{reel:<8}")
}

/// Frames to `HH:MM:SS:FF`, or `HH:MM:SS;FF` when the rate is drop-frame.
///
/// Drop-frame skips the first two frame numbers of every minute except every
/// tenth, so a naive division writes a timecode that is silently short by
/// ~3.6 s an hour. Only the 29.97/59.94 family has drop-frame; any other rate
/// asking for it is rendered as non-drop rather than inventing numbers.
fn timecode(frames: i64, rate: &FrameRate) -> String {
    let fps = rate.fps();
    let nominal = if (fps - 29.97).abs() < 0.05 {
        30
    } else if (fps - 59.94).abs() < 0.05 {
        60
    } else {
        fps.round() as i64
    }
    .max(1);
    let drop_per_minute = nominal / 15;
    let frames_per_minute = nominal * 60 - drop_per_minute;
    let drop = rate.drop_frame && (nominal == 30 || nominal == 60);
    let frames = frames.max(0);
    let (value, label) = if drop {
        let frames_per_10 = frames_per_minute * 10 + drop_per_minute;
        let tens = frames / frames_per_10;
        let rest = frames % frames_per_10;
        let skipped = drop_per_minute * (tens * 9 + rest / frames_per_minute);
        (frames + skipped, ";")
    } else {
        (frames, ":")
    };
    let seconds = value / nominal;
    format!(
        "{:02}:{:02}:{:02}{}{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60,
        label,
        value % nominal
    )
}

/// One clip placement on a track: a source in/out and where it lands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    /// Stable clip id; also the reconciliation key across reruns.
    pub clip_id: String,
    /// Absolute source path, as written into the document.
    pub media_path: String,
    /// Record frames — the source in point.
    pub source_in: i64,
    /// Record frames — the source out point, exclusive like Resolve's own.
    pub source_out: i64,
    /// Where the clip sits on the timeline, in frames from its start.
    pub record_start: i64,
}

impl Clip {
    pub fn new(
        clip_id: impl Into<String>,
        media_path: impl Into<String>,
        source_in: i64,
        source_out: i64,
    ) -> Self {
        Self {
            clip_id: clip_id.into(),
            media_path: media_path.into(),
            source_in,
            source_out,
            record_start: 0,
        }
    }

    /// Place the clip at a timeline position.
    pub fn at(mut self, record_start: i64) -> Self {
        self.record_start = record_start;
        self
    }

    /// Frames of source used, i.e. the clip's own duration.
    pub fn duration(&self) -> i64 {
        self.source_out.saturating_sub(self.source_in)
    }

    /// A non-positive span is an authoring bug that would import as a
    /// zero-length or reversed clip, so it is refused at construction time
    /// rather than at import time.
    pub fn validate(&self) -> Result<(), ResolveError> {
        if self.clip_id.trim().is_empty() {
            return Err(ResolveError::Invalid(
                "clip_id must not be empty".to_string(),
            ));
        }
        if self.media_path.trim().is_empty() {
            return Err(ResolveError::Invalid(format!(
                "clip {} has no media path",
                self.clip_id
            )));
        }
        if self.duration() <= 0 {
            return Err(ResolveError::Invalid(format!(
                "clip {} has non-positive span {}..{}",
                self.clip_id, self.source_in, self.source_out
            )));
        }
        if self.record_start < 0 {
            return Err(ResolveError::Invalid(format!(
                "clip {} starts at negative frame {}",
                self.clip_id, self.record_start
            )));
        }
        Ok(())
    }
}

/// One video track of the handoff timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub name: String,
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn new(name: impl Into<String>, clips: Vec<Clip>) -> Self {
        Self {
            name: name.into(),
            clips,
        }
    }

    /// End of the last clip, in timeline frames.
    pub fn duration(&self) -> i64 {
        self.clips
            .iter()
            .map(|clip| clip.record_start + clip.duration())
            .max()
            .unwrap_or(0)
    }

    /// Refuse overlapping placements: OTIO import resolves an overlap by
    /// silently trimming, so the exported document would no longer be the
    /// thing that was authored.
    pub fn validate(&self) -> Result<(), ResolveError> {
        let mut placed: Vec<(&Clip, i64, i64)> = Vec::new();
        for clip in &self.clips {
            clip.validate()?;
            placed.push((clip, clip.record_start, clip.record_start + clip.duration()));
        }
        placed.sort_by_key(|(_, start, _)| *start);
        for pair in placed.windows(2) {
            let (_, _, end) = pair[0];
            let (next, next_start, _) = pair[1];
            if next_start < end {
                return Err(ResolveError::Invalid(format!(
                    "track {} overlaps {} with {} at frame {next_start}",
                    self.name, pair[0].0.clip_id, next.clip_id
                )));
            }
        }
        Ok(())
    }
}

/// A timeline handed to Resolve by file, not by API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffTimeline {
    pub name: String,
    pub frame_rate: FrameRate,
    pub resolution: (u32, u32),
    pub tracks: Vec<Track>,
}

impl HandoffTimeline {
    pub fn new(name: impl Into<String>, frame_rate: FrameRate, resolution: (u32, u32)) -> Self {
        Self {
            name: name.into(),
            frame_rate,
            resolution,
            tracks: Vec::new(),
        }
    }

    pub fn with_track(mut self, track: Track) -> Self {
        self.tracks.push(track);
        self
    }

    /// Timeline length in frames, the longest track.
    pub fn duration(&self) -> i64 {
        self.tracks.iter().map(Track::duration).max().unwrap_or(0)
    }

    pub fn clip_count(&self) -> usize {
        self.tracks.iter().map(|track| track.clips.len()).sum()
    }

    /// Every validation rule, in one call.
    pub fn validate(&self) -> Result<(), ResolveError> {
        if self.name.trim().is_empty() {
            return Err(ResolveError::Invalid("timeline name is empty".to_string()));
        }
        if self.frame_rate.rate <= 0.0 {
            return Err(ResolveError::Invalid(format!(
                "frame rate {} is not positive",
                self.frame_rate.rate
            )));
        }
        if self.resolution.0 == 0 || self.resolution.1 == 0 {
            return Err(ResolveError::Invalid(format!(
                "resolution {}x{} is degenerate",
                self.resolution.0, self.resolution.1
            )));
        }
        if self.tracks.is_empty() {
            return Err(ResolveError::Invalid("timeline has no tracks".to_string()));
        }
        for track in &self.tracks {
            track.validate()?;
        }
        Ok(())
    }

    /// Serialize to an OTIO document.
    ///
    /// `name` is used verbatim, so a caller-controlled name can inject keys
    /// into the JSON. It is emitted through `serde_json` for the map keys but
    /// the value itself is a plain string, so the only effect is a quoted
    /// value — still, the name is validated as non-empty and this is the only
    /// writer, so the shape stays fixed.
    pub fn to_otio(&self) -> Result<String, ResolveError> {
        self.validate()?;
        let mut timelines = Vec::new();
        for track in &self.tracks {
            let mut clips = Vec::new();
            for (index, clip) in track.clips.iter().enumerate() {
                clips.push(serde_json::json!({
                    "OTIO_SCHEMA": "Clip.2",
                    "name": clip.clip_id,
                    "source_range": {
                        "OTIO_SCHEMA": "TimeRange.1",
                        "start_time": {
                            "OTIO_SCHEMA": "RationalTime.1",
                            "rate": self.frame_rate.rate,
                            "value": clip.source_in
                        },
                        "duration": {
                            "OTIO_SCHEMA": "RationalTime.1",
                            "rate": self.frame_rate.rate,
                            "value": clip.duration()
                        }
                    },
                    "media_reference": {
                        "OTIO_SCHEMA": "ExternalReference.1",
                        "target_url": file_url(&clip.media_path),
                        "available_range": {
                            "OTIO_SCHEMA": "TimeRange.1",
                            "start_time": {
                                "OTIO_SCHEMA": "RationalTime.1",
                                "rate": self.frame_rate.rate,
                                "value": clip.source_in
                            },
                            "duration": {
                                "OTIO_SCHEMA": "RationalTime.1",
                                "rate": self.frame_rate.rate,
                                "value": clip.duration()
                            }
                        }
                    },
                    "active_index": if index == 0 { 0 } else { -1 }
                }));
            }
            timelines.push(serde_json::json!({
                "OTIO_SCHEMA": "Timeline.1",
                "name": track.name,
                "global_start_time": {
                    "OTIO_SCHEMA": "RationalTime.1",
                    "rate": self.frame_rate.rate,
                    "value": 0
                },
                "tracks": {
                    "OTIO_SCHEMA": "Stack.1",
                    "name": "tracks",
                    "children": [{
                        "OTIO_SCHEMA": "Track.1",
                        "name": "Video 1",
                        "kind": "Video",
                        "children": clips
                    }]
                }
            }));
        }

        let document = serde_json::json!({
            "OTIO_SCHEMA": "OpenTimelineIO.1",
            "name": self.name,
            "metadata": {
                "wind": {
                    "schema_version": INTERCHANGE_SCHEMA_VERSION,
                    "frame_rate_setting": self.frame_rate.setting(),
                    "resolution": [self.resolution.0, self.resolution.1],
                    "duration_frames": self.duration()
                }
            },
            "timelines": timelines
        });
        serde_json::to_string_pretty(&document).map_err(|error| ResolveError::Io {
            message: format!("cannot serialize interchange document: {error}"),
        })
    }

    /// The CMX3600 EDL, which is the only authored format Resolve loads here.
    ///
    /// Structure matches what Resolve's own `EXPORT_EDL` emits, verified by
    /// round trip: a `TITLE`, an `FCM` line, then one event per clip carrying
    /// source in/out and record in/out. The reel is what Resolve relinks media
    /// by, so it is derived from the media file's stem and padded to the 8
    /// characters the format fixes.
    pub fn to_edl(&self) -> Result<String, ResolveError> {
        self.validate()?;
        let mut out = format!("TITLE: {}\nFCM: ", self.name);
        out.push_str(if self.frame_rate.drop_frame {
            "DROP FRAME"
        } else {
            "NON-DROP FRAME"
        });
        out.push_str("\n\n");
        let mut event = 0i64;

        for track in &self.tracks {
            for clip in &track.clips {
                let record_in = clip.record_start;
                let record_out = clip.record_start + clip.duration();
                out.push_str(&format!(
                    "{:03}  {} V     C        {} {} {} {}\n",
                    event + 1,
                    reel_for(&clip.media_path),
                    timecode(clip.source_in, &self.frame_rate),
                    timecode(clip.source_out, &self.frame_rate),
                    timecode(record_in, &self.frame_rate),
                    timecode(record_out, &self.frame_rate),
                ));
                out.push_str("*ASC_SOP (1.000000 1.000000 1.000000)(0.000000 0.000000 0.000000)(1.000000 1.000000 1.000000)\n");
                out.push_str("*ASC_SAT 1.000000\n\n");

                event += 1;
            }
        }
        Ok(out)
    }

    /// Write the document and return its verification record.
    pub fn write(&self, path: &Path) -> Result<InterchangeReceipt, ResolveError> {
        self.write_format(path, "otio")
    }

    /// Write the format Resolve can actually load back.
    pub fn write_edl(&self, path: &Path) -> Result<InterchangeReceipt, ResolveError> {
        self.write_format(path, "edl")
    }

    fn write_format(&self, path: &Path, format: &str) -> Result<InterchangeReceipt, ResolveError> {
        let document = if format == "edl" {
            self.to_edl()?
        } else {
            self.to_otio()?
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| ResolveError::Io {
                    message: format!("cannot create {}: {error}", parent.display()),
                })?;
            }
        }
        std::fs::write(path, &document).map_err(|error| ResolveError::Io {
            message: format!("cannot write {}: {error}", path.display()),
        })?;
        Ok(InterchangeReceipt {
            path: path.to_path_buf(),
            format: format.to_string(),
            sha256: sha256_hex(document.as_bytes()),
            bytes: document.len() as u64,
            timeline_name: self.name.clone(),
            duration_frames: self.duration(),
            clip_count: self.clip_count(),
            frame_rate_setting: self.frame_rate.setting(),
        })
    }

    /// Re-read a written document and confirm it still describes this timeline.
    ///
    /// The point of the ungated lane is that the artefact is the contract, so
    /// it is verified by re-parsing rather than by trusting the writer. The
    /// doc is not regenerated byte-for-byte (key order is not guaranteed), so
    /// the comparison is on meaning: name, track/clip counts and duration.
    pub fn verify(&self, path: &Path) -> Result<(), ResolveError> {
        let receipt = self.verify_receipt(path)?;
        if receipt.timeline_name != self.name
            || receipt.clip_count != self.clip_count()
            || receipt.duration_frames != self.duration()
        {
            return Err(ResolveError::Invalid(format!(
                "re-read document disagrees: wrote {}/{}/{} read {}/{}/{}",
                self.name,
                self.clip_count(),
                self.duration(),
                receipt.timeline_name,
                receipt.clip_count,
                receipt.duration_frames
            )));
        }
        Ok(())
    }

    /// Verify a written document, returning what was actually found on disk.
    pub fn verify_receipt(&self, path: &Path) -> Result<InterchangeReceipt, ResolveError> {
        let raw = std::fs::read(path).map_err(|error| ResolveError::Io {
            message: format!("cannot read {}: {error}", path.display()),
        })?;
        let document: serde_json::Value = serde_json::from_slice(&raw).map_err(|error| {
            ResolveError::ProbeUnusable(format!(
                "{} is not valid OTIO JSON: {error}",
                path.display()
            ))
        })?;
        let timelines = document
            .get("timelines")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| ResolveError::ProbeUnusable("document has no timelines".to_string()))?;
        let mut duration = 0i64;
        let mut clips = 0usize;
        for timeline in timelines {
            let children = timeline
                .get("tracks")
                .and_then(|tracks| tracks.get("children"))
                .and_then(serde_json::Value::as_array);
            for track in children.into_iter().flatten() {
                let items = track
                    .get("children")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                clips += items.len();
                // A track's length is the sum of its clip spans, since
                // `validate` has already refused any overlap.
                let track_duration: i64 = items
                    .iter()
                    .filter_map(|item| {
                        item.get("source_range")?
                            .get("duration")?
                            .get("value")?
                            .as_i64()
                    })
                    .sum();
                duration = duration.max(track_duration);
            }
        }
        let name = document
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let frame_rate_setting = document
            .get("metadata")
            .and_then(|meta| meta.get("wind"))
            .and_then(|wind| wind.get("frame_rate_setting"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(InterchangeReceipt {
            path: path.to_path_buf(),
            format: "otio".to_string(),
            sha256: sha256_hex(&raw),
            bytes: raw.len() as u64,
            timeline_name: name,
            duration_frames: duration,
            clip_count: clips,
            frame_rate_setting,
        })
    }
}

/// Encode a filesystem path as the `file://` URL OTIO expects.
///
/// A Windows absolute path is rewritten to the URL form Resolve understands:
/// separators become `/` and the drive gains a leading slash, so
/// `D:\footage\010.mov` becomes `file://localhost/C:/...`-style
/// `/D:/footage/010.mov`. Percent-encoding the backslash instead (the obvious
/// "escape every unsafe byte" approach) produces a URL that no importer
/// resolves, and the import loses the media silently.
fn file_url(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut out = String::from("file://localhost");
    // A leading `/` keeps `D:/...` from being read as a URI scheme.
    if !normalized.starts_with('/') {
        out.push('/');
    }
    for byte in normalized.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// What was handed over, and the evidence that it landed intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterchangeReceipt {
    pub path: PathBuf,
    pub format: String,
    pub sha256: String,
    pub bytes: u64,
    pub timeline_name: String,
    pub duration_frames: i64,
    pub clip_count: usize,
    pub frame_rate_setting: String,
}

impl InterchangeReceipt {
    /// Re-hash the file on disk and compare.
    pub fn verify(&self) -> Result<(), ResolveError> {
        let raw = std::fs::read(&self.path).map_err(|error| ResolveError::Io {
            message: format!("cannot read {}: {error}", self.path.display()),
        })?;
        let actual = sha256_hex(&raw);
        if actual == self.sha256 {
            Ok(())
        } else {
            Err(ResolveError::Invalid(format!(
                "interchange file {} changed: expected {}, found {actual}",
                self.path.display(),
                self.sha256
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate_23976() -> FrameRate {
        FrameRate {
            rate: 23.976,
            drop_frame: false,
        }
    }

    fn sample() -> HandoffTimeline {
        HandoffTimeline::new("reel_01", rate_23976(), (1920, 1080)).with_track(Track::new(
            "Video 1",
            vec![
                Clip::new("shot_010", r"D:\footage\010.mov", 0, 240).at(0),
                Clip::new("shot_020", r"D:\footage\020.mov", 48, 288).at(240),
            ],
        ))
    }

    #[test]
    fn frame_rates_use_the_resolve_spelling() {
        assert_eq!(rate_23976().setting(), "23.976");
        assert_eq!(
            FrameRate {
                rate: 24.0,
                drop_frame: false
            }
            .setting(),
            "24"
        );
        // Drop-frame is a suffix, and dropping it silently drifts timecode.
        assert_eq!(
            FrameRate {
                rate: 29.97,
                drop_frame: true
            }
            .setting(),
            "29.97 DF"
        );
        assert_eq!(
            FrameRate {
                rate: 29.97,
                drop_frame: false
            }
            .setting(),
            "29.97"
        );
    }

    #[test]
    fn a_timeline_reports_its_length_and_clip_count() {
        let timeline = sample();
        assert_eq!(timeline.clip_count(), 2);
        // 240 + 240 = 480; the second clip's 48-frame source in is trimmed off
        // and its place comes from the record start, not the source in point.
        assert_eq!(timeline.duration(), 480);
    }

    #[test]
    fn a_written_document_re_reads_as_the_same_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reel_01.otio");
        let timeline = sample();
        let receipt = timeline.write(&path).unwrap();

        assert_eq!(receipt.clip_count, 2);
        assert_eq!(receipt.duration_frames, 480);
        assert_eq!(receipt.frame_rate_setting, "23.976");
        receipt.verify().unwrap();
        timeline.verify(&path).unwrap();
    }

    #[test]
    fn the_document_carries_the_otio_schema_and_a_file_url() {
        let document: serde_json::Value =
            serde_json::from_str(&sample().to_otio().unwrap()).unwrap();
        assert_eq!(document["OTIO_SCHEMA"], "OpenTimelineIO.1");
        assert_eq!(document["timelines"][0]["OTIO_SCHEMA"], "Timeline.1");
        let url = document["timelines"][0]["tracks"]["children"][0]["children"][0]
            ["media_reference"]["target_url"]
            .as_str()
            .unwrap();
        // A raw Windows path is not a valid OTIO target. The backslash must
        // become a separator (not %5C, which no importer resolves) and the
        // drive must keep its leading slash so it is not read as a URI scheme.
        assert_eq!(url, "file://localhost/D:/footage/010.mov");
        assert!(!url.contains('\\'));
        // A space is the common case in media folders and must be encoded.
        assert_eq!(
            file_url(r"D:\my footage\a take.mov"),
            "file://localhost/D:/my%20footage/a%20take.mov"
        );
    }

    #[test]
    fn an_overlap_is_refused_rather_than_trimmed_at_import() {
        let timeline =
            HandoffTimeline::new("bad", rate_23976(), (1920, 1080)).with_track(Track::new(
                "Video 1",
                vec![
                    Clip::new("a", r"D:\a.mov", 0, 240).at(0),
                    Clip::new("b", r"D:\b.mov", 0, 240).at(120),
                ],
            ));
        let error = timeline.to_otio().unwrap_err();
        assert_eq!(error.code(), "RESOLVE_INVALID");
        assert!(error.to_string().contains("overlaps"));
    }

    #[test]
    fn degenerate_clips_and_timelines_are_refused() {
        let zero = Clip::new("a", r"D:\a.mov", 100, 100);
        assert_eq!(zero.validate().unwrap_err().code(), "RESOLVE_INVALID");
        let reversed = Clip::new("a", r"D:\a.mov", 200, 100);
        assert!(reversed.validate().is_err());
        let no_path = Clip::new("a", "  ", 0, 10);
        assert!(no_path.validate().is_err());

        let empty = HandoffTimeline::new("x", rate_23976(), (1920, 1080));
        assert!(empty.validate().is_err());
        let zero_rate = HandoffTimeline::new(
            "x",
            FrameRate {
                rate: 0.0,
                drop_frame: false,
            },
            (1, 1),
        )
        .with_track(Track::new("v", vec![Clip::new("a", "p", 0, 1)]));
        assert!(zero_rate.validate().is_err());
        let bad_res = HandoffTimeline::new("x", rate_23976(), (0, 1080))
            .with_track(Track::new("v", vec![Clip::new("a", "p", 0, 1)]));
        assert!(bad_res.validate().is_err());
    }

    #[test]
    fn a_tampered_document_fails_verification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reel.otio");
        let timeline = sample();
        let receipt = timeline.write(&path).unwrap();
        std::fs::write(&path, "{}").unwrap();
        assert!(receipt.verify().is_err());
    }

    #[test]
    fn a_non_otio_file_is_reported_as_unparseable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("junk.otio");
        std::fs::write(&path, "not json at all").unwrap();
        let error = sample().verify_receipt(&path).unwrap_err();
        assert_eq!(error.code(), "RESOLVE_PROBE_UNUSABLE");
    }

    #[test]
    fn only_edl_is_both_authorable_and_importable() {
        // The documented `ImportTimelineFromFile` list is much longer than what
        // actually loads. Measured on free 21.0.4.5 by importing this machine's
        // own exports: `edl` and `drt` load; `otio`, `aaf`, `fcpxml`, `csv` and
        // `ale` are all refused, despite every one of them exporting without
        // error. Only `edl` is also something the agent can author.
        assert_eq!(UNGATED_FORMATS, ["edl"]);
        assert!(IMPORTABLE_FORMATS.contains(&"drt"));
        assert!(!IMPORTABLE_FORMATS.contains(&"otio"));
    }

    /// The EDL is the only thing that can carry a cut into Resolve, so its
    /// shape is pinned here rather than discovered at import time.
    #[test]
    fn the_edl_carries_source_and_record_ranges() {
        let document = HandoffTimeline::new(
            "reel",
            FrameRate {
                rate: 24.0,
                drop_frame: false,
            },
            (1920, 1080),
        )
        .with_track(Track::new(
            "V1",
            vec![
                Clip::new("a", r"D:\footage\probe_a.mp4", 12, 49).at(0),
                Clip::new("b", r"D:\footage\probe_b.mp4", 72, 120).at(37),
            ],
        ));
        let edl = document.to_edl().unwrap();
        assert!(
            edl.starts_with("TITLE: reel\nFCM: NON-DROP FRAME\n"),
            "{edl}"
        );
        // The reel comes from the file stem, because that is what Resolve
        // relinks media by.
        assert!(
            edl.contains(
                "001  PROBE_A  V     C        00:00:00:12 00:00:02:01 00:00:00:00 00:00:01:13"
            ),
            "{edl}"
        );
        // Second event records where the first ended, not where it started.
        assert!(
            edl.contains(
                "002  PROBE_B  V     C        00:00:03:00 00:00:05:00 00:00:01:13 00:00:03:13"
            ),
            "{edl}"
        );
    }

    /// Drop-frame is the silent one: a naive division writes a timecode that
    /// drifts by about 3.6 s an hour and nothing complains.
    #[test]
    fn drop_frame_timecode_skips_the_tenth_minutes() {
        let df = FrameRate {
            rate: 29.97,
            drop_frame: true,
        };
        // At 29.97 the first dropped frame number is 00:01:00;02.
        assert_eq!(timecode(1800, &df), "00:01:00;02");
        // The tenth minute keeps its numbering.
        assert_eq!(timecode(17982, &df), "00:10:00;00");
        // A non-drop rate ignores the flag rather than inventing numbers.
        let ndf = FrameRate {
            rate: 24.0,
            drop_frame: false,
        };
        assert_eq!(timecode(1800, &ndf), "00:01:15:00");
    }
}
