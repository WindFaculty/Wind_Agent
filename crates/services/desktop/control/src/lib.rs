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

use futures_util::future::BoxFuture;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
pub use windagent_desktop_api::{
    ActivityKind, AxSnapshot, CaptureTarget, CapturedFrame, DesktopControl, DisplayInfo,
    ElementInfo, InputEvent, MouseButton, Rect, WindowInfo,
};

/// The desktop this process runs on.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalDesktop;

/// The calls of the system block: they run on a blocking thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| format!("Lỗi điều khiển máy: {error}"))?
}

async fn cancellable<T: Send + 'static>(
    work: impl FnOnce(CancellationToken) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let cancel = CancellationToken::new();
    let _on_drop = cancel.clone().drop_guard();
    blocking(move || {
        check_cancelled(&cancel)?;
        work(cancel)
    })
    .await
}

fn check_cancelled(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Đã hủy thao tác điều khiển máy.".to_string())
    } else {
        Ok(())
    }
}

macro_rules! blocking {
    ($work:expr) => {
        Box::pin(cancellable(move |_| $work))
    };
}

/// For a call that says nothing when it fails.
macro_rules! looked_up {
    ($work:expr) => {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || $work)
                .await
                .unwrap_or_default()
        })
    };
}

impl DesktopControl for LocalDesktop {
    fn prepare(&self) {
        init_process_dpi_awareness();
    }

    fn capture<'a>(
        &'a self,
        target: &'a CaptureTarget,
        max_width: u32,
    ) -> BoxFuture<'a, Result<CapturedFrame, String>> {
        let target = target.clone();
        blocking!(capture_frame(&target, max_width))
    }

    fn cursor<'a>(&'a self) -> BoxFuture<'a, Option<(i32, i32)>> {
        looked_up!(cursor_position())
    }

    fn foreground_window<'a>(&'a self) -> BoxFuture<'a, Option<WindowInfo>> {
        looked_up!(foreground_window())
    }

    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>> {
        looked_up!(list_windows_info())
    }

    fn window<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>> {
        let window_id = window_id.to_string();
        blocking!(window_info(&window_id))
    }

    fn focus_window<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let window_id = window_id.to_string();
        blocking!(focus_window(&window_id))
    }

    fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>> {
        looked_up!(process_path(pid))
    }

    fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>> {
        looked_up!(hosted_process_id(hwnd))
    }

    fn read_ax<'a>(
        &'a self,
        window_id: &'a str,
        max_elements: usize,
    ) -> BoxFuture<'a, Result<AxSnapshot, String>> {
        let window_id = window_id.to_string();
        blocking!({
            init_process_dpi_awareness();
            read_ax(&window_id, max_elements)
        })
    }

    fn invoke<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
    ) -> BoxFuture<'a, Result<String, String>> {
        let snapshot_id = snapshot_id.to_string();
        Box::pin(cancellable(move |cancel| {
            uia_invoke(&snapshot_id, index, &cancel)
        }))
    }

    fn set_value<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
        text: &'a str,
    ) -> BoxFuture<'a, Result<String, String>> {
        let (snapshot_id, text) = (snapshot_id.to_string(), text.to_string());
        Box::pin(cancellable(move |cancel| {
            uia_set_value(&snapshot_id, index, &text, &cancel)
        }))
    }

    fn focus_element<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
    ) -> BoxFuture<'a, Result<String, String>> {
        let snapshot_id = snapshot_id.to_string();
        Box::pin(cancellable(move |cancel| {
            uia_focus(&snapshot_id, index, &cancel)
        }))
    }

    fn move_to<'a>(&'a self, x: i32, y: i32) -> BoxFuture<'a, Result<(), String>> {
        blocking!(drive_move(x, y))
    }

    fn click<'a>(
        &'a self,
        x: i32,
        y: i32,
        button: MouseButton,
        count: u32,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(cancellable(move |cancel| {
            drive_click(x, y, button, count, &cancel)
        }))
    }

    fn drag<'a>(
        &'a self,
        from: (i32, i32),
        to: (i32, i32),
        button: MouseButton,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(cancellable(move |cancel| {
            drive_drag(from.0, from.1, to.0, to.1, button, &cancel)
        }))
    }

    fn scroll<'a>(&'a self, x: i32, y: i32, dx: i32, dy: i32) -> BoxFuture<'a, Result<(), String>> {
        blocking!(drive_scroll(x, y, dx, dy))
    }

    fn type_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let text = text.to_string();
        Box::pin(cancellable(move |cancel| drive_type_text(&text, &cancel)))
    }

    fn press<'a>(&'a self, chord: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let chord = chord.to_string();
        blocking!(drive_press_chord(&chord))
    }

    fn key_down<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let key = key.to_string();
        blocking!(drive_key_down(&key))
    }

    fn key_up<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let key = key.to_string();
        blocking!(drive_key_up(&key))
    }

    fn mouse_down<'a>(&'a self, button: MouseButton) -> BoxFuture<'a, Result<(), String>> {
        blocking!(drive_mouse_down(button))
    }

    fn mouse_up<'a>(&'a self, button: MouseButton) -> BoxFuture<'a, Result<(), String>> {
        blocking!(drive_mouse_up(button))
    }

    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>> {
        let target = target.to_string();
        blocking!(open_target(&target))
    }

    fn watch_input<'a>(
        &'a self,
        events: UnboundedSender<InputEvent>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
        Box::pin(async move {
            cancellable(move |_| Ok(Box::new(start_input_monitor(events)?) as Box<dyn Send>)).await
        })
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
    }
}
