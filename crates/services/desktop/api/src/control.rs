//! Seeing and driving the desktop of the person at the machine.

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

/// Screen-space rectangle (physical pixels unless noted otherwise).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let right = self.x.saturating_add(self.width as i32);
        let bottom = self.y.saturating_add(self.height as i32);
        x >= self.x && x < right && y >= self.y && y < bottom
    }

    #[must_use]
    pub fn center(&self) -> (i32, i32) {
        (
            self.x + (self.width as i32) / 2,
            self.y + (self.height as i32) / 2,
        )
    }

    #[must_use]
    pub fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// A capturable display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

/// A top-level desktop window plus its owning process identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// `window:<hwnd>` identifier used by the assistant protocol.
    pub id: String,
    pub hwnd: usize,
    pub title: String,
    pub pid: u32,
    /// Executable file name, e.g. `msedge.exe`.
    pub process_name: String,
    pub rect: Rect,
    pub is_foreground: bool,
}

impl WindowInfo {
    #[must_use]
    pub fn app_label(&self) -> String {
        if self.title.trim().is_empty() {
            self.process_name.clone()
        } else {
            format!("{} — {}", self.process_name, self.title.trim())
        }
    }
}

/// One accessibility element in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementInfo {
    /// 1-based index referenced as `#N`.
    pub index: u32,
    /// Lower-case control type name, e.g. `button`, `edit`, `listitem`.
    pub role: String,
    pub name: String,
    /// Current value for non-secure value fields. Always `None` for passwords.
    pub value: Option<String>,
    /// Screen-space bounds.
    pub bounds: Rect,
    pub enabled: bool,
    pub is_password: bool,
    pub focused: bool,
    /// Supported actions: `invoke`, `value`, `focus`.
    pub patterns: Vec<String>,
}

/// Snapshot of the accessibility tree of one window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxSnapshot {
    pub snapshot_id: String,
    pub window_id: String,
    pub app_name: String,
    pub elements: Vec<ElementInfo>,
    pub truncated: bool,
}

/// Where to capture from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureTarget {
    /// Full screen (or `monitor:<id>` / `all`), defaulting to the primary display.
    Screen(Option<String>),
    /// One top-level window (`window:<hwnd>`).
    Window(String),
}

/// Captured RGB24 frame plus the coordinate mapping back to screen pixels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedFrame {
    /// Encoded/frame image width in pixels.
    pub width: u32,
    pub height: u32,
    /// Screen-space position of the captured region's top-left corner.
    pub origin_x: i32,
    pub origin_y: i32,
    /// Unscaled capture width/height in physical screen pixels.
    pub source_width: u32,
    pub source_height: u32,
    #[serde(with = "crate::bytes")]
    pub rgb: Vec<u8>,
    pub source_title: String,
    pub captured_ms: i64,
}

impl CapturedFrame {
    /// Converts a point in frame pixels to physical screen coordinates.
    #[must_use]
    pub fn frame_to_screen(&self, x: f64, y: f64) -> (i32, i32) {
        if self.width == 0 || self.height == 0 {
            return (self.origin_x, self.origin_y);
        }
        let sx = x * f64::from(self.source_width) / f64::from(self.width);
        let sy = y * f64::from(self.source_height) / f64::from(self.height);
        (
            self.origin_x + sx.round() as i32,
            self.origin_y + sy.round() as i32,
        )
    }

    /// Converts a physical screen point to frame pixels (may fall outside the frame).
    #[must_use]
    pub fn screen_to_frame(&self, x: i32, y: i32) -> (f64, f64) {
        if self.source_width == 0 || self.source_height == 0 {
            return (0.0, 0.0);
        }
        let fx =
            f64::from(x - self.origin_x) * f64::from(self.width) / f64::from(self.source_width);
        let fy =
            f64::from(y - self.origin_y) * f64::from(self.height) / f64::from(self.source_height);
        (fx, fy)
    }

