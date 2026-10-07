//! The Edit-stage backend: DaVinci Resolve lane selection and execution.
//!
//! `wind_agent_v1.md` §34: Resolve editing is the Edit stage's production path,
//! scripting first, and the film system never depends on UI coordinates. The
//! measured lane order (from `wind-integration-resolve`, see its README):
//!
//! 1. **scripting** — Resolve Studio with external scripting answered. Preferred.
//! 2. **in-app** — a bridge script armed inside Resolve (works on the free
//!    edition; one manual menu click).
//! 3. **handoff** — an EDL document Resolve loads from a file dialog. Needs no
//!    API, so it always takes the work when Resolve is installed.
//!
//! There is no fourth lane and no computer-use fallback here: a machine without
//! Resolve has no editing tool, and the submit is refused with a typed reason
//! instead of driving a GUI blind.
//!
//! The backend is a seam: [`FilmStudio`](super::studio::FilmStudio) holds an
//! [`EditBackend`], production installs [`ResolveBackend`], and tests inject a
//! deterministic fixture so no test ever spawns `fuscript` or touches a real
//! Resolve install.
//!
//! On reusing the crate's capability machinery: [`probe_lanes`] is built from
//! the two *measured* facts the crate already owns — the install discovery and
//! the edition verdict ([`wind_integration_resolve::discovery::Edition`]), plus
//! the in-app arm handshake. The arm-time `Capabilities`/`OpResult` matrix in
//! `capability.rs` answers "which editing ops does this install serve" and is
//! collected by `wind-resolve-bridge` on demand; it is not a gate for whether a
//! lane can *take a submission*, and probing every op on every `film_edit_get`
//! would be both slow and a second source of truth. The probe never claims a
//! lane it did not confirm: an unreadable/absent install is `unavailable`.
//!
//! [`probe_lanes`]: ResolveBackend::probe_lanes

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wind_integration_resolve::{
    discover, is_app_running, probe_edition, read_arm_state, BridgeClient, Clip, Command,
    Edition, FrameRate, HandoffTimeline, ProcessScriptRunner, ResolveDiscovery, ScriptRunner,
    Track, WINDOWS_INSTALL_ROOT,
};

use super::error::FilmError;
use super::repository::{SceneRow, ShotRow};
use super::views::{TimelineClipView, TimelineTrackView};

/// Timeline rate for a film whose shots do not agree on one.
pub const DEFAULT_EDIT_RATE: f64 = 24.0;
/// Fallback resolution; the EDL does not carry one and the film has no field.
pub const DEFAULT_EDIT_RESOLUTION: (u32, u32) = (1920, 1080);
/// Overrides where interchange documents and future renders are written.
pub const EDIT_DIR_ENV: &str = "WIND_FILM_EDIT_DIR";

/// The lane a submission travels through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditLane {
    Scripting,
    InApp,
    Handoff,
}

impl EditLane {
    pub fn as_str(self) -> &'static str {
        match self {
            EditLane::Scripting => "scripting",
            EditLane::InApp => "inapp",
            EditLane::Handoff => "handoff",
        }
    }
}

/// What the probe measured on this machine, and which lane it implies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditProbe {
    /// `available` when a lane can take a submission, else `unavailable`.
    pub status: &'static str,
    pub message: Option<String>,
    pub lane: Option<EditLane>,
}

impl EditProbe {
    pub fn is_available(&self) -> bool {
        self.lane.is_some()
    }

    fn unavailable(message: String) -> Self {
        Self {
            status: "unavailable",
            message: Some(message),
            lane: None,
        }
    }

    fn available(lane: EditLane, message: String) -> Self {
        Self {
            status: "available",
            message: Some(message),
            lane: Some(lane),
        }
    }
}

/// One clip of the cut, already ordered and timed.
#[derive(Debug, Clone, PartialEq)]
pub struct EditClip {
    pub clip_id: String,
    pub label: String,
    pub media_path: String,
    pub duration_frames: i64,
    pub duration_sec: f64,
    pub start_sec: f64,
}

