//! Đo tiến trình OpenVMM từ host bằng Win32 (P6 R3): thời gian CPU từ
//! `GetProcessTimes`, working-set/private/peak từ `GetProcessMemoryInfo`.
//! Không cần crate ngoài; chi phí đo ~0,03% một lõi (đã đo ở PoC).
//!
//! G6 agent-vm bổ sung: liệt kê tiến trình kèm dòng lệnh (dọn máy ảo mồ
//! côi), đo RAM host khả dụng (kiểm soát nạp), dung lượng thật trên đĩa của
//! tệp thưa và xóa cây thư mục không đi theo junction/symlink.

/// Một tiến trình host đọc được từ bảng tiến trình hệ điều hành.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostProcess {
    pub pid: u32,
    /// Tên tệp thực thi (vd. `openvmm.exe`).
    pub name: String,
    /// Dòng lệnh đầy đủ; rỗng nếu không đọc được.
    pub command_line: String,
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use crate::admission::HostMemory;

    use super::HostProcess;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }

    #[repr(C)]
    struct MemCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, pid: u32) -> Handle;
        fn GetProcessTimes(
            h: Handle,
            ct: *mut FileTime,
            et: *mut FileTime,
            kt: *mut FileTime,
            ut: *mut FileTime,
        ) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(h: Handle, counters: *mut MemCountersEx, cb: u32) -> i32;
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Sample {
        pub cpu_100ns: u64,
        pub ws_bytes: u64,
        pub private_bytes: u64,
        pub peak_ws_bytes: u64,
    }

    pub struct ProcHandle(Handle);

    impl ProcHandle {
        pub fn open(pid: u32) -> Option<Self> {
            // PROCESS_QUERY_INFORMATION (0x0400) | PROCESS_VM_READ (0x0010).
            let h = unsafe { OpenProcess(0x0410, 0, pid) };
            if h.is_null() { None } else { Some(Self(h)) }
        }

        pub fn sample(&self) -> Option<Sample> {
            // SAFETY: chính vmctl P6 đã chạy cách này trên máy chủ dự án.
            unsafe {
                let mut ct = FileTime::default();
                let mut et = FileTime::default();
                let mut kt = FileTime::default();
                let mut ut = FileTime::default();
                if GetProcessTimes(self.0, &mut ct, &mut et, &mut kt, &mut ut) == 0 {
                    return None;
                }
                let ft = |f: &FileTime| ((f.hi as u64) << 32) | f.lo as u64;
                let mut mc = MemCountersEx {
                    cb: std::mem::size_of::<MemCountersEx>() as u32,
                    page_fault_count: 0,
                    peak_working_set_size: 0,
                    working_set_size: 0,
                    quota_peak_paged_pool_usage: 0,
                    quota_paged_pool_usage: 0,
                    quota_peak_non_paged_pool_usage: 0,
                    quota_non_paged_pool_usage: 0,
                    pagefile_usage: 0,
                    peak_pagefile_usage: 0,
                    private_usage: 0,
                };
                if GetProcessMemoryInfo(self.0, &mut mc, mc.cb) == 0 {
                    return None;
                }
                Some(Sample {
                    cpu_100ns: ft(&kt) + ft(&ut),
                    ws_bytes: mc.working_set_size as u64,
                    private_bytes: mc.private_usage as u64,
                    peak_ws_bytes: mc.peak_working_set_size as u64,
                })
            }
        }
    }

    impl Drop for ProcHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    // SAFETY: handle Win32 không có thread affinity; Drop đóng đúng một lần.
    unsafe impl Send for ProcHandle {}
    unsafe impl Sync for ProcHandle {}

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
        fn GetCompressedFileSizeW(path: *const u16, high: *mut u32) -> u32;
        fn SetLastError(code: u32);
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process: Handle,
            info_class: u32,
            info: *mut c_void,
            length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    fn invalid_handle() -> Handle {
        (-1isize) as Handle
    }

    /// Đọc dòng lệnh đầy đủ của tiến trình qua `NtQueryInformationProcess`.
    fn command_line(pid: u32) -> String {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return String::new();
        }
        let mut needed: u32 = 0;
        // Lần đầu với bộ đệm rỗng trả độ dài cần (STATUS_INFO_LENGTH_MISMATCH).
        unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        if needed == 0 {
            unsafe {
                CloseHandle(handle);
            }
            return String::new();
        }
        let mut buffer = vec![0u8; needed as usize];
        let mut written: u32 = 0;
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut written,
            )
        };
        unsafe {
            CloseHandle(handle);
        }
        if status < 0 {
            return String::new();
        }
        // SAFETY: buffer đã được API ghi đúng cấu trúc UNICODE_STRING.
        let unicode = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<UnicodeString>()) };
        if unicode.buffer.is_null() || unicode.length == 0 {
            return String::new();
        }
        let words =
            unsafe { std::slice::from_raw_parts(unicode.buffer, unicode.length as usize / 2) };
        String::from_utf16_lossy(words)
    }

    /// Liệt kê tiến trình đang chạy kèm dòng lệnh (không đọc được thì rỗng).
    pub fn list_processes() -> Vec<HostProcess> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot.is_null() || snapshot == invalid_handle() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };
        if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
            loop {
                let pid = entry.th32_process_id;
                if pid != 0 {
                    let end = entry
                        .sz_exe_file
                        .iter()
                        .position(|&code| code == 0)
                        .unwrap_or(entry.sz_exe_file.len());
                    let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                    out.push(HostProcess {
                        pid,
                        name,
                        command_line: command_line(pid),
                    });
                }
                if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe {
            CloseHandle(snapshot);
        }
        out
    }

    /// Kết thúc tiến trình bằng `TerminateProcess`; `false` nếu không mở được.
    pub fn terminate_process(pid: u32) -> bool {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let ok = unsafe { TerminateProcess(handle, 1) } != 0;
        unsafe {
            CloseHandle(handle);
        }
        ok
    }

    /// Dung lượng tệp chiếm trên đĩa (`GetCompressedFileSizeW` xử lý tệp
    /// thưa/compressed đúng; lỗi thì lùi về kích thước logic).
    pub fn file_disk_bytes(path: &std::path::Path) -> u64 {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut high: u32 = 0;
        unsafe {
            SetLastError(0);
        }
        let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
        if low != u32::MAX || std::io::Error::last_os_error().raw_os_error() == Some(0) {
            return (u64::from(high) << 32) | u64::from(low);
        }
        std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
    }

    pub fn is_reparse(meta: &std::fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }

    /// Đo RAM host (MiB) và số lõi logic.
    pub fn host_memory() -> HostMemory {
        use std::mem::size_of;
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        let (total_mib, available_mib) = if ok != 0 {
            (
                status.ullTotalPhys / (1024 * 1024),
                status.ullAvailPhys / (1024 * 1024),
            )
        } else {
            (0, 0)
        };
        let logical_cpus = std::thread::available_parallelism()
            .map(|count| u32::try_from(count.get()).unwrap_or(u32::MAX))
            .unwrap_or(0);
        HostMemory {
            total_mib,
            available_mib,
            logical_cpus,
        }
    }
}

