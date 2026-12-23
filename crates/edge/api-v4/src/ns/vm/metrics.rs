//! Use of a machine, or of the computer, over time.

use windagent_api_macros::dto;

use crate::value::{SafeU64, VmId, Watermark};

crate::methods! {
    group D;
    /// Recent samples, oldest first. New ones arrive as `vm.measured`.
    query "vm.metrics.get" VmMetricsGet(VmMetricsGetParams) -> VmMetricsGetResult, v3 [];
}

#[dto]
pub struct VmMetricsGetParams {
    /// The computer itself when omitted (topic `vm:host`).
    pub vm_id: Option<VmId>,
}

/// A value is omitted when it cannot be measured.
#[dto]
pub struct VmMetricSample {
    pub at_ms: SafeU64,
    /// Share of all processors of the machine, 0 to 1.
    pub cpu_ratio: Option<f64>,
    pub memory_used_bytes: Option<SafeU64>,
    pub memory_total_bytes: Option<SafeU64>,
    pub network_received_bytes_per_s: Option<SafeU64>,
    pub network_sent_bytes_per_s: Option<SafeU64>,
    pub disk_used_bytes: Option<SafeU64>,
    pub disk_total_bytes: Option<SafeU64>,
}

#[dto]
pub struct VmMetricsGetResult {
    pub samples: Vec<VmMetricSample>,
    /// Position in topic `vm:<vm_id>`, or `vm:host`.
    pub watermark: Watermark,
}
