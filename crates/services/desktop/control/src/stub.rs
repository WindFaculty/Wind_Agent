//! Non-Windows stubs so the workspace still compiles on other hosts.

use tokio::sync::mpsc::UnboundedSender;

use crate::{
    AxSnapshot, CaptureTarget, CapturedFrame, DisplayInfo, InputEvent, InputMonitor, MouseButton,
    WindowInfo,
};

const UNSUPPORTED: &str = "Điều khiển màn hình desktop chỉ được hỗ trợ trên Windows.";

pub fn init_process_dpi_awareness() {}

pub fn list_displays() -> Vec<DisplayInfo> {
    Vec::new()
}

pub fn capture_frame(_target: &CaptureTarget, _max_width: u32) -> Result<CapturedFrame, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn hosted_process_id(_hwnd: usize) -> Option<u32> {
    None
}

pub fn process_path(_pid: u32) -> Option<String> {
    None
}

pub fn foreground_window() -> Option<WindowInfo> {
    None
}

pub fn list_windows_info() -> Vec<WindowInfo> {
    Vec::new()
}

pub fn window_info(_window_id: &str) -> Result<WindowInfo, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn focus_window(_window_id: &str) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn read_ax(_window_id: &str, _max_elements: usize) -> Result<AxSnapshot, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn uia_invoke(
    _snapshot_id: &str,
    _index: u32,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn uia_set_value(
    _snapshot_id: &str,
    _index: u32,
    _text: &str,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn uia_focus(
    _snapshot_id: &str,
    _index: u32,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn cursor_position() -> Option<(i32, i32)> {
    None
}

pub fn drive_move(_x: i32, _y: i32) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_click(
    _x: i32,
    _y: i32,
    _button: MouseButton,
    _count: u32,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_drag(
    _x1: i32,
    _y1: i32,
    _x2: i32,
    _y2: i32,
    _button: MouseButton,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_scroll(_x: i32, _y: i32, _dx: i32, _dy: i32) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_type_text(
    _text: &str,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_press_chord(_chord: &str) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_key_down(_name: &str) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_key_up(_name: &str) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_mouse_down(_button: MouseButton) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn drive_mouse_up(_button: MouseButton) -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

pub fn open_target(_target: &str) -> Result<String, String> {
    Err(UNSUPPORTED.to_string())
}

pub fn start_input_monitor(_events: UnboundedSender<InputEvent>) -> Result<InputMonitor, String> {
    Err(UNSUPPORTED.to_string())
}
