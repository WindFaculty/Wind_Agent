//! Thin Win32 wrappers used by the engine, with raw OS error codes preserved.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use windows_sys::Win32::Storage::FileSystem::{
    DeleteFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    REPLACEFILE_WRITE_THROUGH, ReplaceFileW,
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// ReplaceFileW: atomically replaces `replaced` with `replacement` (same volume).
pub fn replace_file(replaced: &Path, replacement: &Path) -> io::Result<()> {
    let replaced_w = wide(replaced);
    let replacement_w = wide(replacement);
    let ok = unsafe {
        ReplaceFileW(
            replaced_w.as_ptr(),
            replacement_w.as_ptr(),
            ptr::null(),
            REPLACEFILE_WRITE_THROUGH,
            ptr::null(),
            ptr::null(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// MoveFileExW with WRITE_THROUGH. `replace` controls MOVEFILE_REPLACE_EXISTING.
pub fn move_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let from_w = wide(from);
    let to_w = wide(to);
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), flags) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn delete_file(path: &Path) -> io::Result<()> {
    let path_w = wide(path);
    let ok = unsafe { DeleteFileW(path_w.as_ptr()) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
