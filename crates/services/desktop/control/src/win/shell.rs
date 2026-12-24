//! Shell `open` for apps, folders and URLs.

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

const MAX_TARGET_CHARS: usize = 2048;

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn open_target(target: &str) -> Result<String, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Thiếu tên ứng dụng, thư mục hoặc địa chỉ cần mở.".to_string());
    }
    if trimmed.chars().count() > MAX_TARGET_CHARS || trimmed.chars().any(char::is_control) {
        return Err("Tên cần mở không hợp lệ.".to_string());
    }
    let operation = wide_null("open");
    let file = wide_null(trimmed);
    // SAFETY: both wide strings are null-terminated and live for the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR::from_raw(operation.as_ptr()),
            PCWSTR::from_raw(file.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!(
            "Không mở được '{trimmed}' (ShellExecuteW trả mã {code})."
        ));
    }
    Ok(format!("Đã mở {trimmed}."))
}
