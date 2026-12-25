//! `SendInput` drive-mode input and cursor queries.

use std::sync::Once;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VIRTUAL_KEY, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

use crate::MouseButton;

use super::keys::{parse_chord_keys, single_key_vk};

/// Tag placed in `dwExtraInfo` so the low-level hook can recognise our input.
pub(crate) const OUR_TAG: usize = 0x5741_4E54;

static DPI_ONCE: Once = Once::new();

pub fn init_process_dpi_awareness() {
    DPI_ONCE.call_once(|| {
        // SAFETY: best-effort process-wide DPI awareness; failure (already set) is ignored.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    });
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21 | 0x22
            | 0x23
            | 0x24
            | 0x25
            | 0x26
            | 0x27
            | 0x28
            | 0x2C
            | 0x2D
            | 0x2E
            | 0x5B
            | 0x5C
            | 0x5D
            | 0x90
    )
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` is a valid slice of INPUT structures.
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(
            "Windows từ chối một phần sự kiện bàn phím/chuột (cửa sổ đích có thể chạy quyền cao hơn - UIPI)."
                .to_string(),
        );
    }
    Ok(())
}

fn keyboard_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OUR_TAG,
            },
        },
    }
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OUR_TAG,
            },
        },
    }
}

fn key_input(vk: u16, down: bool) -> INPUT {
    let mut flags = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    keyboard_input(vk, 0, flags)
}

fn send_key(vk: u16, down: bool) -> Result<(), String> {
    send_inputs(&[key_input(vk, down)])
}

fn virtual_screen() -> (i32, i32, i32, i32) {
    // SAFETY: GetSystemMetrics has no preconditions.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

fn absolute_coords(x: i32, y: i32) -> (i32, i32) {
    let (vx, vy, vw, vh) = virtual_screen();
    let nx = ((i64::from(x - vx) * 65_535) / i64::from((vw - 1).max(1))) as i32;
    let ny = ((i64::from(y - vy) * 65_535) / i64::from((vh - 1).max(1))) as i32;
    (nx.clamp(0, 65_535), ny.clamp(0, 65_535))
}

fn move_input(x: i32, y: i32) -> INPUT {
    let (nx, ny) = absolute_coords(x, y);
    mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

fn button_flags(button: MouseButton, down: bool) -> MOUSE_EVENT_FLAGS {
    match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

pub fn cursor_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `point` is a valid out pointer.
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((point.x, point.y))
}

pub fn drive_move(x: i32, y: i32) -> Result<(), String> {
    send_inputs(&[move_input(x, y)])
}

pub fn drive_click(
    x: i32,
    y: i32,
    button: MouseButton,
    count: u32,
    cancel: &CancellationToken,
) -> Result<(), String> {
    send_inputs(&[move_input(x, y)])?;
    for _ in 0..count.max(1) {
        crate::check_cancelled(cancel)?;
        let batch = [
            move_input(x, y),
            mouse_input(0, 0, 0, button_flags(button, true)),
            mouse_input(0, 0, 0, button_flags(button, false)),
        ];
        // Keep move + button down/up in one atomic batch.
        send_inputs(&batch)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

pub fn drive_drag(
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    button: MouseButton,
    cancel: &CancellationToken,
) -> Result<(), String> {
    crate::check_cancelled(cancel)?;
    send_inputs(&[
        move_input(x1, y1),
        mouse_input(0, 0, 0, button_flags(button, true)),
    ])?;
    let moved = (|| {
        const STEPS: i32 = 12;
        for step in 1..=STEPS {
            crate::check_cancelled(cancel)?;
            let t = f64::from(step) / f64::from(STEPS);
            let x = x1 + ((x2 - x1) as f64 * t).round() as i32;
            let y = y1 + ((y2 - y1) as f64 * t).round() as i32;
            send_inputs(&[move_input(x, y)])?;
            std::thread::sleep(Duration::from_millis(12));
        }
        Ok(())
    })();
    let released = send_inputs(&[mouse_input(0, 0, 0, button_flags(button, false))]);
    moved.and(released)
}

pub fn drive_scroll(x: i32, y: i32, dx: i32, dy: i32) -> Result<(), String> {
    send_inputs(&[move_input(x, y)])?;
    let scale = |value: i32| -> u32 {
        let pixels = (value.abs() / 100).max(1);
        let notches = pixels.min(30);
        (notches * 120) as u32
    };
    if dy != 0 {
        let data = if dy > 0 {
            scale(dy)
        } else {
            0u32.wrapping_sub(scale(dy))
        };
        send_inputs(&[mouse_input(0, 0, data, MOUSEEVENTF_WHEEL)])?;
    }
    if dx != 0 {
        // Positive DX scrolls right; Windows HWHEEL positive scrolls right.
        let data = if dx > 0 {
            scale(dx)
        } else {
            0u32.wrapping_sub(scale(dx))
        };
        send_inputs(&[mouse_input(0, 0, data, MOUSEEVENTF_HWHEEL)])?;
    }
    Ok(())
}

pub fn drive_type_text(text: &str, cancel: &CancellationToken) -> Result<(), String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let units: Vec<u16> = normalized.encode_utf16().collect();
    let mut batch: Vec<INPUT> = Vec::with_capacity(32);
    for (index, unit) in units.iter().enumerate() {
        if *unit == u16::from(b'\n') {
            batch.push(key_input(VK_RETURN.0, true));
            batch.push(key_input(VK_RETURN.0, false));
        } else if *unit == u16::from(b'\t') {
            batch.push(key_input(VK_TAB.0, true));
            batch.push(key_input(VK_TAB.0, false));
        } else {
            batch.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE));
            batch.push(keyboard_input(
                0,
                *unit,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
            ));
        }
        if batch.len() >= 32 || index + 1 == units.len() {
            crate::check_cancelled(cancel)?;
            send_inputs(&batch)?;
            batch.clear();
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    Ok(())
}

pub fn drive_press_chord(chord: &str) -> Result<(), String> {
    let keys = parse_chord_keys(chord)?;
    let mut batch = Vec::with_capacity(keys.len() * 2);
    for vk in &keys {
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if is_extended_vk(*vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        batch.push(keyboard_input(*vk, 0, flags));
    }
    send_inputs(&batch)?;
    std::thread::sleep(Duration::from_millis(25));
    let mut release = Vec::with_capacity(keys.len());
    for vk in keys.iter().rev() {
        let mut flags = KEYEVENTF_KEYUP;
        if is_extended_vk(*vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        release.push(keyboard_input(*vk, 0, flags));
    }
    send_inputs(&release)
}

pub fn drive_key_down(name: &str) -> Result<(), String> {
    let vk = single_key_vk(name)?;
    send_key(vk, true)
}

pub fn drive_key_up(name: &str) -> Result<(), String> {
    let vk = single_key_vk(name)?;
    send_key(vk, false)
}

pub fn drive_mouse_down(button: MouseButton) -> Result<(), String> {
    send_inputs(&[mouse_input(0, 0, 0, button_flags(button, true))])
}

pub fn drive_mouse_up(button: MouseButton) -> Result<(), String> {
    send_inputs(&[mouse_input(0, 0, 0, button_flags(button, false))])
}
