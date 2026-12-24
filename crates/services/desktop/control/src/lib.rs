//! Windows desktop control for the Freefall-style virtual assistant.
//!
//! Provides screen/window capture with coordinate metadata, UI Automation
//! element snapshots (read plus background invoke/value/focus actions),
//! `SendInput` drive-mode input, a low-level keyboard/mouse monitor for the
//! Esc-twice kill switch and user-takeover pause, and shell `open`.
//!
//! On non-Windows targets every function returns an unsupported error so the
//! rest of the workspace still compiles.

#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
mod stub;
#[cfg(not(windows))]
pub use stub::*;

use tokio::sync::mpsc::UnboundedSender;
pub use windagent_desktop_api::{
    ActivityKind, AxSnapshot, CaptureTarget, CapturedFrame, DesktopControl, DisplayInfo,
    ElementInfo, InputEvent, MouseButton, Rect, WindowInfo,
};

/// The desktop this process runs on.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalDesktop;

impl DesktopControl for LocalDesktop {
    fn prepare(&self) {
        init_process_dpi_awareness();
    }

    fn capture(&self, target: &CaptureTarget, max_width: u32) -> Result<CapturedFrame, String> {
        capture_frame(target, max_width)
    }

    fn cursor(&self) -> Option<(i32, i32)> {
        cursor_position()
    }

    fn foreground_window(&self) -> Option<WindowInfo> {
        foreground_window()
    }

    fn windows(&self) -> Vec<WindowInfo> {
        list_windows_info()
    }

    fn window(&self, window_id: &str) -> Result<WindowInfo, String> {
        window_info(window_id)
    }

    fn focus_window(&self, window_id: &str) -> Result<(), String> {
        focus_window(window_id)
    }

    fn read_ax(&self, window_id: &str, max_elements: usize) -> Result<AxSnapshot, String> {
        read_ax(window_id, max_elements)
    }

    fn invoke(&self, snapshot_id: &str, index: u32) -> Result<String, String> {
        uia_invoke(snapshot_id, index)
    }

    fn set_value(&self, snapshot_id: &str, index: u32, text: &str) -> Result<String, String> {
        uia_set_value(snapshot_id, index, text)
    }

    fn focus_element(&self, snapshot_id: &str, index: u32) -> Result<String, String> {
        uia_focus(snapshot_id, index)
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), String> {
        drive_move(x, y)
    }

    fn click(&self, x: i32, y: i32, button: MouseButton, count: u32) -> Result<(), String> {
        drive_click(x, y, button, count)
    }

    fn drag(&self, from: (i32, i32), to: (i32, i32), button: MouseButton) -> Result<(), String> {
        drive_drag(from.0, from.1, to.0, to.1, button)
    }

    fn scroll(&self, x: i32, y: i32, dx: i32, dy: i32) -> Result<(), String> {
        drive_scroll(x, y, dx, dy)
    }

    fn type_text(&self, text: &str) -> Result<(), String> {
        drive_type_text(text)
    }

    fn press(&self, chord: &str) -> Result<(), String> {
        drive_press_chord(chord)
    }

    fn key_down(&self, key: &str) -> Result<(), String> {
        drive_key_down(key)
    }

    fn key_up(&self, key: &str) -> Result<(), String> {
        drive_key_up(key)
    }

    fn mouse_down(&self, button: MouseButton) -> Result<(), String> {
        drive_mouse_down(button)
    }

    fn mouse_up(&self, button: MouseButton) -> Result<(), String> {
        drive_mouse_up(button)
    }

    fn open(&self, target: &str) -> Result<String, String> {
        open_target(target)
    }

    fn watch_input(&self, events: UnboundedSender<InputEvent>) -> Result<Box<dyn Send>, String> {
        Ok(Box::new(start_input_monitor(events)?))
    }
}

/// Handle that keeps the low-level input hooks alive until dropped.
pub struct InputMonitor {
    #[cfg(windows)]
    inner: crate::monitor::MonitorHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl InputMonitor {
    /// Stops the monitor synchronously.
    pub fn stop(mut self) {
        #[cfg(windows)]
        self.inner.stop();
        #[cfg(not(windows))]
        let _ = &mut self._private;
        std::mem::forget(self);
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.inner.stop();
    }
}
