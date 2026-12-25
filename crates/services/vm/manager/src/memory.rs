//! How much memory a machine may grow to.

/// Trần mặc định cho capacity RAM dự trữ (MiB) và tỉ lệ RAM vật lý host.
const DEFAULT_MEMORY_CAPACITY_LIMIT_MIB: u64 = 16_384;

const HOST_MEMORY_CAPACITY_PERCENT: u64 = 75;

/// Khối RAM của guest hotplug (MiB): mọi mục tiêu RAM phải cùng lệch khối.
const MEMORY_BLOCK_MIB: u64 = 128;

#[must_use]
pub fn align_memory_up_mib(value: u64) -> u64 {
    value.div_ceil(MEMORY_BLOCK_MIB) * MEMORY_BLOCK_MIB
}

/// Tổng RAM vật lý của host (MiB), 0 nếu không đọc được/không phải Windows.
#[must_use]
pub fn host_total_memory_mib() -> u64 {
    crate::host_memory().total_mib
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

/// Capacity RAM của máy ảo dùng chung: không dưới `memory_mib`, tròn khối 128.
#[must_use]
pub fn agent_memory_capacity_mib(memory_mib: u64) -> u64 {
    let capacity = default_memory_capacity_mib(memory_mib, host_total_memory_mib())
        .max(memory_mib)
        .div_ceil(128)
        .saturating_mul(128);
    capacity.min(262_144)
}
