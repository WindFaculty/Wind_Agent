//! `windagent-vm` — tầng máy ảo cho agent (G6, ADR-G6-001).
//!
//! Mỗi phiên agent có một microVM NVX chạy dài (Ubuntu trên Windows
//! Hypervisor Platform): agent có toàn quyền trong guest (bash, cài đặt,
//! build...) mà không cần duyệt từng lệnh và không chạm được vào host
//! ngoài thư mục chia sẻ `work\` duy nhất. Khóa API không bao giờ vào guest.
//! Desktop/runtime-host là khung điều khiển; crate này bọc vòng đời, thực
//! thi, mạng và hạn mức của máy ảo.

pub mod admission;
pub mod agent_template;
pub mod error;
pub mod export;
pub mod gui_build;
pub mod gui_session;
pub mod gui_template;
pub mod manager;
pub mod manifest;
pub mod memory;
pub mod network;
pub mod orphans;
pub mod paths;
pub mod runtime;
pub mod saved;
pub mod shipped;
pub mod sparse;
pub mod spec;
pub mod winproc;

pub use admission::{
    ADMISSION_ENV, AdmissionPolicy, AdmissionRefusal, HostMemory, VmRequest, VmUsage,
    admission_decision,
};
pub use error::{VmError, VmResult};
pub use export::ShareSpec;
pub use gui_build::build_template;
pub use manager::{
    ExecCommand, ExecCommandResult, ExecHooks, ExecOutcome, MEMORY_BLOCK_BYTES, MemoryPlanStep,
    ProcessInfo, VmManager, VmResourceState, memory_plan, memory_plugged_target,
    parse_process_probe, service_spec, service_spec_with_env,
};
pub use manifest::{FileSig, HostManifest, MergeReport, WorkChange, WorkChangeKind};
pub use nvx::host::agent::{
    MemoryAction, MemoryChange, ResourceRequest, ServiceReply, ServiceRequest, ServiceSpec,
    ServiceState,
};
pub use nvx::host::vmm::{MemoryState, expansion_ranges};
pub use orphans::{Orphan, OrphanHost, OrphanKind};
pub use paths::{GUEST_PATH, SessionPaths, VmRoot};
pub use saved::{SavedFile, load_saved_vm, save_saved_vm};
pub use spec::{
    AGENT_VM_DEFAULT_DISK_GIB, AGENT_VM_DEFAULT_NAME, AgentVmSpec, VmNetworkPreset,
    VmSessionRecord, VmSpec, VmState, VmStatus,
};
pub use winproc::{
    HostProcess, QuotaDecision, dir_disk_bytes, dir_size_bytes, disk_free_bytes, host_memory,
    list_processes, quota_decision, terminate_process,
};
