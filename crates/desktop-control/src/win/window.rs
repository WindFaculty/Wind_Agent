//! Window enumeration, foreground app identity and process names.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, RECT};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW,
    GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
    ShowWindow, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

use crate::types::{Rect, WindowInfo};

const MIN_WINDOW_WIDTH: i32 = 120;
const MIN_WINDOW_HEIGHT: i32 = 80;

pub(crate) fn hwnd_from_id(window_id: &str) -> Result<HWND, String> {
    let raw = window_id
        .trim()
        .strip_prefix("window:")
        .ok_or_else(|| format!("Mã cửa sổ không hợp lệ: {window_id}"))?;
    let value: usize = raw
        .parse()
        .map_err(|_| format!("Mã cửa sổ không hợp lệ: {window_id}"))?;
    if value == 0 {
        return Err("Mã cửa sổ không hợp lệ.".to_string());
    }
    Ok(HWND(value as *mut c_void))
}

fn read_window_title(hwnd: HWND) -> Option<String> {
    // SAFETY: GetWindowTextLengthW/GetWindowTextW tolerate invalid handles by returning 0.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    // SAFETY: `buf` is valid for its length and `hwnd` came from a window query.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&buf[..copied as usize])
        .trim()
        .to_string();
    (!title.is_empty()).then_some(title)
}

fn is_ignored_window_title(title: &str) -> bool {
    matches!(
        title,
        "Program Manager"
            | "Windows Input Experience"
            | "Microsoft Text Input Application"
            | "Default IME"
            | "MSCTFIME UI"
    )
}

unsafe extern "system" fn find_core_window(hwnd: HWND, found: LPARAM) -> BOOL {
    let mut class = [0u16; 64];
    // SAFETY: `class` is writable for its whole length.
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    if String::from_utf16_lossy(&class[..len.max(0) as usize]) != "Windows.UI.Core.CoreWindow" {
        return true.into();
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // SAFETY: `found` is the `u32` owned by `hosted_process_id` for this call.
    unsafe { *(found.0 as *mut u32) = pid };
    false.into()
}

/// The process of the app a frame window (ApplicationFrameHost) is showing:
/// the owner of its `CoreWindow` child. `None` when there is none.
pub fn hosted_process_id(hwnd: usize) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: the callback only writes `pid`, which outlives the enumeration.
    let _ = unsafe {
        EnumChildWindows(
            Some(HWND(hwnd as *mut c_void)),
            Some(find_core_window),
            LPARAM(&mut pid as *mut u32 as isize),
        )
    };
    (pid != 0).then_some(pid)
}

pub(crate) fn process_name(pid: u32) -> String {
    let full = process_path(pid).unwrap_or_default();
    full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
}

/// Full path of the process executable; `None` when it cannot be queried.
pub fn process_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: OpenProcess returns an owned handle or an error; it is closed below.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return None;
    };
    let mut buf = [0u16; MAX_PATH as usize + 1];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is writable for `len` UTF-16 code units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: `handle` came from OpenProcess and is no longer needed.
    let _ = unsafe { CloseHandle(handle) };
    if ok.is_err() || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn window_rect(hwnd: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out pointer for GetWindowRect.
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    let width = (rect.right - rect.left).max(0) as u32;
    let height = (rect.bottom - rect.top).max(0) as u32;
    Some(Rect {
        x: rect.left,
        y: rect.top,
        width,
        height,
    })
}

pub(crate) fn window_info_from_hwnd(hwnd: HWND, is_foreground: bool) -> Option<WindowInfo> {
    if hwnd.0.is_null() {
        return None;
    }
    let rect = window_rect(hwnd)?;
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let title = read_window_title(hwnd).unwrap_or_default();
    Some(WindowInfo {
        id: format!("window:{}", hwnd.0 as usize),
        hwnd: hwnd.0 as usize,
        title,
        pid,
        process_name: process_name(pid),
        rect,
        is_foreground,
    })
}

pub fn foreground_window() -> Option<WindowInfo> {
    // SAFETY: GetForegroundWindow has no preconditions and may return null.
    let hwnd = unsafe { GetForegroundWindow() };
    window_info_from_hwnd(hwnd, true)
}

pub fn window_info(window_id: &str) -> Result<WindowInfo, String> {
    let hwnd = hwnd_from_id(window_id)?;
    // SAFETY: `hwnd` was parsed from a caller-selected window id.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return Err("Cửa sổ đã đóng hoặc đang ẩn.".to_string());
    }
    // SAFETY: `hwnd` may refer to an iconic window, which reports a normal rect.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return Err("Cửa sổ đang thu nhỏ.".to_string());
    }
    window_info_from_hwnd(hwnd, false).ok_or_else(|| "Không đọc được thông tin cửa sổ.".to_string())
}

struct EnumCtx {
    windows: Vec<WindowInfo>,
    foreground: usize,
}

unsafe extern "system" fn enum_window_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to `EnumCtx` owned by `list_windows_info` for this call.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    // SAFETY: Window queries tolerate invalid handles.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
    }
    let Some(title) = read_window_title(hwnd) else {
        return BOOL(1);
    };
    if is_ignored_window_title(&title) {
        return BOOL(1);
    }
    let Some(rect) = window_rect(hwnd) else {
        return BOOL(1);
    };
    if rect.width < MIN_WINDOW_WIDTH as u32 || rect.height < MIN_WINDOW_HEIGHT as u32 {
        return BOOL(1);
    }
    let is_foreground = hwnd.0 as usize == ctx.foreground;
    if let Some(mut info) = window_info_from_hwnd(hwnd, is_foreground) {
        info.title = title;
        ctx.windows.push(info);
    }
    BOOL(1)
}

pub fn list_windows_info() -> Vec<WindowInfo> {
    // SAFETY: GetForegroundWindow has no preconditions.
    let foreground = unsafe { GetForegroundWindow() }.0 as usize;
    let mut ctx = EnumCtx {
        windows: Vec::new(),
        foreground,
    };
    // SAFETY: `ctx` stays alive for the synchronous EnumWindows call.
    let _ = unsafe {
        EnumWindows(
            Some(enum_window_cb),
            LPARAM((&mut ctx as *mut EnumCtx) as isize),
        )
    };
    ctx.windows
}

/// Brings a target window to the foreground (used before drive-mode input so
/// clicks on WindAgent's own confirmation cards do not steal focus).
pub fn focus_window(window_id: &str) -> Result<(), String> {
    let hwnd = hwnd_from_id(window_id)?;
    // SAFETY: window handles come from a validated id; Win32 calls tolerate failure.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let foreground_thread = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let attached = foreground_thread != 0
            && foreground_thread != current
            && AttachThreadInput(current, foreground_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        if attached {
            let _ = AttachThreadInput(current, foreground_thread, false);
        }
    }
    Ok(())
}