/// Everything one submission needs, built from the film's own rows.
#[derive(Debug, Clone, PartialEq)]
pub struct EditSubmission {
    pub film_id: String,
    pub job_id: String,
    pub timeline_name: String,
    pub frame_rate: f64,
    pub resolution: (u32, u32),
    pub clips: Vec<EditClip>,
    /// The frozen `TimelineTrack[]` shape, persisted with the job.
    pub timeline: Vec<TimelineTrackView>,
}

impl EditSubmission {
    pub fn duration_frames(&self) -> i64 {
        self.clips.iter().map(|clip| clip.duration_frames).sum()
    }
}

/// What a lane actually delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub output_location: Option<String>,
    pub message: Option<String>,
}

/// The lane executor. Production uses [`ResolveBackend`]; tests inject fixtures.
pub trait EditBackend: Send + Sync {
    fn probe(&self) -> EditProbe;
    fn run(&self, lane: EditLane, submission: &EditSubmission) -> Result<EditOutcome, FilmError>;
}

/// The real DaVinci Resolve lanes.
pub struct ResolveBackend {
    output_root: PathBuf,
    /// Bounds the edition probe: `fuscript` waits on the app rather than
    /// returning when Resolve is mid-boot, and a GET must not hang on that.
    probe_timeout_ms: u64,
}

impl Default for ResolveBackend {
    fn default() -> Self {
        Self::new(default_output_root())
    }
}

impl ResolveBackend {
    pub fn new(output_root: impl Into<PathBuf>) -> Self {
        Self {
            output_root: output_root.into(),
            probe_timeout_ms: 15_000,
        }
    }

    pub fn with_probe_timeout(mut self, timeout_ms: u64) -> Self {
        self.probe_timeout_ms = timeout_ms;
        self
    }

    /// Probe the machine and pick the lane, in the measured preference order.
    pub fn probe_lanes(&self) -> EditProbe {
        match discover() {
            ResolveDiscovery::Absent => EditProbe::unavailable(format!(
                "DaVinci Resolve was not found at {WINDOWS_INSTALL_ROOT} (or $RESOLVE_PATH); \
                 there is no edit tool to submit to"
            )),
            ResolveDiscovery::Locked { install } => EditProbe::unavailable(format!(
                "DaVinci Resolve {} is outside the pinned 21.x series; the integration is \
                 version-locked",
                install.version_label()
            )),
            ResolveDiscovery::Found(install) => {
                let version = install.version_label();
                if !is_app_running() {
                    return self.handoff(
                        &version,
                        "Resolve is installed but not running",
                        false,
                    );
                }
                let mut runner = ProcessScriptRunner::new(self.probe_timeout_ms);
                match probe_edition(&install, &mut runner) {
                    Ok(Edition::ScriptingAvailable) => EditProbe::available(
                        EditLane::Scripting,
                        format!(
                            "Resolve {version}: external scripting answered; the scripting lane \
                             is preferred"
                        ),
                    ),
                    Ok(Edition::ScriptingUnavailable) => self.bridge_or_handoff(
                        &version,
                        "Resolve refused an external scripting connection (free edition or \
                         scripting switched off)",
                    ),
                    Err(error) => {
                        self.bridge_or_handoff(&version, &format!("scripting probe failed: {error}"))
                    }
                }
            }
        }
    }

    fn bridge_or_handoff(&self, version: &str, why: &str) -> EditProbe {
        match read_arm_state().and_then(|state| state.port) {
            Some(port) => EditProbe::available(
                EditLane::InApp,
                format!("Resolve {version}: {why}; the in-app bridge is armed on port {port}"),
            ),
            None => self.handoff(version, why, true),
        }
    }

    fn handoff(&self, version: &str, why: &str, scripting_checked: bool) -> EditProbe {
        let detail = if scripting_checked {
            why.to_string()
        } else {
            format!("{why}; start it to use the scripting or bridge lane")
        };
        EditProbe::available(
            EditLane::Handoff,
            format!(
                "Resolve {version}: {detail}. Submitting writes an EDL handoff to {}",
                self.output_root.display()
            ),
        )
    }

