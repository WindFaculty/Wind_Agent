//! The one long-lived machine that several sessions share.

use windagent_api_macros::dto;

use crate::ns::vm::{VmState, VmTemplateState};
use crate::value::{Empty, JobAccepted, SafeU64, SessionId, Watermark};

crate::methods! {
    group D;
    /// State, size and sessions of the shared machine.
    query "vm.shared.status" VmSharedStatus(VmSharedParams) -> SharedVmStatusResult,
        v3 ["agent_vm/status"];
    /// Boots the shared machine. `Job.result` is `{ "name" }`.
    job "vm.shared.start" VmSharedStart(VmSharedStartParams) -> JobAccepted => VmSharedStartResult, v3 ["agent_vm/start"];
    /// Stops the shared machine.
    command "vm.shared.stop" VmSharedStop(VmSharedStopParams) -> SharedVmStatus, v3 ["agent_vm/stop"];
    /// Changes processors or memory of the shared machine while it runs.
    command "vm.shared.resource.set" VmSharedResourceSet(VmSharedResourceSetParams) -> SharedVmStatus,
        v3 ["agent_vm/set_resources"];
    /// Grows the disk; it cannot shrink. `Job.result` is `{ "disk_gib" }`.
    job "vm.shared.disk.resize" VmSharedDiskResize(VmSharedDiskResizeParams) -> JobAccepted => VmSharedDiskResizeResult,
        v3 ["agent_vm/resize_disk"];
    /// Builds the base template. `Job.result` is `{ "version", "path", "size_bytes" }`.
    job "vm.shared.template.build" VmSharedTemplateBuild(Empty) -> JobAccepted => VmSharedTemplateBuildResult,
        v3 ["agent_vm/build_template"];
    /// Removes folders of idle sessions. `Job.result` is `{ "removed" }`.
    job "vm.shared.cleanup" VmSharedCleanup(VmSharedCleanupParams) -> JobAccepted => VmSharedCleanupResult,
        v3 ["agent_vm/cleanup"];
}

#[dto]
pub struct SharedVmSession {
    pub session_id: SessionId,
    pub used_bytes: SafeU64,
}

#[dto]
pub struct SharedVmStatus {
    pub name: String,
    pub state: VmState,
    pub pid: Option<u32>,
    /// Configured most.
    pub processors: u32,
    pub online_processors: Option<u32>,
    /// Memory at boot.
    pub memory_mib: SafeU64,
    pub disk_gib: u32,
    pub uptime_s: Option<SafeU64>,
    /// Unless `ready`, a new machine boots from the plain default disk.
    pub template_state: VmTemplateState,
    pub template_version: Option<String>,
    pub disk_total_bytes: Option<SafeU64>,
    pub disk_free_bytes: Option<SafeU64>,
    pub mem_total_mib: Option<SafeU64>,
    pub mem_available_mib: Option<SafeU64>,
    pub sessions: Vec<SharedVmSession>,
    /// In Vietnamese.
    pub message: Option<String>,
}

#[dto]
pub struct VmSharedParams {
    /// `default` when omitted.
    pub name: Option<String>,
}

#[dto]
pub struct SharedVmStatusResult {
    pub vm: SharedVmStatus,
    /// Position in topic `vm:<name>`.
    pub watermark: Watermark,
}

#[dto]
pub struct VmSharedStartResult {
    pub name: String,
}

#[dto]
pub struct VmSharedDiskResizeResult {
    pub disk_gib: u32,
}

#[dto]
pub struct VmSharedTemplateBuildResult {
    pub version: String,
    pub path: String,
    pub size_bytes: SafeU64,
}

#[dto]
pub struct VmSharedCleanupResult {
    /// Session folders removed.
    pub removed: u32,
}

#[dto]
pub struct VmSharedStartParams {
    pub name: Option<String>,
    /// The three sizes apply only when the machine is created.
    pub processors: Option<u32>,
    pub memory_mib: Option<SafeU64>,
    pub disk_gib: Option<u32>,
}

#[dto]
pub struct VmSharedStopParams {
    pub name: Option<String>,
    /// Ends it at once.
    pub force: bool,
}

#[dto]
pub struct VmSharedResourceSetParams {
    pub name: Option<String>,
    pub processors: Option<u32>,
    /// A multiple of 128.
    pub memory_mib: Option<SafeU64>,
}

#[dto]
pub struct VmSharedDiskResizeParams {
    pub name: Option<String>,
    pub disk_gib: u32,
}

#[dto]
pub struct VmSharedCleanupParams {
    pub name: Option<String>,
    /// Only sessions idle longer than this; 24 hours when omitted.
    pub older_than_s: Option<SafeU64>,
}
