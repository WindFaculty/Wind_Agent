//! Desktop bridge port and identity vocabulary.
//!
//! The bridge prefers the accessibility/API path; coordinate clicks are an
//! explicitly guarded fallback. Identity and focus are verified before any
//! effect so a restarted or refocused application cannot be written by mistake.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use wind_integration_sdk::ArtifactRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Bounds {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

/// Identity of the window an effect targets. A title alone is not enough: the
/// process id, its start-time generation, the window handle and the target
/// workspace must all match (AC09).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowIdentity {
    pub process_id: u32,
    /// Process start time / restart generation. A restarted process keeps the
    /// same image name but gets a new generation.
    pub process_generation: u64,
    pub window_title: String,
    pub window_handle: String,
    pub workspace: String,
    pub dpi: u32,
    pub bounds: Bounds,
}

/// The stable identity of an application window: PID + generation + HWND +
/// workspace target. The display-only fields (DPI, bounds) are intentionally
/// excluded because they are re-checked separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppIdentity {
    pub process_id: u32,
    pub process_generation: u64,
    pub window_handle: String,
    pub workspace: String,
}

impl AppIdentity {
    /// The application identity carried by a window observation.
    pub fn of(window: &WindowIdentity) -> Self {
        Self {
            process_id: window.process_id,
            process_generation: window.process_generation,
            window_handle: window.window_handle.clone(),
            workspace: window.workspace.clone(),
        }
    }

    pub fn matches(&self, window: &WindowIdentity) -> bool {
        self.process_id == window.process_id
            && self.process_generation == window.process_generation
            && self.window_handle == window.window_handle
            && self.workspace == window.workspace
    }
}

/// Refuse an effect whose target no longer matches the observation: the window
/// was replaced, the process restarted, or the workspace changed.
pub fn require_fresh_target(
    expected: &AppIdentity,
    current: &WindowIdentity,
) -> Result<(), BridgeError> {
    if !expected.matches(current) {
        return Err(BridgeError::StaleTarget {
            reason: format!(
                "target changed: expected pid {} gen {} hwnd {:?} workspace {:?}, found pid {} gen {} hwnd {:?} workspace {:?}",
                expected.process_id,
                expected.process_generation,
                expected.window_handle,
                expected.workspace,
                current.process_id,
                current.process_generation,
                current.window_handle,
                current.workspace,
            ),
        });
    }
    Ok(())
}

/// One accessible control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub name: String,
    pub control_type: String,
    pub bounds: Bounds,
    pub enabled: bool,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AppStatus {
    Running,
    Hung,
    Closed,
    Protected,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BridgeError {
    #[error("application {0:?} was not found")]
    AppNotFound(String),
    #[error("no window is attached")]
    NotAttached,
    #[error("the window is gone")]
    WindowGone,
    #[error("the application is not responding")]
    Hung,
    #[error("the UI is protected (elevation/secure desktop)")]
    Protected,
    #[error("control {0:?} was not found")]
    ControlNotFound(String),
    #[error("the observation is stale (expected revision {expected}, found {found})")]
    StaleObservation { expected: u64, found: u64 },
    #[error("the window identity changed (expected {expected}, found {found})")]
    IdentityChanged { expected: String, found: String },
    #[error("the target is stale: {reason}")]
    StaleTarget { reason: String },
    #[error("the user took over mouse/keyboard input; automation is paused")]
    UserTakeover,
    #[error("save failed: {0}")]
    Save(String),
    #[error("reopen failed: {0}")]
    Reopen(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

/// The mechanics a desktop adapter needs. Implementations may use UI
/// Automation; this port keeps the adapter testable and platform-neutral.
pub trait DesktopBridge {
    fn status(&self) -> AppStatus;
    fn attach(&mut self, app: &str) -> Result<WindowIdentity, BridgeError>;
    fn observe(&mut self) -> Result<crate::observation::DesktopObservation, BridgeError>;
    fn focus(&mut self, control: &str) -> Result<(), BridgeError>;
    fn set_text(&mut self, control: &str, value: &str) -> Result<(), BridgeError>;
    fn save_artifact(&mut self, path: &str) -> Result<ArtifactRef, BridgeError>;
    fn reopen_and_verify(&mut self, path: &str) -> Result<serde_json::Value, BridgeError>;

    /// The guarded visual fallback: only called after identity/focus/DPI were
    /// re-checked against a fresh screenshot.
    fn click_coordinates(
        &mut self,
        x: i32,
        y: i32,
        expected: &WindowIdentity,
    ) -> Result<(), BridgeError>;
}
