//! Windows implementation of the desktop-control crate.

mod ax;
mod capture;
mod hooks;
mod input;
mod keys;
mod shell;
mod window;

pub use ax::{read_ax, uia_focus, uia_invoke, uia_set_value};
pub use capture::{capture_frame, list_displays};
pub(crate) use hooks::MonitorHandle;
pub use hooks::start_input_monitor;
pub use input::{
    cursor_position, drive_click, drive_drag, drive_key_down, drive_key_up, drive_mouse_down,
    drive_mouse_up, drive_move, drive_press_chord, drive_scroll, drive_type_text,
    init_process_dpi_awareness,
};
pub use shell::open_target;
pub use window::{
    focus_window, foreground_window, hosted_process_id, list_windows_info, process_path,
    window_info,
};
