//! Desktop observations and the visual-fallback record.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use wind_kernel::Timestamp;

use crate::bridge::{AppStatus, Control, WindowIdentity};

/// A snapshot of the attached window and its controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopObservation {
    pub identity: WindowIdentity,
    pub controls: Vec<Control>,
    pub screenshot_ref: String,
    pub observed_at: Timestamp,
    pub revision: u64,
    pub layout_revision: u64,
    pub focused_control: Option<String>,
    pub status: AppStatus,
}

impl DesktopObservation {
    pub fn control(&self, name: &str) -> Option<&Control> {
        self.controls.iter().find(|control| control.name == name)
    }

    pub fn to_payload(&self) -> Value {
        json!({
            "window": self.identity,
            "controls": self.controls,
            "screenshot_ref": self.screenshot_ref,
            "revision": self.revision,
            "layout_revision": self.layout_revision,
            "focused_control": self.focused_control,
            "status": self.status,
        })
    }
}

/// A coordinate fallback that was actually used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualFallback {
    pub x: i32,
    pub y: i32,
    pub screenshot_ref: String,
    pub revision: u64,
}