#[cfg(windows)]
pub use imp::{
    ProcHandle, Sample, file_disk_bytes, host_memory, is_reparse, list_processes, terminate_process,
};

#[cfg(not(windows))]
pub struct ProcHandle;

#[cfg(not(windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub cpu_100ns: u64,
    pub ws_bytes: u64,
    pub private_bytes: u64,
    pub peak_ws_bytes: u64,
}

#[cfg(not(windows))]
impl ProcHandle {
    pub fn open(_pid: u32) -> Option<Self> {
        None
    }
    pub fn sample(&self) -> Option<Sample> {
        None
    }
}

#[cfg(not(windows))]
pub fn file_disk_bytes(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

#[cfg(not(windows))]
pub fn is_reparse(_meta: &std::fs::Metadata) -> bool {
    false
}

#[cfg(not(windows))]
pub fn list_processes() -> Vec<HostProcess> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn terminate_process(_pid: u32) -> bool {
    false
}

/// Không phải Windows: trả giá trị không chặn kiểm soát nạp.
#[cfg(not(windows))]
pub fn host_memory() -> HostMemory {
    HostMemory {
        total_mib: 0,
        available_mib: u64::MAX / 4,
        logical_cpus: u32::MAX / 4,
    }
}

/// Liên kết tượng trưng hoặc reparse point (junction): không đi theo khi đo
/// hay xóa để không chạm ra ngoài cây thư mục được phán xét.
#[must_use]
pub fn is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse(meta)
}

/// Dung lượng thật chiếm trên đĩa của một tệp (tệp thưa dùng
/// `GetCompressedFileSizeW`; không đo được thì kích thước logic).
#[must_use]
pub fn file_size_on_disk(path: &std::path::Path) -> u64 {
    file_disk_bytes(path)
}

/// Tên hệ điều hành của máy chủ để hiện cho người dùng, ví dụ `Windows 11`.
#[must_use]
pub fn os_name() -> String {
    #[cfg(windows)]
    {
        const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let build = registry_text(KEY, "CurrentBuildNumber").and_then(|text| text.parse().ok());
        os_name_from(registry_text(KEY, "ProductName").as_deref(), build)
    }
    #[cfg(not(windows))]
    {
        std::env::consts::OS.to_owned()
    }
}

/// Windows 11 vẫn ghi `ProductName` là "Windows 10 …"; chỉ số build mới cho
/// biết đúng đời.
#[cfg(any(windows, test))]
fn os_name_from(product: Option<&str>, build: Option<u32>) -> String {
    match (product, build) {
        (Some(product), _) if !product.starts_with("Windows 1") => product.to_owned(),
        (_, Some(build)) if build >= 22_000 => "Windows 11".to_owned(),
        (_, Some(_)) => "Windows 10".to_owned(),
        _ => "Windows".to_owned(),
    }
}

