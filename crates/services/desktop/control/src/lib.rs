//! Windows desktop control for the Freefall-style virtual assistant.
//!
//! Provides screen/window capture with coordinate metadata, UI Automation
//! element snapshots (read plus background invoke/value/focus actions),
//! `SendInput` drive-mode input, a low-level keyboard/mouse monitor for the
//! Esc-twice kill switch and user-takeover pause, and shell `open`.
//!
//! On non-Windows targets every function returns an unsupported error so the
//! rest of the workspace still compiles.

pub mod types;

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

pub use types::{
    ActivityKind, AxSnapshot, CaptureTarget, CapturedFrame, DisplayInfo, ElementInfo, InputEvent,
    InputMonitor, MouseButton, Rect, WindowInfo,
};