    /// True when a physical screen point lies inside the captured region.
    #[must_use]
    pub fn contains_screen(&self, x: i32, y: i32) -> bool {
        x >= self.origin_x
            && y >= self.origin_y
            && x < self.origin_x + self.source_width as i32
            && y < self.origin_y + self.source_height as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" | "l" => Some(Self::Left),
            "right" | "r" => Some(Self::Right),
            "middle" | "m" => Some(Self::Middle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityKind {
    Keyboard,
    Mouse,
}

/// Event produced by the low-level input monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    /// A real user key press or mouse action (debounced).
    UserActivity { kind: ActivityKind },
    /// Esc pressed twice within the kill-switch window.
    EmergencyStop,
    /// Nothing watches the keyboard and the mouse any more, so the person
    /// could not stop what runs: everything must stop.
    MonitorLost,
}

/// The desktop of the machine. A call may take a while and does not block the
/// thread that waits for it. Errors are sentences for people.
pub trait DesktopControl: Send + Sync {
    /// Best-effort release of inputs held by the assistant at task end.
    fn release_inputs(&self, keys: Vec<String>, buttons: Vec<MouseButton>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for key in keys {
                let _ = self.key_up(&key).await;
            }
            for button in buttons {
                let _ = self.mouse_up(button).await;
            }
        })
    }

    /// Makes this process measure the screen in physical pixels.
    fn prepare(&self);

    fn capture<'a>(
        &'a self,
        target: &'a CaptureTarget,
        max_width: u32,
    ) -> BoxFuture<'a, Result<CapturedFrame, String>>;
    fn cursor<'a>(&'a self) -> BoxFuture<'a, Option<(i32, i32)>>;
    fn foreground_window<'a>(&'a self) -> BoxFuture<'a, Option<WindowInfo>>;
    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>>;
    fn window<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>>;
    fn focus_window<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<(), String>>;

    /// The executable of a process, when it can be told.
    fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>>;
    /// Process of the app shown inside a frame window (Store apps).
    fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>>;

    /// The accessibility tree of a window. The next three calls act on an
    /// element of a tree read before.
    fn read_ax<'a>(
        &'a self,
        window_id: &'a str,
        max_elements: usize,
    ) -> BoxFuture<'a, Result<AxSnapshot, String>>;
    fn invoke<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
    ) -> BoxFuture<'a, Result<String, String>>;
    fn set_value<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
        text: &'a str,
    ) -> BoxFuture<'a, Result<String, String>>;
    fn focus_element<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
    ) -> BoxFuture<'a, Result<String, String>>;

    fn move_to<'a>(&'a self, x: i32, y: i32) -> BoxFuture<'a, Result<(), String>>;
    fn click<'a>(
        &'a self,
        x: i32,
        y: i32,
        button: MouseButton,
        count: u32,
    ) -> BoxFuture<'a, Result<(), String>>;
    fn drag<'a>(
        &'a self,
        from: (i32, i32),
        to: (i32, i32),
        button: MouseButton,
    ) -> BoxFuture<'a, Result<(), String>>;
    fn scroll<'a>(&'a self, x: i32, y: i32, dx: i32, dy: i32) -> BoxFuture<'a, Result<(), String>>;
    fn type_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// Presses keys together, such as `ctrl+s`.
    fn press<'a>(&'a self, chord: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn key_down<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn key_up<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn mouse_down<'a>(&'a self, button: MouseButton) -> BoxFuture<'a, Result<(), String>>;
    fn mouse_up<'a>(&'a self, button: MouseButton) -> BoxFuture<'a, Result<(), String>>;

    /// Opens an app, a file or an address.
    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>>;

    /// Reports what the person does with the keyboard and the mouse until the
    /// answer is dropped.
    fn watch_input<'a>(
        &'a self,
        events: UnboundedSender<InputEvent>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>>;
}
