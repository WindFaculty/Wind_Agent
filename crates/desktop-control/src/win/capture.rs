//! Capture with coordinate metadata, layered on `windagent-platform`.

use std::time::{SystemTime, UNIX_EPOCH};

use windagent_platform::screen_capture::{capture_screen, capture_window, list_screens};

use crate::types::{CaptureTarget, CapturedFrame, DisplayInfo};

use super::window::window_info;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub fn list_displays() -> Vec<DisplayInfo> {
    list_screens()
        .into_iter()
        .map(|screen| DisplayInfo {
            id: screen.id,
            title: screen.title,
            x: screen.x,
            y: screen.y,
            width: screen.width,
            height: screen.height,
            is_primary: screen.is_primary,
        })
        .collect()
}

pub fn capture_frame(target: &CaptureTarget, max_width: u32) -> Result<CapturedFrame, String> {
    match target {
        CaptureTarget::Screen(target_id) => {
            let screens = list_screens();
            if screens.is_empty() {
                return Err("Không tìm thấy màn hình nào để chụp.".to_string());
            }
            let chosen = target_id
                .as_deref()
                .and_then(|id| screens.iter().find(|screen| screen.id == id))
                .or_else(|| screens.iter().find(|screen| screen.is_primary))
                .unwrap_or(&screens[0]);
            let raw = capture_screen(Some(&chosen.id), max_width)?;
            Ok(CapturedFrame {
                width: raw.width,
                height: raw.height,
                origin_x: chosen.x,
                origin_y: chosen.y,
                source_width: chosen.width,
                source_height: chosen.height,
                rgb: raw.rgb,
                source_title: raw.source_title,
                captured_ms: now_ms(),
            })
        }
        CaptureTarget::Window(window_id) => {
            let info = window_info(window_id)?;
            let raw = capture_window(window_id, max_width)?;
            Ok(CapturedFrame {
                width: raw.width,
                height: raw.height,
                origin_x: info.rect.x,
                origin_y: info.rect.y,
                source_width: info.rect.width.max(1),
                source_height: info.rect.height.max(1),
                rgb: raw.rgb,
                source_title: raw.source_title,
                captured_ms: now_ms(),
            })
        }
    }
}
