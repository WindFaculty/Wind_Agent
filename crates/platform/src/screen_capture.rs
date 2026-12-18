//! Native Windows screen & window capture (GDI + PrintWindow) for the Live Virtual Assistant.
//!
//! All Win32 `unsafe` calls stay confined inside `windagent-platform` with RAII GDI guards
//! so long-running 1 FPS capture loops never leak device contexts or bitmaps.

/// Information about a capturable display or combined virtual desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedScreen {
    pub id: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

/// Information about a capturable top-level desktop window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedWindow {
    pub id: String,
    pub hwnd: usize,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

/// Raw 24-bit RGB image buffer returned by a capture call.
#[derive(Debug, Clone)]
pub struct RawRgbImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub source_title: String,
}

/// Parses a `"window:<hwnd>"` target identifier into its numeric handle.
#[must_use]
pub fn parse_window_id(target_id: &str) -> Option<usize> {
    let raw = target_id.trim().strip_prefix("window:")?;
    let value = raw.parse::<usize>().ok()?;
    (value != 0).then_some(value)
}

/// Downscales an RGB24 buffer proportionally when `width > max_width`.
/// Uses area-averaged box sampling for crisp text readability on desktop UIs.
#[must_use]
pub fn resize_rgb(width: u32, height: u32, rgb: &[u8], max_width: u32) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 || rgb.len() < (width as usize) * (height as usize) * 3 {
        return (0, 0, Vec::new());
    }
    if max_width == 0 || width <= max_width {
        return (
            width,
            height,
            rgb[..(width as usize) * (height as usize) * 3].to_vec(),
        );
    }
    let dst_w = max_width.max(1);
    let dst_h = (((u64::from(height) * u64::from(dst_w)) + u64::from(width) / 2) / u64::from(width))
        .max(1) as u32;
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 3];
    let src_w = width as usize;
    let src_h = height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    for dy in 0..dh {
        let sy0 = (dy * src_h) / dh;
        let sy1 = (((dy + 1) * src_h) / dh).max(sy0 + 1).min(src_h);
        for dx in 0..dw {
            let sx0 = (dx * src_w) / dw;
            let sx1 = (((dx + 1) * src_w) / dw).max(sx0 + 1).min(src_w);
            let mut r: u64 = 0;
            let mut g: u64 = 0;
            let mut b: u64 = 0;
            let mut count: u64 = 0;
            for sy in sy0..sy1 {
                let row = sy * src_w;
                for sx in sx0..sx1 {
                    let idx = (row + sx) * 3;
                    r += u64::from(rgb[idx]);
                    g += u64::from(rgb[idx + 1]);
                    b += u64::from(rgb[idx + 2]);
                    count += 1;
                }
            }
            let out_idx = (dy * dw + dx) * 3;
            out[out_idx] = (r / count) as u8;
            out[out_idx + 1] = (g / count) as u8;
            out[out_idx + 2] = (b / count) as u8;
        }
    }
    (dst_w, dst_h, out)
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
        GetDIBits, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC,
        SRCCOPY, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetSystemMetrics, GetWindowLongW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY,
        SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN, WS_EX_TOOLWINDOW,
    };

    use super::{CapturedScreen, CapturedWindow, RawRgbImage, parse_window_id, resize_rgb};

    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
    const MIN_WINDOW_WIDTH: i32 = 120;
    const MIN_WINDOW_HEIGHT: i32 = 80;

    struct ScreenDc(HDC);
    impl Drop for ScreenDc {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` came from `GetDC(null_mut())`.
                unsafe {
                    ReleaseDC(null_mut(), self.0);
                }
            }
        }
    }

    struct MemDc(HDC);
    impl Drop for MemDc {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` came from `CreateCompatibleDC`.
                unsafe {
                    DeleteDC(self.0);
                }
            }
        }
    }

    struct BitmapGuard(HBITMAP);
    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` came from `CreateCompatibleBitmap` and is no longer selected.
                unsafe {
                    DeleteObject(self.0);
                }
            }
        }
    }

    struct SelectedObject {
        dc: HDC,
        prev: HGDIOBJ,
    }
    impl Drop for SelectedObject {
        fn drop(&mut self) {
            if !self.dc.is_null() && !self.prev.is_null() {
                // SAFETY: restores the original GDI object before deleting the bitmap or DC.
                unsafe {
                    SelectObject(self.dc, self.prev);
                }
            }
        }
    }

    struct MonitorRaw {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        is_primary: bool,
    }

    unsafe extern "system" fn enum_monitor_cb(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        // SAFETY: `data` points to `Vec<MonitorRaw>` owned by `list_screens` for the duration of `EnumDisplayMonitors`.
        let list = unsafe { &mut *(data as *mut Vec<MonitorRaw>) };
        let mut info: MONITORINFO = unsafe { zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            let rect = info.rcMonitor;
            let width = (rect.right - rect.left).max(0) as u32;
            let height = (rect.bottom - rect.top).max(0) as u32;
            if width > 0 && height > 0 {
                list.push(MonitorRaw {
                    x: rect.left,
                    y: rect.top,
                    width,
                    height,
                    is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
                });
            }
        }
        1
    }

    pub fn list_screens() -> Vec<CapturedScreen> {
        let mut raw = Vec::<MonitorRaw>::new();
        // SAFETY: `raw` remains valid for the synchronous callback duration.
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null_mut(),
                Some(enum_monitor_cb),
                (&mut raw as *mut Vec<MonitorRaw>) as LPARAM,
            );
        }
        raw.sort_by_key(|m| (!m.is_primary, m.x, m.y));

        if raw.is_empty() {
            // SAFETY: `GetSystemMetrics` has no preconditions.
            let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(0) as u32;
            let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(0) as u32;
            if w > 0 && h > 0 {
                return vec![CapturedScreen {
                    id: "monitor:0".to_string(),
                    title: format!("Màn hình chính ({w}×{h})"),
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                    is_primary: true,
                }];
            }
            return Vec::new();
        }

        let mut screens = Vec::with_capacity(raw.len() + 1);
        if raw.len() > 1 {
            // SAFETY: `GetSystemMetrics` has no preconditions.
            let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
            let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
            let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(0) as u32;
            let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(0) as u32;
            if vw > 0 && vh > 0 {
                screens.push(CapturedScreen {
                    id: "all".to_string(),
                    title: format!("Tất cả màn hình ({vw}×{vh})"),
                    x: vx,
                    y: vy,
                    width: vw,
                    height: vh,
                    is_primary: false,
                });
            }
        }
        for (idx, m) in raw.into_iter().enumerate() {
            let suffix = if m.is_primary { " · Chính" } else { "" };
            screens.push(CapturedScreen {
                id: format!("monitor:{idx}"),
                title: format!("Màn hình {}{suffix} ({}×{})", idx + 1, m.width, m.height),
                x: m.x,
                y: m.y,
                width: m.width,
                height: m.height,
                is_primary: m.is_primary,
            });
        }
        screens
    }

    fn read_window_title(hwnd: HWND) -> Option<String> {
        // SAFETY: Win32 window title query handles invalid/closed windows by returning 0.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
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

    unsafe extern "system" fn enum_window_cb(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` points to `Vec<CapturedWindow>` owned by `list_windows`.
        let list = unsafe { &mut *(data as *mut Vec<CapturedWindow>) };
        if unsafe { IsWindowVisible(hwnd) } == 0 || unsafe { IsIconic(hwnd) } != 0 {
            return 1;
        }
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        let Some(title) = read_window_title(hwnd) else {
            return 1;
        };
        if is_ignored_window_title(&title) {
            return 1;
        }
        let mut rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return 1;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < MIN_WINDOW_WIDTH || height < MIN_WINDOW_HEIGHT {
            return 1;
        }
        let hwnd_usize = hwnd as usize;
        list.push(CapturedWindow {
            id: format!("window:{hwnd_usize}"),
            hwnd: hwnd_usize,
            title,
            width: width as u32,
            height: height as u32,
        });
        1
    }

    pub fn list_windows() -> Vec<CapturedWindow> {
        let mut windows = Vec::<CapturedWindow>::new();
        // SAFETY: `windows` stays alive for the synchronous `EnumWindows` call.
        unsafe {
            EnumWindows(
                Some(enum_window_cb),
                (&mut windows as *mut Vec<CapturedWindow>) as LPARAM,
            );
        }
        windows
    }

    fn extract_dib_rgb(
        mem_dc: HDC,
        bitmap: HBITMAP,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        let mut bmi: BITMAPINFO = unsafe { zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { zeroed() }
        };
        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "Kích thước ảnh chụp quá lớn.".to_string())?;
        let mut bgra = vec![0u8; pixel_count * 4];
        // SAFETY: `bgra` has exact space for `width * height * 4` bytes matching `bmi`.
        let lines = unsafe {
            GetDIBits(
                mem_dc,
                bitmap,
                0,
                height,
                bgra.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 {
            return Err("Không đọc được dữ liệu điểm ảnh từ GDI (GetDIBits).".to_string());
        }
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for chunk in bgra.chunks_exact(4) {
            rgb.push(chunk[2]); // R
            rgb.push(chunk[1]); // G
            rgb.push(chunk[0]); // B
        }
        Ok(rgb)
    }

    fn capture_rect(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 {
            return Err("Vùng chụp màn hình có kích thước không hợp lệ.".to_string());
        }
        // SAFETY: `GetDC(null_mut())` returns the virtual desktop DC.
        let screen_dc = ScreenDc(unsafe { GetDC(null_mut()) });
        if screen_dc.0.is_null() {
            return Err("Không lấy được DC màn hình Windows.".to_string());
        }
        let mem_dc = MemDc(unsafe { CreateCompatibleDC(screen_dc.0) });
        if mem_dc.0.is_null() {
            return Err("Không tạo được bộ nhớ DC tương thích.".to_string());
        }
        let bitmap = BitmapGuard(unsafe {
            CreateCompatibleBitmap(screen_dc.0, width as i32, height as i32)
        });
        if bitmap.0.is_null() {
            return Err("Không tạo được bitmap chụp màn hình.".to_string());
        }
        let prev = unsafe { SelectObject(mem_dc.0, bitmap.0) };
        if prev.is_null() {
            return Err("Không chọn được bitmap vào DC.".to_string());
        }
        let _selected = SelectedObject { dc: mem_dc.0, prev };
        let ok = unsafe {
            BitBlt(
                mem_dc.0,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc.0,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            )
        };
        if ok == 0 {
            return Err("BitBlt chụp màn hình thất bại.".to_string());
        }
        extract_dib_rgb(mem_dc.0, bitmap.0, width, height)
    }

    pub fn capture_screen(target_id: Option<&str>, max_width: u32) -> Result<RawRgbImage, String> {
        let screens = list_screens();
        if screens.is_empty() {
            return Err("Không tìm thấy màn hình nào để chụp.".to_string());
        }
        let chosen = target_id
            .and_then(|id| screens.iter().find(|s| s.id == id))
            .or_else(|| screens.iter().find(|s| s.is_primary))
            .unwrap_or(&screens[0]);
        let rgb = capture_rect(chosen.x, chosen.y, chosen.width, chosen.height)?;
        let (width, height, rgb) = resize_rgb(chosen.width, chosen.height, &rgb, max_width);
        Ok(RawRgbImage {
            width,
            height,
            rgb,
            source_title: chosen.title.clone(),
        })
    }

    pub fn capture_window(target_id: &str, max_width: u32) -> Result<RawRgbImage, String> {
        let hwnd_raw = parse_window_id(target_id)
            .ok_or_else(|| "Mã cửa sổ cần chụp không hợp lệ.".to_string())?;
        let hwnd = hwnd_raw as HWND;
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return Err("Cửa sổ đã đóng hoặc đang ẩn.".to_string());
        }
        if unsafe { IsIconic(hwnd) } != 0 {
            return Err("Cửa sổ đang thu nhỏ (minimized).".to_string());
        }
        let mut rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return Err("Không lấy được tọa độ cửa sổ.".to_string());
        }
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        if width == 0 || height == 0 {
            return Err("Cửa sổ có kích thước bằng 0.".to_string());
        }
        let title = read_window_title(hwnd).unwrap_or_else(|| "Cửa sổ Windows".to_string());

        let screen_dc = ScreenDc(unsafe { GetDC(null_mut()) });
        if screen_dc.0.is_null() {
            return Err("Không lấy được DC màn hình.".to_string());
        }
        let mem_dc = MemDc(unsafe { CreateCompatibleDC(screen_dc.0) });
        if mem_dc.0.is_null() {
            return Err("Không tạo được DC tương thích.".to_string());
        }
        let bitmap = BitmapGuard(unsafe {
            CreateCompatibleBitmap(screen_dc.0, width as i32, height as i32)
        });
        if bitmap.0.is_null() {
            return Err("Không tạo được bitmap cửa sổ.".to_string());
        }
        let prev = unsafe { SelectObject(mem_dc.0, bitmap.0) };
        if prev.is_null() {
            return Err("Không chọn được bitmap cửa sổ.".to_string());
        }
        let _selected = SelectedObject { dc: mem_dc.0, prev };

        // `PrintWindow` with `PW_RENDERFULLCONTENT` captures DWM/Chromium/GPU windows reliably.
        let printed = unsafe { PrintWindow(hwnd, mem_dc.0, PW_RENDERFULLCONTENT) };
        let rgb = if printed != 0 {
            extract_dib_rgb(mem_dc.0, bitmap.0, width, height)?
        } else {
            // Fallback to screen region capture when PrintWindow is rejected by the window.
            let ok = unsafe {
                BitBlt(
                    mem_dc.0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    screen_dc.0,
                    rect.left,
                    rect.top,
                    SRCCOPY | CAPTUREBLT,
                )
            };
            if ok == 0 {
                return Err("Không chụp được nội dung cửa sổ.".to_string());
            }
            extract_dib_rgb(mem_dc.0, bitmap.0, width, height)?
        };
        let (out_w, out_h, out_rgb) = resize_rgb(width, height, &rgb, max_width);
        Ok(RawRgbImage {
            width: out_w,
            height: out_h,
            rgb: out_rgb,
            source_title: title,
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{CapturedScreen, CapturedWindow, RawRgbImage};

    pub fn list_screens() -> Vec<CapturedScreen> {
        Vec::new()
    }

    pub fn list_windows() -> Vec<CapturedWindow> {
        Vec::new()
    }

    pub fn capture_screen(
        _target_id: Option<&str>,
        _max_width: u32,
    ) -> Result<RawRgbImage, String> {
        Err("Chụp màn hình chỉ được hỗ trợ trên Windows.".to_string())
    }

    pub fn capture_window(_target_id: &str, _max_width: u32) -> Result<RawRgbImage, String> {
        Err("Chụp cửa sổ chỉ được hỗ trợ trên Windows.".to_string())
    }
}

pub use imp::{capture_screen, capture_window, list_screens, list_windows};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_window_id_validates_prefix_and_nonzero() {
        assert_eq!(parse_window_id("window:12345"), Some(12345));
        assert_eq!(parse_window_id("window:0"), None);
        assert_eq!(parse_window_id("monitor:0"), None);
        assert_eq!(parse_window_id("window:abc"), None);
    }

    #[test]
    fn resize_rgb_preserves_small_and_downscales_with_averaging() {
        // 4x2 solid (100, 150, 200) -> 2x1 should stay (100, 150, 200).
        let mut src = Vec::with_capacity(4 * 2 * 3);
        for _ in 0..(4 * 2) {
            src.extend_from_slice(&[100, 150, 200]);
        }
        let (w, h, out) = resize_rgb(4, 2, &src, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, vec![100, 150, 200, 100, 150, 200]);

        // No-op when width <= max_width.
        let (w2, h2, out2) = resize_rgb(4, 2, &src, 8);
        assert_eq!((w2, h2), (4, 2));
        assert_eq!(out2, src);
    }
}
