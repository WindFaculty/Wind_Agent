//! One thing the agent did on the desktop of a machine.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, SessionId, ToolCallId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuiAction {
    Click,
    DoubleClick,
    RightClick,
    TypeText,
    PressKey,
    Hotkey,
    Scroll,
    SetValue,
    LaunchApp,
    BringToFront,
}

impl GuiAction {
    /// Also the name of the driver tool that does it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::DoubleClick => "double_click",
            Self::RightClick => "right_click",
            Self::TypeText => "type_text",
            Self::PressKey => "press_key",
            Self::Hotkey => "hotkey",
            Self::Scroll => "scroll",
            Self::SetValue => "set_value",
            Self::LaunchApp => "launch_app",
            Self::BringToFront => "bring_to_front",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GuiStep {
    /// When the action was sent; the picture is taken a moment later.
    pub at_ms: SafeU64,
    pub session_id: SessionId,
    pub tool_call_id: ToolCallId,
    pub action: GuiAction,
    /// One short line, in Vietnamese.
    pub summary: String,
    /// What was typed, the keys, the scroll direction or the app.
    pub text: Option<String>,
    /// It went into a password field, so `text` is left out.
    pub secret: bool,
    /// Where it acted, in screen pixels.
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    pub ok: bool,
    /// The whole screen just after the action, a PNG in base64.
    pub screen_png_b64: Option<String>,
}
