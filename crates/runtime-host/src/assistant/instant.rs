//! Instant commands: short English/Vietnamese phrases handled locally without
//! a planner model call. Results are ordinary command lines so they still pass
//! through the safety gate and the active mode.

use windagent_desktop_control::CapturedFrame;

use crate::desktop::commands::{Command, quoted_text};

const PAGE_FRACTION: f64 = 0.85;
const NOTCH_PIXELS: i64 = 120;
const DEFAULT_NOTCHES: i64 = 3;
const MAX_NOTCHES: i64 = 30;
const MAX_PAGES: i64 = 10;

fn strip_polite(mut text: &str) -> &str {
    loop {
        let lower = text.to_ascii_lowercase();
        let prefixes: &[&str] = &[
            "please ",
            "hey freefall ",
            "hey trợ lý ",
            "hey ",
            "freefall ",
            "can you ",
            "could you ",
            "would you ",
            "làm ơn ",
            "vui lòng ",
            "giúp tôi ",
            "hãy ",
        ];
        let mut stripped = false;
        for prefix in prefixes {
            if lower.starts_with(prefix)
                && let Some(rest) = text.get(prefix.len()..)
            {
                text = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    text
}

fn trim_polite_suffix(text: &str) -> &str {
    let lower = text.to_ascii_lowercase();
    for suffix in [" please", " làm ơn", " vui lòng", " giúp tôi"] {
        if lower.ends_with(suffix) {
            return text[..text.len() - suffix.len()].trim_end();
        }
    }
    text
}

fn has_task_conjunction(text: &str) -> bool {
    let lower = format!(
        " {} ",
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    );
    [
        " and ",
        " then ",
        " to ",
        " vào ",
        " rồi ",
        " sau đó ",
        " cho ",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn pointer_frame(frame: &CapturedFrame, cursor: Option<(i32, i32)>) -> Option<(i32, i32)> {
    let (x, y) = cursor?;
    if !frame.contains_screen(x, y) {
        return None;
    }
    let (fx, fy) = frame.screen_to_frame(x, y);
    Some((fx.round() as i32, fy.round() as i32))
}

fn fallback_point(frame: &CapturedFrame, cursor: Option<(i32, i32)>) -> (i32, i32) {
    pointer_frame(frame, cursor).unwrap_or((frame.width as i32 / 2, frame.height as i32 / 2))
}

/// Tries to match a local instant command. Returns `None` when the request is
/// not a simple phrase and should go to the planner model.
#[must_use]
pub fn match_instant(
    text: &str,
    foreground_is_browser: bool,
    cursor: Option<(i32, i32)>,
    frame: &CapturedFrame,
) -> Option<Vec<Command>> {
    let cleaned = strip_polite(text.trim());
    let cleaned = cleaned.trim_end_matches(['.', '!', '?', '。']);
    let cleaned = trim_polite_suffix(cleaned);
    if cleaned.is_empty() || cleaned.chars().count() > 240 {
        return None;
    }
    let lower = cleaned.to_lowercase();
    let compact = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let tokens: Vec<&str> = compact.split(' ').collect();

    // Shortcuts and browser-only phrases.
    match compact.as_str() {
        "next tab" | "tab next" | "tab tiếp theo" | "tab kế tiếp" | "tab sau" => {
            return Some(vec![Command::Press {
                chord: "ctrl+tab".to_string(),
            }]);
        }
        "previous tab" | "prev tab" | "tab trước" | "tab trước đó" | "tab previous" => {
            return Some(vec![Command::Press {
                chord: "ctrl+shift+tab".to_string(),
            }]);
        }
        "zoom in" | "phóng to" | "phóng lớn" => {
            return Some(vec![Command::Press {
                chord: "ctrl+=".to_string(),
            }]);
        }
        "zoom out" | "thu nhỏ" | "thu nhỏ lại" => {
            return Some(vec![Command::Press {
                chord: "ctrl+-".to_string(),
            }]);
        }
        "undo" | "hoàn tác" => {
            return Some(vec![Command::Press {
                chord: "ctrl+z".to_string(),
            }]);
        }
        _ => {}
    }
    if foreground_is_browser {
        let chord = match compact.as_str() {
            "find" | "tìm" | "tìm kiếm" => Some("ctrl+f"),
            "back" | "quay lại" => Some("alt+left"),
            "forward" | "tiến tới" => Some("alt+right"),
            "reload" | "tải lại" | "làm mới" => Some("ctrl+r"),
            "new tab" | "tab mới" => Some("ctrl+t"),
            _ => None,
        };
        if let Some(chord) = chord {
            return Some(vec![Command::Press {
                chord: chord.to_string(),
            }]);
        }
    }

    // Pointer clicks.
    match compact.as_str() {
        "click" | "left click" | "bấm" | "nhấp" => {
            let point = pointer_frame(frame, cursor)?;
            return Some(vec![Command::Click {
                x: point.0,
                y: point.1,
                button: windagent_desktop_control::MouseButton::Left,
                count: 1,
            }]);
        }
        "right click" | "chuột phải" | "click phải" => {
            let point = pointer_frame(frame, cursor)?;
            return Some(vec![Command::Click {
                x: point.0,
                y: point.1,
                button: windagent_desktop_control::MouseButton::Right,
                count: 1,
            }]);
        }
        "double click" | "double" | "nhấp đúp" | "click đúp" => {
            let point = pointer_frame(frame, cursor)?;
            return Some(vec![Command::Double {
                x: point.0,
                y: point.1,
            }]);
        }
        _ => {}
    }

    // Press a chord: "press ctrl+s", "nhấn alt+tab".
    if tokens.len() == 2
        && matches!(tokens[0], "press" | "nhấn" | "bấm phím")
        && !tokens[1].contains(' ')
    {
        // Use the original casing for the chord.
        let chord = cleaned.split_whitespace().nth(1)?.to_string();
        return Some(vec![Command::Press { chord }]);
    }

    // Scroll family.
    if let Some(commands) = match_scroll(&tokens, frame, cursor) {
        return Some(commands);
    }

    // Open app / folder / URL.
    if let Some(rest) = strip_verb(cleaned, &["open ", "mở "]) {
        let target = parse_open_arg(rest);
        if target.is_empty() || has_task_conjunction(&target) {
            return None;
        }
        return Some(vec![Command::Open { target }]);
    }

    // Type literal text.
    if let Some(rest) = strip_verb(cleaned, &["type ", "gõ ", "nhập "]) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('"') {
            let text = quoted_text(trimmed).ok()?;
            return Some(vec![Command::TypeText { text }]);
        }
        if has_task_conjunction(trimmed) || trimmed.chars().count() > 200 {
            return None;
        }
        return Some(vec![Command::TypeText {
            text: trimmed.to_string(),
        }]);
    }

    None
}

fn strip_verb<'a>(cleaned: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let lower = cleaned.to_lowercase();
    for prefix in prefixes {
        if lower.starts_with(prefix)
            && let Some(rest) = cleaned.get(prefix.len()..)
        {
            return Some(rest);
        }
    }
    None
}

fn parse_open_arg(rest: &str) -> String {
    let trimmed = rest.trim();
    if trimmed.starts_with('"') {
        return quoted_text(trimmed).unwrap_or_default();
    }
    trimmed.trim_end_matches('.').trim().to_string()
}

fn match_scroll(
    tokens: &[&str],
    frame: &CapturedFrame,
    cursor: Option<(i32, i32)>,
) -> Option<Vec<Command>> {
    if tokens
        .iter()
        .any(|token| matches!(*token, "and" | "then" | "rồi" | "sau" | "to"))
    {
        return None;
    }
    let (x, y) = fallback_point(frame, cursor);
    let page_px = ((f64::from(frame.height) * PAGE_FRACTION).round() as i64).max(1);
    let compound_scroll = |direction: &str, rest: &[&str]| -> Option<Vec<Command>> {
        let up = matches!(direction, "up" | "lên" | "trên");
        let down = matches!(direction, "down" | "xuống" | "dưới");
        if !up && !down {
            return None;
        }
        let sign = if up { -1i64 } else { 1i64 };
        let rest_text = rest.join(" ");
        if rest_text.contains("page") || rest_text.contains("trang") {
            let count = rest
                .iter()
                .find_map(|token| token.parse::<i64>().ok())
                .unwrap_or(1)
                .clamp(1, MAX_PAGES);
            let dy = page_px.saturating_mul(count) * sign;
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: dy.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            }]);
        }
        if rest_text.contains("bottom") || rest_text.contains("cuối") {
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: (page_px.saturating_mul(MAX_PAGES)) as i32,
            }]);
        }
        let notches = rest
            .iter()
            .find_map(|token| token.parse::<i64>().ok())
            .unwrap_or(DEFAULT_NOTCHES)
            .clamp(1, MAX_NOTCHES);
        Some(vec![Command::Scroll {
            x,
            y,
            dx: 0,
            dy: (notches * NOTCH_PIXELS * sign) as i32,
        }])
    };

    if let Some((index, _token)) = tokens
        .iter()
        .enumerate()
        .find(|(_, token)| matches!(**token, "scroll" | "cuộn"))
    {
        if index != 0 {
            return None;
        }
        let rest = &tokens[1..];
        // "scroll down", "scroll to bottom", "cuộn xuống 3 trang"
        if let Some((dir_index, dir)) = rest
            .iter()
            .enumerate()
            .find(|(_, token)| matches!(**token, "up" | "down" | "lên" | "xuống" | "trên" | "dưới"))
        {
            return compound_scroll(dir, &rest[dir_index + 1..]);
        }
        if rest
            .iter()
            .any(|token| matches!(*token, "top" | "đầu" | "đỉnh"))
        {
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: -(page_px.saturating_mul(MAX_PAGES)) as i32,
            }]);
        }
        if rest.iter().any(|token| matches!(*token, "bottom" | "cuối")) {
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: (page_px.saturating_mul(MAX_PAGES)) as i32,
            }]);
        }
        return None;
    }
    match tokens {
        ["page", "down"] | ["trang", "sau"] | ["trang", "dưới"] | ["xuống", "trang"] => {
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: page_px.clamp(1, i64::from(i32::MAX)) as i32,
            }]);
        }
        ["page", "up"] | ["trang", "trước"] | ["trang", "trên"] | ["lên", "trang"] => {
            return Some(vec![Command::Scroll {
                x,
                y,
                dx: 0,
                dy: -(page_px.clamp(1, i64::from(i32::MAX)) as i32),
            }]);
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> CapturedFrame {
        CapturedFrame {
            width: 1000,
            height: 500,
            origin_x: 0,
            origin_y: 0,
            source_width: 1000,
            source_height: 500,
            rgb: Vec::new(),
            source_title: "Test".to_string(),
            captured_ms: 0,
        }
    }

    #[test]
    fn scroll_phrases_use_pointer_or_centre() {
        let commands = match_instant("scroll down", false, Some((100, 80)), &frame()).unwrap();
        assert_eq!(
            commands,
            vec![Command::Scroll {
                x: 100,
                y: 80,
                dx: 0,
                dy: 360
            }]
        );
        let commands =
            match_instant("please cuộn lên 2 trang", false, Some((100, 80)), &frame()).unwrap();
        assert_eq!(
            commands,
            vec![Command::Scroll {
                x: 100,
                y: 80,
                dx: 0,
                dy: -850
            }]
        );
        // Cursor outside frame falls back to the frame centre.
        let commands = match_instant("page down", false, Some((5000, 5000)), &frame()).unwrap();
        assert_eq!(
            commands,
            vec![Command::Scroll {
                x: 500,
                y: 250,
                dx: 0,
                dy: 425
            }]
        );
    }

    #[test]
    fn open_type_press_and_zoom() {
        assert_eq!(
            match_instant("mở example.com", false, None, &frame()).unwrap(),
            vec![Command::Open {
                target: "example.com".to_string()
            }]
        );
        assert_eq!(
            match_instant("type \"xin chào\"", false, None, &frame()).unwrap(),
            vec![Command::TypeText {
                text: "xin chào".to_string()
            }]
        );
        assert!(match_instant("type a reply to Anna", false, None, &frame()).is_none());
        assert_eq!(
            match_instant("press ctrl+s", false, None, &frame()).unwrap(),
            vec![Command::Press {
                chord: "ctrl+s".to_string()
            }]
        );
        assert_eq!(
            match_instant("zoom in", false, None, &frame()).unwrap(),
            vec![Command::Press {
                chord: "ctrl+=".to_string()
            }]
        );
        assert_eq!(
            match_instant("next tab", false, None, &frame()).unwrap(),
            vec![Command::Press {
                chord: "ctrl+tab".to_string()
            }]
        );
    }

    #[test]
    fn browser_only_shortcuts_require_browser_and_pointer_clicks_need_cursor() {
        assert!(match_instant("find", false, None, &frame()).is_none());
        assert_eq!(
            match_instant("find", true, None, &frame()).unwrap(),
            vec![Command::Press {
                chord: "ctrl+f".to_string()
            }]
        );
        assert_eq!(
            match_instant("quay lại", true, None, &frame()).unwrap(),
            vec![Command::Press {
                chord: "alt+left".to_string()
            }]
        );
        assert!(match_instant("click", false, None, &frame()).is_none());
        assert!(matches!(
            match_instant("right click", false, Some((10, 10)), &frame()).unwrap()[0],
            Command::Click {
                button: windagent_desktop_control::MouseButton::Right,
                ..
            }
        ));
    }

    #[test]
    fn complex_requests_fall_through_to_planner() {
        assert!(match_instant("open Notepad and type hello", false, None, &frame()).is_none());
        assert!(match_instant("scroll down then click save", false, None, &frame()).is_none());
        assert!(match_instant("tìm tài liệu về Freefall", false, None, &frame()).is_none());
    }
}