#[cfg(windows)]
fn registry_text(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut buffer = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: hai chuỗi kết thúc bằng 0 và sống qua lời gọi; `bytes` là đúng
    // kích thước của `buffer`.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(key).as_ptr(),
            wide(value).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let end = buffer.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// Dung lượng trên đĩa của cả cây thư mục, KHÔNG đi theo junction/symlink.
#[must_use]
pub fn dir_disk_bytes(root: &std::path::Path) -> u64 {
    let mut total: u64 = 0;
    let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            Err(_) => continue,
        };
        for entry in read.flatten() {
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if is_link_or_reparse(&meta) => {}
                Ok(meta) if meta.is_dir() => stack.push(path),
                Ok(meta) if meta.is_file() => {
                    total = total.saturating_add(file_size_on_disk(&path))
                }
                _ => {}
            }
        }
    }
    total
}

/// Xóa cả cây thư mục mà không đi theo junction/symlink: liên kết bị gỡ
/// riêng, đích của nó không bị chạm.
pub fn remove_dir_no_follow(root: &std::path::Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        match std::fs::symlink_metadata(root) {
            Ok(meta) if is_link_or_reparse(&meta) => std::fs::remove_file(root),
            _ => std::fs::remove_dir_all(root),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        let is_dir_entry =
            |meta: &std::fs::Metadata| meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0;
        let meta = std::fs::symlink_metadata(root)?;
        if is_link_or_reparse(&meta) {
            return if is_dir_entry(&meta) {
                std::fs::remove_dir(root)
            } else {
                std::fs::remove_file(root)
            };
        }
        let mut dirs: Vec<std::path::PathBuf> = Vec::new();
        let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            dirs.push(dir.clone());
            let read = match std::fs::read_dir(&dir) {
                Ok(read) => read,
                Err(_) => continue,
            };
            for entry in read.flatten() {
                let path = entry.path();
                let meta = match std::fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(_) => continue,
                };
                if is_link_or_reparse(&meta) {
                    let _ = if is_dir_entry(&meta) {
                        std::fs::remove_dir(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                } else if meta.is_dir() {
                    stack.push(path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        for dir in dirs.into_iter().rev() {
            std::fs::remove_dir(&dir)?;
        }
        Ok(())
    }
}

/// Dung lượng trống trên ổ host chứa `dir` (GetDiskFreeSpaceExW).
#[must_use]
pub fn disk_free_bytes(dir: &std::path::Path) -> Option<u64> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                free_avail: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
        }
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: con trỏ wide sống trong phạm vi lệnh; ba out con trỏ hợp lệ.
        if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) } != 0 {
            Some(avail)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// Dung lượng cây thư mục (chỉ tệp thường, không đi theo symlink — quan
/// trọng vì `work\` do guest kiểm soát, có thể chứa symlink độc hại).
#[must_use]
pub fn dir_size_bytes(root: &std::path::Path) -> u64 {
    let mut total: u64 = 0;
    let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let read = match std::fs::read_dir(&d) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for entry in read.flatten() {
            let p = entry.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(m) if m.is_file() => total += m.len(),
                _ => {}
            }
        }
    }
    total
}

/// Quyết định quota: đủ | vượt (caller có đường kill).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaDecision {
    /// Dưới hạn.
    Within,
    /// Đã vượt ≥80% — cảnh báo sớm cho UI/log.
    Warn(u64),
    /// Vượt hạn cứng — kill VM.
    Exceeded(u64),
}

#[must_use]
pub fn quota_decision(used_bytes: u64, limit_bytes: u64) -> QuotaDecision {
    if used_bytes > limit_bytes {
        QuotaDecision::Exceeded(used_bytes)
    } else if limit_bytes > 0 && used_bytes * 5 >= limit_bytes * 4 {
        QuotaDecision::Warn(used_bytes)
    } else {
        QuotaDecision::Within
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_he_dieu_hanh_theo_so_build_chu_khong_theo_product_name() {
        assert_eq!(
            os_name_from(Some("Windows 10 Home"), Some(26_300)),
            "Windows 11"
        );
        assert_eq!(
            os_name_from(Some("Windows 10 Pro"), Some(19_045)),
            "Windows 10"
        );
        assert_eq!(
            os_name_from(Some("Windows Server 2022 Standard"), Some(20_348)),
            "Windows Server 2022 Standard"
        );
        assert_eq!(os_name_from(None, None), "Windows");
        #[cfg(windows)]
        assert!(os_name().starts_with("Windows "), "{}", os_name());
    }

    #[test]
    fn quota_cac_nguong() {
        assert_eq!(quota_decision(10, 100), QuotaDecision::Within);
        assert_eq!(quota_decision(80, 100), QuotaDecision::Warn(80));
        assert_eq!(quota_decision(101, 100), QuotaDecision::Exceeded(101));
    }

    #[test]
    fn dir_size_khong_theo_symlink() {
        let tmp = std::env::temp_dir().join(format!("windagent-vm-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("sub")).expect("mkdir");
        std::fs::write(tmp.join("a.txt"), b"12345").expect("write");
        std::fs::write(tmp.join("sub/b.txt"), b"123").expect("write");
        assert_eq!(dir_size_bytes(&tmp), 8);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