    /// The directory one submission's documents are written to.
    fn submission_dir(&self, submission: &EditSubmission) -> PathBuf {
        self.output_root
            .join(&submission.film_id)
            .join(&submission.job_id)
    }
}

impl EditBackend for ResolveBackend {
    fn probe(&self) -> EditProbe {
        self.probe_lanes()
    }

    fn run(&self, lane: EditLane, submission: &EditSubmission) -> Result<EditOutcome, FilmError> {
        let (_, edl_path) = self.write_edl(submission)?;
        match lane {
            EditLane::Handoff => Ok(EditOutcome {
                output_location: Some(edl_path.display().to_string()),
                message: Some(format!(
                    "handoff: wrote {} ({} clips) for Resolve to import",
                    edl_path.display(),
                    submission.clips.len()
                )),
            }),
            EditLane::Scripting => {
                let install = wind_integration_resolve::require_install()
                    .map_err(|error| FilmError::Unavailable(error.to_string()))?;
                let script = import_script(&edl_path, &submission.timeline_name);
                let mut runner = ProcessScriptRunner::new(60_000);
                let outcome = runner
                    .run(&install, &script)
                    .map_err(|error| FilmError::Edit(format!("scripting lane: {error}")))?;
                // `fuscript` exits 0 even when it never ran the script, so the
                // marker is the evidence, not the exit code.
                if !outcome.stdout.contains("WIND_RESOLVE_IMPORT=1") {
                    return Err(FilmError::Edit(format!(
                        "scripting lane did not import the timeline (exit {}): {}",
                        outcome.exit_code,
                        outcome.stderr.trim()
                    )));
                }
                Ok(EditOutcome {
                    output_location: Some(format!(
                        "resolve://timeline/{}",
                        submission.timeline_name
                    )),
                    message: Some(format!(
                        "scripting: imported {} into the open Resolve project",
                        submission.timeline_name
                    )),
                })
            }
            EditLane::InApp => {
                let port = read_arm_state().and_then(|state| state.port).ok_or_else(|| {
                    FilmError::Unavailable(
                        "the in-app Resolve bridge is not armed; run the bridge script from \
                         Workspace > Scripts inside Resolve"
                            .to_string(),
                    )
                })?;
                let client = BridgeClient::connect(port, Duration::from_secs(10))
                    .map_err(|error| FilmError::Edit(format!("in-app bridge: {error}")))?;
                let reply = client
                    .call_ok(&Command::with_args(
                        "timeline_import",
                        serde_json::json!({
                            "path": edl_path.display().to_string(),
                            "name": submission.timeline_name,
                        }),
                    ))
                    .map_err(|error| FilmError::Edit(format!("in-app bridge: {error}")))?;
                let imported = reply
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(&submission.timeline_name)
                    .to_string();
                Ok(EditOutcome {
                    output_location: Some(format!("resolve://timeline/{imported}")),
                    message: Some(format!("in-app bridge: imported {imported} into Resolve")),
                })
            }
        }
    }
}

impl ResolveBackend {
    /// Write the EDL to the job directory and verify it re-reads.
    fn write_edl(&self, submission: &EditSubmission) -> Result<(HandoffTimeline, PathBuf), FilmError> {
        let timeline = HandoffTimeline::new(
            submission.timeline_name.clone(),
            FrameRate {
                rate: submission.frame_rate,
                drop_frame: false,
            },
            submission.resolution,
        )
        .with_track(Track::new(
            "V1",
            placed_clips(&submission.clips),
        ));
        let dir = self.submission_dir(submission);
        let path = dir.join(format!("{}.edl", file_stem(&submission.timeline_name)));
        let receipt = timeline
            .write_edl(&path)
            .map_err(|error| FilmError::Edit(format!("cannot write the EDL handoff: {error}")))?;
        receipt
            .verify()
            .map_err(|error| FilmError::Edit(format!("EDL verification failed: {error}")))?;
        Ok((timeline, path))
    }
}

