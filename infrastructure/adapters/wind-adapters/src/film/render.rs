//! Render-engine port and render-plan facts for the Shooting surface
//! (`wind_agent_v1.md` mục 33, desktop/11-film-unreal).
//!
//! The film domain core does not link an engine. [`RenderEngineProbe`] is the
//! port the composition root implements over the real Unreal discovery
//! (`wind_integration_unreal::discover()`); a machine without a probe gets
//! [`UnwiredRenderEngine`], which reports `unavailable` and names the branch
//! that owns the backend — never a fabricated engine.
//!
//! [`ShotRenderSpec`] is the render plan derived from the persisted shot row:
//! frame range from duration x fps, resolution parsed from the camera string
//! with an honest 1080p fallback, revision = the take number the render will
//! produce. The control layer turns it into the plugin's arguments; nothing
//! here talks to a process.

use crate::film::error::FilmError;
use crate::film::repository::ShotRow;

/// One engine availability answer, already rendered for the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderEngineStatus {
    /// `available` | `unavailable` — the frozen `ShootingView.engineStatus` union.
    pub status: String,
    pub message: Option<String>,
    /// The `.uproject` a render would open, when one was resolved.
    pub project_path: Option<String>,
}

impl RenderEngineStatus {
    pub fn available(message: impl Into<String>, project_path: impl Into<String>) -> Self {
        Self {
            status: "available".to_string(),
            message: Some(message.into()),
            project_path: Some(project_path.into()),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: "unavailable".to_string(),
            message: Some(message.into()),
            project_path: None,
        }
    }

    pub fn is_available(&self) -> bool {
        self.status == "available"
    }
}

/// The port the composition root implements with the real Unreal discovery.
pub trait RenderEngineProbe: Send + Sync {
    fn probe(&self) -> RenderEngineStatus;
}

/// The default probe: no engine backend is wired into this composition.
pub struct UnwiredRenderEngine;

impl RenderEngineProbe for UnwiredRenderEngine {
    fn probe(&self) -> RenderEngineStatus {
        RenderEngineStatus::unavailable(
            "Unreal render engine is not wired in this composition: desktop/11-film-unreal \
             owns the shooting backend, and this process has no engine probe.",
        )
    }
}

/// The render plan for one shot, derived from its persisted row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotRenderSpec {
    pub film_id: String,
    pub shot_id: String,
    pub label: String,
    /// The take this render will become (1-based), also the frame-prefix revision.
    pub revision: u32,
    pub frame_start: u32,
    pub frame_end: u32,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub format: String,
}

/// What a finished render reported, ready to become a take + artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOutcome {
    pub frames: u32,
    /// The real frame directory the plugin reported (never a logical URI).
    pub location: String,
    pub size_bytes: Option<i64>,
    pub note: Option<String>,
}

/// Frame count for a shot: `duration x fps`, at least one frame.
pub fn frame_count(duration_sec: f64, fps: u32) -> u32 {
    if duration_sec <= 0.0 || fps == 0 {
        return 1;
    }
    let frames = (duration_sec * f64::from(fps)).round();
    if frames < 1.0 {
        1
    } else {
        frames.min(f64::from(u32::MAX)) as u32
    }
}

/// Parse `4096x2160` / `4096×2160`; anything else falls back to 1920x1080.
/// The fallback is recorded in the render message, not hidden.
pub fn parse_resolution(resolution: &str) -> (u32, u32) {
    let normalized = resolution.replace('×', "x").replace('*', "x");
    let mut parts = normalized.split('x');
    let parsed = parts
        .next()
        .and_then(|w| w.trim().parse::<u32>().ok())
        .zip(parts.next().and_then(|h| h.trim().parse::<u32>().ok()));
    match parsed {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        _ => (1920, 1080),
    }
}

/// Build the spec from a persisted shot; fails closed when the shot belongs to
/// another film or its camera facts are unusable.
pub fn spec_from_shot(
    film_id: &str,
    shot: &ShotRow,
    revision: u32,
) -> Result<ShotRenderSpec, FilmError> {
    if shot.film_id != film_id {
        return Err(FilmError::NotFound(format!(
            "shot {} does not belong to film {film_id}",
            shot.shot_id
        )));
    }
    if shot.frame_rate == 0 {
        return Err(FilmError::Invalid(format!(
            "shot {} has no frame rate; it cannot be rendered",
            shot.shot_id
        )));
    }
    let (width, height) = parse_resolution(&shot.resolution);
    Ok(ShotRenderSpec {
        film_id: film_id.to_string(),
        shot_id: shot.shot_id.clone(),
        label: shot.label.clone(),
        revision,
        frame_start: 1,
        frame_end: frame_count(shot.duration_sec, shot.frame_rate),
        fps: shot.frame_rate,
        width,
        height,
        format: "png".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_count_is_at_least_one() {
        assert_eq!(frame_count(0.0, 24), 1);
        assert_eq!(frame_count(1.0, 24), 24);
        assert_eq!(frame_count(3.5, 24), 84);
    }

    #[test]
    fn resolution_parses_both_separators_and_falls_back_honestly() {
        assert_eq!(parse_resolution("4096x2160"), (4096, 2160));
        assert_eq!(parse_resolution("4096×2160"), (4096, 2160));
        assert_eq!(parse_resolution("unknown"), (1920, 1080));
        assert_eq!(parse_resolution("0x0"), (1920, 1080));
    }

    #[test]
    fn the_default_probe_names_the_owning_branch() {
        let status = UnwiredRenderEngine.probe();
        assert!(!status.is_available());
        assert!(status
            .message
            .unwrap_or_default()
            .contains("desktop/11-film-unreal"));
    }
}
