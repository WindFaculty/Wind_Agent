//! How much memory a machine may grow to.

/// Trần mặc định cho capacity RAM dự trữ (MiB) và tỉ lệ RAM vật lý host.
const DEFAULT_MEMORY_CAPACITY_LIMIT_MIB: u64 = 16_384;

const HOST_MEMORY_CAPACITY_PERCENT: u64 = 75;

/// Khối RAM của guest hotplug (MiB): mọi mục tiêu RAM phải cùng lệch khối.
const MEMORY_BLOCK_MIB: u64 = 128;

pub(crate) fn align_memory_up_mib(value: u64) -> u64 {
    value.div_ceil(MEMORY_BLOCK_MIB) * MEMORY_BLOCK_MIB
}

/// Tổng RAM vật lý của host (MiB), 0 nếu không đọc được/không phải Windows.
pub(crate) fn host_total_memory_mib() -> u64 {
    #[cfg(windows)]
    {
        use std::mem::size_of;
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` hợp lệ với `dwLength` đã đặt; gọi API Win32 đồng bộ.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 {
            status.ullTotalPhys / (1024 * 1024)
        } else {
            0
        }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Capacity RAM mặc định (MiB) khi tạo VM: `min(max(ram*4, ram), 16384,
/// 75% RAM vật lý host)`, làm tròn xuống bội 128 nhưng không dưới `ram`.
#[must_use]
pub fn default_memory_capacity_mib(ram_mib: u64, host_total_mib: u64) -> u64 {
    let ram_mib = ram_mib.max(1);
    let desired = ram_mib
        .saturating_mul(4)
        .max(ram_mib)
        .min(DEFAULT_MEMORY_CAPACITY_LIMIT_MIB);
    let host_cap = host_total_mib.saturating_mul(HOST_MEMORY_CAPACITY_PERCENT) / 100;
    let target = desired.min(host_cap).max(ram_mib);
    let rounded = (target / 128) * 128;
    if rounded >= ram_mib {
        rounded
    } else {
        ram_mib.div_ceil(128) * 128
    }
}
