use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Position, Size, WebviewWindow, Window,
    WindowEvent, async_runtime,
};

const WINDOW_STATE_FILE: &str = "window-state.json";
const WINDOW_STATE_VERSION: u8 = 1;
const MIN_WIDTH: u32 = 640;
const MIN_HEIGHT: u32 = 520;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowState {
    pub version: u8,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct Tracker {
    current: Option<WindowState>,
    last_saved: Option<WindowState>,
    restored: bool,
    pending_maximize: bool,
}

pub struct WindowStateStore {
    path: PathBuf,
    tracker: Mutex<Tracker>,
    save_scheduled: AtomicBool,
}

impl WindowStateStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join(WINDOW_STATE_FILE),
            tracker: Mutex::new(Tracker::default()),
            save_scheduled: AtomicBool::new(false),
        }
    }

    pub fn restore_main_window(&self, app: &AppHandle) {
        let saved = load_from_path(&self.path);
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let monitors = available_monitor_rects(&window);
        let restored_state = saved.and_then(|state| fit_within_monitors(state, &monitors));

        if let Some(state) = restored_state {
            let _ = window.set_size(Size::Physical(PhysicalSize::new(state.width, state.height)));
            let _ =
                window.set_position(Position::Physical(PhysicalPosition::new(state.x, state.y)));
            let mut tracker = self.tracker.lock().unwrap();
            tracker.current = Some(state);
            tracker.last_saved = Some(state);
            tracker.pending_maximize = state.maximized;
            tracker.restored = true;
        } else {
            let mut tracker = self.tracker.lock().unwrap();
            tracker.restored = true;
        }
    }

    pub fn take_pending_maximize(&self) -> bool {
        let mut tracker = self.tracker.lock().unwrap();
        let pending = tracker.pending_maximize;
        tracker.pending_maximize = false;
        pending
    }

    pub fn record_window(&self, window: &Window) -> bool {
        let Some(next) = self.capture_state(window) else {
            return false;
        };
        let mut tracker = self.tracker.lock().unwrap();
        if !tracker.restored || tracker.current == Some(next) {
            return false;
        }
        tracker.current = Some(next);
        true
    }

    pub fn flush(&self) {
        let state = {
            let tracker = self.tracker.lock().unwrap();
            match tracker.current {
                Some(current) if tracker.last_saved != Some(current) => current,
                _ => return,
            }
        };
        if save_to_path(&self.path, state).is_ok() {
            let mut tracker = self.tracker.lock().unwrap();
            if tracker.current == Some(state) {
                tracker.last_saved = Some(state);
            }
        } else {
            tracing::warn!(event = "window_state_save_failed");
        }
    }

    fn capture_state(&self, window: &Window) -> Option<WindowState> {
        if window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(false) {
            return None;
        }
        let maximized = window.is_maximized().unwrap_or(false);
        if maximized {
            let previous = self.tracker.lock().unwrap().current;
            if let Some(prev) = previous {
                return Some(WindowState {
                    maximized: true,
                    ..prev
                });
            }
            // No prior unmaximized bounds yet; fall back to current geometry so
            // maximized state is still preserved on restart.
        }
        let pos = window.outer_position().ok()?;
        let size = window.inner_size().ok()?;
        if !is_valid_geometry(pos.x, pos.y, size.width, size.height) {
            return None;
        }
        Some(WindowState {
            version: WINDOW_STATE_VERSION,
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            maximized,
        })
    }

    fn schedule_flush(&self, app: &AppHandle) {
        if self.save_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let handle = app.clone();
        async_runtime::spawn(async move {
            tokio::time::sleep(SAVE_DEBOUNCE).await;
            if let Some(store) = handle.try_state::<WindowStateStore>() {
                store.save_scheduled.store(false, Ordering::Release);
                store.flush();
            }
        });
    }
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    let Some(store) = window.try_state::<WindowStateStore>() else {
        return;
    };
    match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            if store.record_window(window) {
                store.schedule_flush(window.app_handle());
            }
        }
        WindowEvent::CloseRequested { .. } => {
            let _ = store.record_window(window);
            store.flush();
        }
        _ => {}
    }
}

fn available_monitor_rects(window: &WebviewWindow) -> Vec<MonitorRect> {
    window
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|monitor| {
            let area = monitor.work_area();
            MonitorRect {
                x: area.position.x,
                y: area.position.y,
                width: area.size.width,
                height: area.size.height,
            }
        })
        .collect()
}

fn is_valid_geometry(x: i32, y: i32, width: u32, height: u32) -> bool {
    width >= MIN_WIDTH && height >= MIN_HEIGHT && x > -16_000 && y > -16_000
}

pub fn parse_window_state(raw: &str) -> Option<WindowState> {
    let state: WindowState = serde_json::from_str(raw).ok()?;
    if state.version != WINDOW_STATE_VERSION {
        return None;
    }
    if !is_valid_geometry(state.x, state.y, state.width, state.height) {
        return None;
    }
    Some(state)
}

pub fn load_from_path(path: &Path) -> Option<WindowState> {
    let raw = fs::read_to_string(path).ok()?;
    parse_window_state(&raw)
}

