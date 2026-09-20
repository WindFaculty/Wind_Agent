//! Guarded visual coordinate fallback (WA05.P4.T1/T2).
//!
//! Coordinates are only used when the window identity, DPI, layout and focus
//! still match the observation the caller acted on. Otherwise the decision is
//! to reobserve or abort — never to click stale coordinates.

use crate::bridge::Bounds;
use crate::observation::DesktopObservation;

/// The state the caller believed when it requested an effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedState {
    pub window_handle: String,
    pub process_id: u32,
    /// Process start-time generation, when the caller pinned it (AC09).
    pub process_generation: Option<u64>,
    /// Target workspace, when the caller pinned it (AC09).
    pub workspace: Option<String>,
    pub dpi: u32,
    pub revision: u64,
    pub layout_revision: u64,
    pub focused_control: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackDecision {
    UseCoordinates {
        x: i32,
        y: i32,
        screenshot_ref: String,
        bounds: Bounds,
    },
    Reobserve {
        reason: String,
    },
    Abort {
        reason: String,
    },
}

/// Decide whether the coordinate fallback is safe for `target_control`.
pub fn plan_fallback(
    expected: &ExpectedState,
    current: &DesktopObservation,
    target_control: &str,
) -> FallbackDecision {
    if current.identity.window_handle != expected.window_handle
        || current.identity.process_id != expected.process_id
    {
        return FallbackDecision::Abort {
            reason: "window identity changed; the original target may be gone".to_string(),
        };
    }
    if expected
        .process_generation
        .is_some_and(|generation| current.identity.process_generation != generation)
    {
        return FallbackDecision::Abort {
            reason: "the process restarted; the original target is stale".to_string(),
        };
    }
    if expected
        .workspace
        .as_deref()
        .is_some_and(|workspace| current.identity.workspace != workspace)
    {
        return FallbackDecision::Abort {
            reason: "the target workspace changed; the original target is stale".to_string(),
        };
    }
    if current.identity.dpi != expected.dpi {
        return FallbackDecision::Reobserve {
            reason: "DPI changed; coordinates are no longer meaningful".to_string(),
        };
    }
    if current.revision != expected.revision
        || current.layout_revision != expected.layout_revision
    {
        return FallbackDecision::Reobserve {
            reason: "layout/revision changed since the observation".to_string(),
        };
    }
    if current.focused_control.as_deref() != expected.focused_control.as_deref() {
        return FallbackDecision::Reobserve {
            reason: "focus changed since the observation".to_string(),
        };
    }
    let Some(control) = current.control(target_control) else {
        return FallbackDecision::Abort {
            reason: format!("control {target_control:?} is not present in the fresh observation"),
        };
    };
    let (x, y) = control.bounds.center();
    FallbackDecision::UseCoordinates {
        x,
        y,
        screenshot_ref: current.screenshot_ref.clone(),
        bounds: control.bounds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{AppStatus, Control, WindowIdentity};

    fn observation(dpi: u32, revision: u64, focus: &str) -> DesktopObservation {
        let bounds = Bounds {
            x: 0,
            y: 0,
            width: 100,
            height: 50,
        };
        DesktopObservation {
            identity: WindowIdentity {
                process_id: 42,
                process_generation: 1,
                window_title: "WindPad".to_string(),
                window_handle: "0xabc".to_string(),
                workspace: "D:/windpad-workspace".to_string(),
                dpi,
                bounds,
            },
            controls: vec![Control {
                name: "Body".to_string(),
                control_type: "Edit".to_string(),
                bounds,
                enabled: true,
                value: String::new(),
            }],
            screenshot_ref: "shot://1".to_string(),
            observed_at: crate::fixture::fixture_time(),
            revision,
            layout_revision: revision,
            focused_control: Some(focus.to_string()),
            status: AppStatus::Running,
        }
    }

    fn expected(observation: &DesktopObservation) -> ExpectedState {
        ExpectedState {
            window_handle: observation.identity.window_handle.clone(),
            process_id: observation.identity.process_id,
            process_generation: Some(observation.identity.process_generation),
            workspace: Some(observation.identity.workspace.clone()),
            dpi: observation.identity.dpi,
            revision: observation.revision,
            layout_revision: observation.layout_revision,
            focused_control: observation.focused_control.clone(),
        }
    }

    #[test]
    fn unchanged_state_allows_coordinates() {
        let current = observation(96, 1, "Body");
        let decision = plan_fallback(&expected(&current), &current, "Body");
        assert!(matches!(decision, FallbackDecision::UseCoordinates { .. }));
    }

    #[test]
    fn dpi_layout_and_focus_changes_reobserve() {
        let base = observation(96, 1, "Body");
        let dpi_changed = observation(120, 1, "Body");
        assert!(matches!(
            plan_fallback(&expected(&base), &dpi_changed, "Body"),
            FallbackDecision::Reobserve { .. }
        ));
        let layout_changed = observation(96, 2, "Body");
        assert!(matches!(
            plan_fallback(&expected(&base), &layout_changed, "Body"),
            FallbackDecision::Reobserve { .. }
        ));
        let focus_changed = observation(96, 1, "Title");
        assert!(matches!(
            plan_fallback(&expected(&base), &focus_changed, "Body"),
            FallbackDecision::Reobserve { .. }
        ));
    }

    #[test]
    fn a_changed_window_identity_aborts() {
        let base = observation(96, 1, "Body");
        let mut other = observation(96, 1, "Body");
        other.identity.window_handle = "0xdef".to_string();
        assert!(matches!(
            plan_fallback(&expected(&base), &other, "Body"),
            FallbackDecision::Abort { .. }
        ));
    }

    #[test]
    fn a_restart_or_workspace_change_aborts_the_stale_target() {
        let base = observation(96, 1, "Body");
        let mut restarted = observation(96, 1, "Body");
        restarted.identity.process_generation = 2;
        restarted.identity.window_handle = "0xdef".to_string();
        assert!(matches!(
            plan_fallback(&expected(&base), &restarted, "Body"),
            FallbackDecision::Abort { .. }
        ));

        let mut moved = observation(96, 1, "Body");
        moved.identity.workspace = "D:/other-workspace".to_string();
        assert!(matches!(
            plan_fallback(&expected(&base), &moved, "Body"),
            FallbackDecision::Abort { .. }
        ));
    }

    #[test]
    fn a_missing_control_aborts() {
        let base = observation(96, 1, "Body");
        assert!(matches!(
            plan_fallback(&expected(&base), &base, "SaveButton"),
            FallbackDecision::Abort { .. }
        ));
    }
}
