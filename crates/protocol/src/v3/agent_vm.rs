//! G7 · Máy ảo dùng chung nhiều agent (ADR-G7-004, P3): một AgentVm sống
//! lâu trên tệp đĩa cố định, nhiều phiên được nạp vào bằng thư mục + cgroup
//! riêng mà không khởi động lại máy ảo.
//!
//! Quy ước số giống các module `vm/*`: không dùng `f64`, dung lượng tính
//! bằng byte/MiB dạng [`SafeU64`].

pub const AGENT_VM_STATUS: &str = "agent_vm/status";
pub const AGENT_VM_START: &str = "agent_vm/start";
pub const AGENT_VM_STOP: &str = "agent_vm/stop";
pub const AGENT_VM_SET_RESOURCES: &str = "agent_vm/set_resources";
pub const AGENT_VM_RESIZE_DISK: &str = "agent_vm/resize_disk";
pub const AGENT_VM_BUILD_TEMPLATE: &str = "agent_vm/build_template";
pub const AGENT_VM_CLEANUP: &str = "agent_vm/cleanup";