fn placed_clips(clips: &[EditClip]) -> Vec<Clip> {
    let mut record = 0i64;
    clips
        .iter()
        .map(|clip| {
            let placed = Clip::new(
                clip.clip_id.clone(),
                clip.media_path.clone(),
                0,
                clip.duration_frames,
            )
            .at(record);
            record += clip.duration_frames;
            placed
        })
        .collect()
}

/// Where edit documents are written.
///
/// A plugin/CLI-launched process inherits a working directory nobody chose, so
/// there is no relative fallback; `WIND_FILM_EDIT_DIR` overrides the per-user
/// application data directory, exactly like the capture plugin's segments.
pub fn default_output_root() -> PathBuf {
    if let Ok(dir) = std::env::var(EDIT_DIR_ENV) {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|base| Path::new(&base).join("WindAgent").join("film"))
        .unwrap_or_else(|| std::env::temp_dir().join("wind_film_edit"))
}

/// Build the cut from the film's own rows: every shot with a rendered take, in
/// scene-then-shot order. `shots.render_url` is the producer's output
/// (desktop/11-film-unreal writes it); without one there is no media to hand
/// over, and the submission is refused rather than faked.
pub fn build_edit_submission(
    film_id: &str,
    film_title: &str,
    job_id: &str,
    scenes: &[SceneRow],
    shots: &[ShotRow],
) -> Result<EditSubmission, FilmError> {
    let scene_position: BTreeMap<&str, u32> = scenes
        .iter()
        .map(|scene| (scene.scene_id.as_str(), scene.position))
        .collect();
    let mut chosen: Vec<&ShotRow> = shots
        .iter()
        .filter(|shot| {
            shot.render_url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty())
        })
        .collect();
    chosen.sort_by(|left, right| {
        scene_position
            .get(left.scene_id.as_str())
            .copied()
            .unwrap_or(u32::MAX)
            .cmp(
                &scene_position
                    .get(right.scene_id.as_str())
                    .copied()
                    .unwrap_or(u32::MAX),
            )
            .then(left.position.cmp(&right.position))
            .then(left.shot_id.cmp(&right.shot_id))
    });
    if chosen.is_empty() {
        return Err(FilmError::Invalid(
            "no rendered takes to assemble: the Edit stage needs shots with media, and \
             shots.render_url is empty (desktop/11-film-unreal produces it)"
                .to_string(),
        ));
    }

    let frame_rate = match chosen[0].frame_rate {
        0 => DEFAULT_EDIT_RATE,
        rate => f64::from(rate),
    };
    let resolution = parse_resolution(&chosen[0].resolution);
    let mut clips = Vec::with_capacity(chosen.len());
    let mut record_frames = 0i64;
    for shot in &chosen {
        let duration_frames = ((shot.duration_sec * frame_rate).round() as i64).max(1);
        let label = if shot.label.trim().is_empty() {
            shot.shot_id.clone()
        } else {
            shot.label.clone()
        };
        clips.push(EditClip {
            clip_id: shot.shot_id.clone(),
            label,
            media_path: shot.render_url.clone().unwrap_or_default(),
            duration_frames,
            duration_sec: shot.duration_sec,
            start_sec: record_frames as f64 / frame_rate,
        });
        record_frames += duration_frames;
    }

    let timeline = vec![TimelineTrackView {
        id: "track-v1".to_string(),
        label: "V1".to_string(),
        kind: "video".to_string(),
        clips: clips
            .iter()
            .map(|clip| TimelineClipView {
                id: clip.clip_id.clone(),
                label: clip.label.clone(),
                start_sec: clip.start_sec,
                duration_sec: clip.duration_sec,
                shot_id: Some(clip.clip_id.clone()),
            })
            .collect(),
    }];

    Ok(EditSubmission {
        film_id: film_id.to_string(),
        job_id: job_id.to_string(),
        timeline_name: timeline_name(film_title, film_id, job_id),
        frame_rate,
        resolution,
        clips,
        timeline,
    })
}

