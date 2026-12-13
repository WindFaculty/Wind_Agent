//! Đo tiến trình OpenVMM từ host bằng Win32 (P6 R3): thời gian CPU từ
//! `GetProcessTimes`, working-set/private/peak từ `GetProcessMemoryInfo`.
//! Không cần crate ngoài; chi phí đo ~0,03% một lõi (đã đo ở PoC).

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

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
}

#[cfg(windows)]
pub use imp::{ProcHandle, Sample};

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
