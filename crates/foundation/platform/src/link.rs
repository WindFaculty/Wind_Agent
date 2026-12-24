//! Links to folders: a junction on Windows, a symlink elsewhere.

use std::path::Path;

/// Creates `link` as a link to the folder `target`: a junction, which needs no
/// extra right.
#[cfg(windows)]
pub fn create_dir_link(link: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const MAX_REPARSE_BUFFER: usize = 16 * 1024;

    let absolute = std::path::absolute(target).map_err(|error| error.to_string())?;
    let target_text = absolute.to_string_lossy();
    let target_text = target_text.trim_start_matches(r"\\?\");
    let substitute: Vec<u16> = format!(r"\??\{target_text}").encode_utf16().collect();
    let print: Vec<u16> = target_text.encode_utf16().collect();
    let substitute_bytes = substitute.len() * 2;
    let print_bytes = print.len() * 2;
    let data_length = 8 + substitute_bytes + 2 + print_bytes + 2;
    if data_length + 8 > MAX_REPARSE_BUFFER || data_length > u16::MAX as usize {
        return Err("đường dẫn quá dài cho junction".to_string());
    }
    let mut buffer = vec![0u8; 8 + data_length];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer[4..6].copy_from_slice(&(data_length as u16).to_le_bytes());
    // buffer[6..8] là Reserved = 0.
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer[10..12].copy_from_slice(&(substitute_bytes as u16).to_le_bytes());
    buffer[12..14].copy_from_slice(&((substitute_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buffer[14..16].copy_from_slice(&(print_bytes as u16).to_le_bytes());
    let mut offset = 16;
    for unit in &substitute {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }
    offset += 2; // NUL sau SubstituteName
    for unit in &print {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }

    std::fs::create_dir(link).map_err(|error| error.to_string())?;
    // `canonicalize` returns the verbatim `\\?\` path, so CreateFileW works
    // for worktree/profile paths longer than MAX_PATH (FIX-3).
    let wide_path = match std::fs::canonicalize(link) {
        Ok(path) => path,
        Err(error) => {
            let _ = std::fs::remove_dir(link);
            return Err(format!("Không chuẩn hóa được đường dẫn liên kết: {error}"));
        }
    };
    let wide: Vec<u16> = wide_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: các con trỏ đều hợp lệ, buffer sống trong suốt lời gọi, wide
    // kết thúc bằng NUL.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        let _ = std::fs::remove_dir(link);
        return Err(format!("CreateFileW thất bại: {error}"));
    }
    let mut returned = 0u32;
    // SAFETY: handle mở hợp lệ; buffer và độ dài khớp REPARSE_DATA_BUFFER kiểu
    // mount point.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let error = std::io::Error::last_os_error();
    // SAFETY: đóng handle vừa mở.
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        let _ = std::fs::remove_dir(link);
        return Err(format!(
            "DeviceIoControl(FSCTL_SET_REPARSE_POINT) thất bại: {error}"
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn create_dir_link(link: &Path, target: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link).map_err(|error| error.to_string())
}

#[cfg(not(any(windows, unix)))]
pub fn create_dir_link(_link: &Path, _target: &Path) -> Result<(), String> {
    Err("nền tảng không hỗ trợ liên kết thư mục".to_string())
}

/// Whether the entry is a link (symlink or junction) and not a real file or folder.
pub fn is_link(metadata: &std::fs::Metadata, path: &Path) -> bool {
    metadata.file_type().is_symlink() || crate::fs::is_reparse_point(path)
}

/// Gỡ đúng bản thân liên kết (junction/symlink), tuyệt đối không đệ quy vào
/// đích. Trả `Ok(true)` nếu đã gỡ một liên kết, `Ok(false)` nếu mục không tồn
/// tại hoặc không phải liên kết.
pub fn unlink_link(path: &Path) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    if !is_link(&metadata, path) {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        // Junction và symlink thư mục gỡ bằng remove_dir; symlink tệp gỡ bằng
        // remove_file. Cả hai chỉ gỡ bản thân liên kết, không đụng đích.
        match std::fs::remove_dir(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(dir_error) => match std::fs::remove_file(path) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
                Err(_) => Err(dir_error.to_string()),
            },
        }
    }
    #[cfg(not(windows))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn create_dir_link_supports_long_paths() {
        let temp = tempfile::tempdir().expect("temp");
        let mut deep = temp.path().to_path_buf();
        for index in 0..18 {
            deep.push(format!("segment-{index:02}-abcdefghij"));
        }
        let target = deep.join("target");
        let link = deep.join("link");
        std::fs::create_dir_all(&target).expect("long target dir");
        assert!(link.to_string_lossy().len() > 260, "{}", link.display());
        create_dir_link(&link, &target).expect("junction on long path");
        // `windagent_platform::fs::is_reparse_point` uses a non-verbatim
        // GetFileAttributesW call (fails past MAX_PATH); std's symlink_metadata
        // handles long paths and reports the junction as a symlink.
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("link metadata")
                .file_type()
                .is_symlink()
        );
        assert!(std::fs::remove_dir(&link).is_ok());
        assert!(
            std::fs::metadata(&target)
                .expect("target still exists")
                .is_dir()
        );
    }
}