/// `"4096×2160"` -> `(4096, 2160)`; anything unparsable falls back to 1080p.
fn parse_resolution(raw: &str) -> (u32, u32) {
    let normalized = raw.replace('×', "x");
    let mut parts = normalized.split(['x', 'X']);
    let width = parts.next().and_then(|part| part.trim().parse::<u32>().ok());
    let height = parts.next().and_then(|part| part.trim().parse::<u32>().ok());
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => (width, height),
        _ => DEFAULT_EDIT_RESOLUTION,
    }
}

/// A one-line timeline name: titles are the film's, which may contain anything.
fn timeline_name(film_title: &str, film_id: &str, job_id: &str) -> String {
    let stem: String = film_title
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let stem = stem.trim();
    let stem = if stem.is_empty() { film_id } else { stem };
    let suffix = &job_id[job_id.len().saturating_sub(4)..];
    format!("{stem} cut {suffix}")
}

fn file_stem(timeline_name: &str) -> String {
    let mut stem: String = timeline_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    stem.truncate(64);
    if stem.trim_matches('_').is_empty() {
        stem = "wind_cut".to_string();
    }
    stem
}

/// The external-scripting lane's Lua: import the EDL and report a marker.
///
/// Mirrors the in-app bridge's `timeline_import` op (same `ImportTimelineFromFile`
/// call, same "make it current" step). The marker is the verdict: `fuscript`
/// exits 0 even when it never reached Resolve, so success is never inferred
/// from the exit code.
pub fn import_script(edl_path: &Path, timeline_name: &str) -> String {
    format!(
        "local resolve = Resolve()\n\
         if resolve == nil then print('WIND_RESOLVE_IMPORT=0') return end\n\
         local manager = resolve:GetProjectManager()\n\
         local project = manager and manager:GetCurrentProject()\n\
         if project == nil then print('WIND_RESOLVE_IMPORT=0') return end\n\
         local pool = project:GetMediaPool()\n\
         local timeline = pool:ImportTimelineFromFile({path}, {{ timelineName = {name} }})\n\
         if timeline == nil then print('WIND_RESOLVE_IMPORT=0') return end\n\
         project:SetCurrentTimeline(timeline)\n\
         print('WIND_RESOLVE_IMPORT=1')\n",
        path = lua_string(&edl_path.display().to_string()),
        name = lua_string(timeline_name),
    )
}

fn lua_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' | '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resolution_string_parses_or_falls_back() {
        assert_eq!(parse_resolution("4096x2160"), (4096, 2160));
        assert_eq!(parse_resolution("4096×2160"), (4096, 2160));
        assert_eq!(parse_resolution(" 1920 X 1080 "), (1920, 1080));
        assert_eq!(parse_resolution(""), DEFAULT_EDIT_RESOLUTION);
        assert_eq!(parse_resolution("0x1080"), DEFAULT_EDIT_RESOLUTION);
    }

    #[test]
    fn the_import_script_escapes_windows_paths_and_carries_a_marker() {
        let script = import_script(Path::new(r"D:\cut\v1.edl"), r#"reel "01""#);
        assert!(script.contains(r#""D:\\cut\\v1.edl""#), "{script}");
        assert!(script.contains(r#""reel \"01\"""#), "{script}");
        assert!(script.contains("WIND_RESOLVE_IMPORT=1"));
        assert!(script.contains("ImportTimelineFromFile"));
        // A newline in a name must not split the Lua statement.
        assert!(!import_script(Path::new("a.edl"), "a\nb").contains("a\nb"));
    }

    #[test]
    fn a_timeline_name_stays_one_line_and_a_file_stem_stays_a_name() {
        let name = timeline_name("Orbital Tide — Episode 1\n", "film-1", "edit-abcdef");
        assert_eq!(name, "Orbital Tide — Episode 1 cut cdef");
        let stem = file_stem(&name);
        assert!(stem
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
        assert!(!file_stem("///").is_empty());
    }
}
