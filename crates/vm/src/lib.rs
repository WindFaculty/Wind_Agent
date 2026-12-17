//! `windagent-vm` — tầng máy ảo cho agent (G6, ADR-G6-001).
//!
//! Mỗi phiên agent có một microVM NVX chạy dài (Ubuntu trên Windows
//! Hypervisor Platform): agent có toàn quyền trong guest (bash, cài đặt,
//! build...) mà không cần duyệt từng lệnh và không chạm được vào host
//! ngoài thư mục chia sẻ `work\` duy nhất. Khóa API không bao giờ vào guest.
//! Desktop/runtime-host là khung điều khiển; crate này bọc vòng đời, thực
//! thi, mạng và hạn mức của máy ảo.

pub mod error;
pub mod export;
pub mod gui_template;
pub mod manager;
pub mod manifest;
pub mod network;
pub mod paths;
pub mod runtime;
pub mod saved;
pub mod sparse;
pub mod spec;
pub mod winproc;

pub use error::{VmError, VmResult};
pub use export::ShareSpec;
pub use manager::{
    ExecCommand, ExecCommandResult, ExecHooks, ExecOutcome, MEMORY_BLOCK_BYTES, MemoryPlanStep,
    ProcessInfo, VmManager, VmResourceState, memory_plan, memory_plugged_target,
    parse_process_probe,
};
pub use manifest::{FileSig, HostManifest, MergeReport, WorkChange, WorkChangeKind};
pub use nvx::host::agent::{
    MemoryAction, MemoryChange, ResourceRequest, ServiceReply, ServiceRequest, ServiceSpec,
    ServiceState,
};
pub use nvx::host::vmm::{MemoryState, expansion_ranges};
pub use paths::{SessionPaths, VmRoot};
pub use saved::{SavedFile, load_saved_vm, save_saved_vm};
pub use spec::{VmNetworkPreset, VmSessionRecord, VmSpec, VmState, VmStatus};
pub use winproc::{QuotaDecision, dir_size_bytes, disk_free_bytes, quota_decision};
