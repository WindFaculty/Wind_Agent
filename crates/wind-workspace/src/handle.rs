//! Handle-relative filesystem operations (G04-02 TOCTOU).
//!
//! Validating a path and then re-opening it by name leaves a race: a directory
//! can be replaced with a junction between validation and the write. These
//! helpers open every path component *relative to an already-verified parent
//! handle* and with `FILE_OPEN_REPARSE_POINT`, so a swap is observed as a
//! reparse point (denied) or affects only the handle-relative namespace —
//! never a pathname that can be redirected mid-operation.
//!
//! The mutation is atomic: bytes go to a temporary file in the verified parent
//! and are renamed over the target relative to that same handle.

use crate::path::PathError;
use std::path::Path;

/// Split a normalized workspace-relative path and reject anything that is not
/// a plain component sequence.
pub fn split_relative(relative: &str) -> Result<Vec<&str>, PathError> {
    let mut components = Vec::new();
    for component in relative.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(PathError::ParentTraversal(relative.to_string()));
        }
        if component.contains('\\') || component.contains(':') || component.contains('\0') {
            return Err(PathError::DevicePath(component.to_string()));
        }
        components.push(component);
    }
    if components.is_empty() {
        return Err(PathError::Empty);
    }
    Ok(components)
}

/// Read a file via handle-relative opens. `Ok(None)` when it does not exist.
pub fn read_relative(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, PathError> {
    let components = split_relative(relative)?;
    imp::read(root, &components)
}

/// Atomically replace/create a file via handle-relative opens.
pub fn write_atomic_relative(root: &Path, relative: &str, bytes: &[u8]) -> Result<(), PathError> {
    let components = split_relative(relative)?;
    imp::write_atomic(root, &components, bytes)
}

/// Verify that every component of `relative` is an existing directory and
/// that none of them is a reparse point.
pub fn verify_directories(root: &Path, relative: &str) -> Result<(), PathError> {
    let components = split_relative(relative)?;
    imp::verify_directories(root, &components)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::FileAttributeTagInfo;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandleEx, ReadFile, WriteFile, DELETE,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        OPEN_EXISTING, SYNCHRONIZE,
    };

    const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
    // `NtCreateFile` create options/dispositions (winternl.h). These are not
    // re-exported by windows-sys under FileSystem.
    const FILE_OPEN_DISPOSITION: u32 = 0x0000_0001;
    const FILE_CREATE_DISPOSITION: u32 = 0x0000_0002;
    const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
    const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
    const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
    const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
    const STATUS_OBJECT_PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;
    const FILE_RENAME_INFORMATION_CLASS: u32 = 10;
    const FILE_DISPOSITION_INFORMATION_CLASS: u32 = 13;

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: HANDLE,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut c_void,
        security_quality_of_service: *mut c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status: i32,
        information: usize,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtCreateFile(
            file_handle: *mut HANDLE,
            desired_access: u32,
            object_attributes: *mut ObjectAttributes,
            io_status_block: *mut IoStatusBlock,
            allocation_size: *mut i64,
            file_attributes: u32,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            ea_buffer: *mut c_void,
            ea_length: u32,
        ) -> i32;
        fn NtSetInformationFile(
            file_handle: HANDLE,
            io_status_block: *mut IoStatusBlock,
            file_information: *mut c_void,
            length: u32,
            file_information_class: u32,
        ) -> i32;
    }

    /// Owned handle; the kernel handle is closed exactly once.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn last_error(context: &str) -> PathError {
        let code = unsafe { GetLastError() };
        PathError::Io(format!("{context} (win32 {code})"))
    }

    fn is_reparse(handle: HANDLE) -> Result<bool, PathError> {
        let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_error("GetFileInformationByHandleEx"));
        }
        Ok(info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }

    fn open_root(root: &Path) -> Result<Owned, PathError> {
        let wide: Vec<u16> = root
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error("cannot open workspace root"));
        }
        let owned = Owned(handle);
        if is_reparse(owned.0)? {
            return Err(PathError::OutsideScope(format!(
                "workspace root is a reparse point: {}",
                root.display()
            )));
        }
        Ok(owned)
    }

    /// Open one child relative to `parent`. `None` when the child does not
    /// exist. Reparse points are never followed (`FILE_OPEN_REPARSE_POINT`),
    /// and a reparse-point child is rejected by the caller.
    fn open_child(
        parent: HANDLE,
        name: &str,
        desired_access: u32,
        directory: bool,
        disposition: u32,
    ) -> Result<Option<Owned>, PathError> {
        let mut name_utf16: Vec<u16> = name.encode_utf16().collect();
        let mut unicode = UnicodeString {
            length: (name_utf16.len() * 2) as u16,
            maximum_length: (name_utf16.len() * 2) as u16,
            buffer: name_utf16.as_mut_ptr(),
        };
        let mut attributes = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root_directory: parent,
            object_name: &mut unicode,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut status_block = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        let mut create_options =
            FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_SYNCHRONOUS_IO_NONALERT;
        if directory {
            create_options |= FILE_DIRECTORY_FILE;
        } else {
            create_options |= FILE_NON_DIRECTORY_FILE;
        }
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                desired_access,
                &mut attributes,
                &mut status_block,
                std::ptr::null_mut(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                disposition,
                create_options,
                std::ptr::null_mut(),
                0,
            )
        };
        if status >= 0 {
            return Ok(Some(Owned(handle)));
        }
        match status {
            STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => Ok(None),
            other => Err(PathError::Io(format!(
                "cannot open {name:?} relative to a verified parent (ntstatus 0x{:08x})",
                other as u32
            ))),
        }
    }

    fn directory_access() -> u32 {
        FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE
    }

    /// Verified directory chain. Returns the handle of the final directory.
    fn verify_chain(root: &Path, directories: &[&str]) -> Result<Owned, PathError> {
        let mut current = open_root(root)?;
        for name in directories {
            let next = open_child(
                current.0,
                name,
                directory_access(),
                true,
                FILE_OPEN_DISPOSITION,
            )?
            .ok_or_else(|| PathError::NotFound(name.to_string()))?;
            if is_reparse(next.0)? {
                return Err(PathError::OutsideScope(format!(
                    "directory {name:?} is a reparse point"
                )));
            }
            current = next;
        }
        Ok(current)
    }

    pub(super) fn verify_directories(root: &Path, components: &[&str]) -> Result<(), PathError> {
        verify_chain(root, components).map(|_| ())
    }

    pub(super) fn read(root: &Path, components: &[&str]) -> Result<Option<Vec<u8>>, PathError> {
        let (directories, file_name) = components.split_at(components.len() - 1);
        let parent = verify_chain(root, directories)?;
        let opened = open_child(
            parent.0,
            file_name[0],
            FILE_GENERIC_READ | FILE_READ_ATTRIBUTES,
            false,
            FILE_OPEN_DISPOSITION,
        )?;
        let Some(file) = opened else {
            return Ok(None);
        };
        if is_reparse(file.0)? {
            return Err(PathError::OutsideScope(format!(
                "file {:?} is a reparse point",
                file_name[0]
            )));
        }
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                ReadFile(
                    file.0,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(last_error("ReadFile failed"));
            }
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read as usize]);
        }
        Ok(Some(bytes))
    }

    pub(super) fn write_atomic(
        root: &Path,
        components: &[&str],
        bytes: &[u8],
    ) -> Result<(), PathError> {
        let (directories, file_name) = components.split_at(components.len() - 1);
        let parent = verify_chain(root, directories)?;
        let target = file_name[0];

        // The target, when it exists, must not be a reparse point or a
        // directory. A reparse point would redirect the write; a directory
        // cannot be replaced by rename.
        if let Some(existing) = open_child(
            parent.0,
            target,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            false,
            FILE_OPEN_DISPOSITION,
        )? {
            if is_reparse(existing.0)? {
                return Err(PathError::OutsideScope(format!(
                    "target {target:?} is a reparse point"
                )));
            }
        }

        let temp_name = format!(
            ".wind-tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        );
        let temp = create_temp(parent.0, &temp_name)?;

        // Write the complete content through the handle.
        let mut written = 0usize;
        while written < bytes.len() {
            let mut count: u32 = 0;
            let ok = unsafe {
                WriteFile(
                    temp.0,
                    bytes[written..].as_ptr(),
                    (bytes.len() - written) as u32,
                    &mut count,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                delete_handle(temp.0);
                return Err(last_error("WriteFile failed"));
            }
            written += count as usize;
        }

        // Rename relative to the verified parent handle: the namespace that
        // the handle refers to cannot be redirected by a path swap.
        if let Err(error) = rename_relative(temp.0, parent.0, target) {
            delete_handle(temp.0);
            return Err(error);
        }
        Ok(())
    }

    fn create_temp(parent: HANDLE, name: &str) -> Result<Owned, PathError> {
        let desired = FILE_GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES;
        open_child(parent, name, desired, false, FILE_CREATE_DISPOSITION)?
            .ok_or_else(|| PathError::Io("cannot create the temporary file".to_string()))
    }

    fn delete_handle(handle: HANDLE) {
        // FILE_DISPOSITION_INFORMATION { BOOLEAN DeleteFile } (class 13).
        let mut disposition: u8 = 1;
        let mut status_block = IoStatusBlock {
            status: 0,
            information: 0,
        };
        unsafe {
            NtSetInformationFile(
                handle,
                &mut status_block,
                &mut disposition as *mut u8 as *mut c_void,
                std::mem::size_of::<u8>() as u32,
                FILE_DISPOSITION_INFORMATION_CLASS,
            );
        }
    }

    /// `FILE_RENAME_INFORMATION` with `RootDirectory` set to the verified
    /// parent handle. Layout (x64): BOOLEAN + pad, HANDLE, DWORD, WCHAR[].
    fn rename_relative(handle: HANDLE, parent: HANDLE, target: &str) -> Result<(), PathError> {
        let name: Vec<u16> = target.encode_utf16().collect();
        let header = 20usize;
        let mut buffer = vec![0u8; header + name.len() * 2];
        buffer[0] = 1; // ReplaceIfExists
        let root_bytes = (parent as usize).to_ne_bytes();
        buffer[8..16].copy_from_slice(&root_bytes);
        let name_bytes = (name.len() * 2) as u32;
        buffer[16..20].copy_from_slice(&name_bytes.to_ne_bytes());
        for (index, unit) in name.iter().enumerate() {
            let offset = header + index * 2;
            buffer[offset..offset + 2].copy_from_slice(&unit.to_ne_bytes());
        }
        let mut status_block = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let status = unsafe {
            NtSetInformationFile(
                handle,
                &mut status_block,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                FILE_RENAME_INFORMATION_CLASS,
            )
        };
        if status < 0 {
            return Err(PathError::Io(format!(
                "cannot rename into {target:?} (ntstatus 0x{:08x})",
                status as u32
            )));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    fn joined(root: &Path, components: &[&str]) -> std::path::PathBuf {
        let mut path = root.to_path_buf();
        for component in components {
            path.push(component);
        }
        path
    }

    pub(super) fn verify_directories(root: &Path, components: &[&str]) -> Result<(), PathError> {
        let path = joined(root, components);
        let canonical = std::fs::canonicalize(&path).map_err(|error| {
            PathError::Io(format!("cannot canonicalize {}: {error}", path.display()))
        })?;
        if !canonical.is_dir() {
            return Err(PathError::NotAFile(path.display().to_string()));
        }
        if !crate::path::path_under(
            &std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            &canonical,
        ) {
            return Err(PathError::OutsideScope(path.display().to_string()));
        }
        Ok(())
    }

    pub(super) fn read(root: &Path, components: &[&str]) -> Result<Option<Vec<u8>>, PathError> {
        let path = joined(root, components);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(PathError::Io(format!(
                "cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    pub(super) fn write_atomic(
        root: &Path,
        components: &[&str],
        bytes: &[u8],
    ) -> Result<(), PathError> {
        verify_directories(root, &components[..components.len() - 1])?;
        let path = joined(root, components);
        crate::path::write_atomic(&path, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_components_reject_traversal_and_devices() {
        assert!(split_relative("a/b.txt").is_ok());
        assert!(split_relative("../a").is_err());
        assert!(split_relative("a/../b").is_err());
        assert!(split_relative("C:/a").is_err());
        assert!(split_relative("a\\b").is_err());
        assert!(split_relative("").is_err());
    }

    #[test]
    fn handle_relative_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        assert!(read_relative(dir.path(), "src/new.txt").unwrap().is_none());
        write_atomic_relative(dir.path(), "src/new.txt", b"hello").unwrap();
        assert_eq!(
            read_relative(dir.path(), "src/new.txt").unwrap().unwrap(),
            b"hello".to_vec()
        );
        write_atomic_relative(dir.path(), "src/new.txt", b"replaced").unwrap();
        assert_eq!(
            read_relative(dir.path(), "src/new.txt").unwrap().unwrap(),
            b"replaced".to_vec()
        );
    }
}