pub fn save_to_path(path: &Path, state: WindowState) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = serde_json::to_vec(&state).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &serialized)?;
    if fs::rename(&tmp, path).is_err() {
        // On Windows, rename fails when the target file already exists.
        fs::write(path, &serialized)?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

fn overlap_area(state: WindowState, monitor: MonitorRect) -> i64 {
    let x1 = i64::from(state.x).max(i64::from(monitor.x));
    let y1 = i64::from(state.y).max(i64::from(monitor.y));
    let x2 = (i64::from(state.x) + i64::from(state.width))
        .min(i64::from(monitor.x) + i64::from(monitor.width));
    let y2 = (i64::from(state.y) + i64::from(state.height))
        .min(i64::from(monitor.y) + i64::from(monitor.height));
    (x2 - x1).max(0) * (y2 - y1).max(0)
}

fn center_distance_sq(state: WindowState, monitor: MonitorRect) -> i128 {
    let wx = i128::from(state.x) + i128::from(state.width) / 2;
    let wy = i128::from(state.y) + i128::from(state.height) / 2;
    let mx = i128::from(monitor.x) + i128::from(monitor.width) / 2;
    let my = i128::from(monitor.y) + i128::from(monitor.height) / 2;
    let dx = wx - mx;
    let dy = wy - my;
    dx * dx + dy * dy
}

pub fn fit_within_monitors(state: WindowState, monitors: &[MonitorRect]) -> Option<WindowState> {
    if monitors.is_empty() {
        return None;
    }
    let target = monitors.iter().copied().max_by(|a, b| {
        overlap_area(state, *a)
            .cmp(&overlap_area(state, *b))
            .then_with(|| center_distance_sq(state, *b).cmp(&center_distance_sq(state, *a)))
    })?;

    if target.width == 0 || target.height == 0 {
        return None;
    }

    let min_w = MIN_WIDTH.min(target.width);
    let min_h = MIN_HEIGHT.min(target.height);
    let width = state.width.clamp(min_w, target.width);
    let height = state.height.clamp(min_h, target.height);

    let max_x = i64::from(target.x) + i64::from(target.width) - i64::from(width);
    let max_y = i64::from(target.y) + i64::from(target.height) - i64::from(height);
    let x = i64::from(state.x).clamp(i64::from(target.x), max_x) as i32;
    let y = i64::from(state.y).clamp(i64::from(target.y), max_y) as i32;

    Some(WindowState {
        version: WINDOW_STATE_VERSION,
        x,
        y,
        width,
        height,
        maximized: state.maximized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary_monitor() -> MonitorRect {
        MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        }
    }

    fn second_monitor() -> MonitorRect {
        MonitorRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1040,
        }
    }

    #[test]
    fn round_trip_persists_and_loads_window_state() {
        let dir = std::env::temp_dir().join(format!("wa-winstate-{}", uuid::Uuid::new_v4()));
        let path = dir.join(WINDOW_STATE_FILE);
        let state = WindowState {
            version: WINDOW_STATE_VERSION,
            x: 120,
            y: 80,
            width: 1280,
            height: 820,
            maximized: true,
        };
        save_to_path(&path, state).unwrap();
        assert_eq!(load_from_path(&path), Some(state));

        // Overwriting an existing file succeeds cleanly on Windows.
        let updated = WindowState {
            maximized: false,
            x: 240,
            ..state
        };
        save_to_path(&path, updated).unwrap();
        assert_eq!(load_from_path(&path), Some(updated));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_invalid_window_state_is_rejected() {
        assert_eq!(parse_window_state("not json"), None);
        assert_eq!(
            parse_window_state(
                r#"{"version":2,"x":0,"y":0,"width":1000,"height":700,"maximized":false}"#
            ),
            None
        );
        assert_eq!(
            parse_window_state(
                r#"{"version":1,"x":0,"y":0,"width":200,"height":700,"maximized":false}"#
            ),
            None
        );
        assert_eq!(
            parse_window_state(
                r#"{"version":1,"x":-32000,"y":-32000,"width":1000,"height":700,"maximized":false}"#
            ),
            None
        );
    }

    #[test]
    fn fit_within_monitors_keeps_valid_second_monitor_position() {
        let state = WindowState {
            version: WINDOW_STATE_VERSION,
            x: 2100,
            y: 120,
            width: 1200,
            height: 800,
            maximized: false,
        };
        let fitted = fit_within_monitors(state, &[primary_monitor(), second_monitor()]).unwrap();
        assert_eq!(fitted, state);
    }

    #[test]
    fn fit_within_monitors_clamps_disconnected_monitor_back_onto_primary() {
        let state = WindowState {
            version: WINDOW_STATE_VERSION,
            x: 2500,
            y: 100,
            width: 2400,
            height: 1200,
            maximized: true,
        };
        let fitted = fit_within_monitors(state, &[primary_monitor()]).unwrap();
        assert_eq!(
            fitted,
            WindowState {
                version: WINDOW_STATE_VERSION,
                x: 0,
                y: 0,
                width: 1920,
                height: 1040,
                maximized: true,
            }
        );
    }
}
