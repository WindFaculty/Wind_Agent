//! Virtual machines: `vm.*` for any one machine, `vm.shared.*` for what only
//! the machine that sessions share can do.
//!
//! A [`VmId`] is the session id for the machine of a session, else the name of
//! the machine; `host` is the computer itself. Topic `vm:<vm_id>` follows one.
//! The shared machine is one item of `vm.list`, under its name; its sessions are
//! not machines, and its activity says which of them did what.

mod activity;
mod display;
mod exec;
mod metrics;
mod shared;
mod sync;

pub use activity::*;
pub use display::*;
pub use exec::*;
pub use metrics::*;
pub use shared::*;
pub use sync::*;

use windagent_api_macros::dto;

use crate::method::Registry;
use crate::value::{Cursor, Empty, JobAccepted, SafeU64, SessionId, VmId, Watermark, WorkspaceId};

pub(crate) fn register(registry: &mut Registry) {
    register_methods(registry);
    register_topics(registry);
    activity::register_methods(registry);
    display::register_methods(registry);
    exec::register_methods(registry);
    metrics::register_methods(registry);
    shared::register_methods(registry);
    sync::register_methods(registry);
}

crate::methods! {
    group D;
    /// State and use of a machine.
    query "vm.status" VmStatusGet(VmIdParams) -> VmStatusResult, v3 ["vm/status"];
    /// The machines, last updated first, and the computer they run on.
    query "vm.list" VmList(VmListParams) -> VmListResult, v3 ["vm/list"];
    /// Adds a machine that no session owns. It is not started.
    command "vm.create" VmCreate(VmCreateParams) -> VmStatus, v3 [];
    /// Boots a stopped machine.
    command "vm.start" VmStart(VmIdParams) -> VmStatus, v3 [], timeout_ms 180_000;
    /// Shuts the machine down cleanly.
    command "vm.stop" VmStop(VmIdParams) -> VmStatus, v3 ["vm/stop"];
    /// Ends the machine at once.
    command "vm.kill" VmKill(VmIdParams) -> VmStatus, v3 ["vm/kill"];
    /// Removes the machine, and its files when `delete_data` is set.
    command "vm.delete" VmDelete(VmDeleteParams) -> Empty, v3 ["vm/delete"];
    /// Changes processors and memory, restarting the machine if it must.
    command "vm.resize" VmResize(VmResizeParams) -> VmStatus, v3 ["vm/resize"];
    /// Processors and memory of the running guest.
    query "vm.resource.get" VmResourceGet(VmIdParams) -> VmResources, v3 ["vm/resources"];
    /// Changes processors, memory or limits of the running guest, without a restart.
    command "vm.resource.set" VmResourceSet(VmResourceSetParams) -> VmResources, v3 ["vm/resources_set"];
    /// Changes what the guest can reach on the network.
    command "vm.network.set" VmNetworkSet(VmNetworkSetParams) -> VmStatus, v3 ["vm/set_network"];
    /// Brings the guest changes into the workspace. `Job.result` is `{ "files_changed", "files_deleted", "conflicts" }`.
    job "vm.import" VmImport(VmIdParams) -> JobAccepted => VmImportResult, v3 ["vm/import"];
    /// Copies the guest changes to the shared work folder. `Job.result` is `{ "files_changed" }`.
    job "vm.export" VmExport(VmIdParams) -> JobAccepted => VmExportResult, v3 ["vm/export"];
    /// Last lines of the machine log.
    query "vm.log" VmLog(VmLogParams) -> VmLogResult, v3 ["vm/log"];
    /// End of the serial console of the guest.
    query "vm.console" VmConsole(VmConsoleParams) -> VmText, v3 ["vm/console"];
    /// Machines and folders that no session owns. Changes nothing.
    query "vm.orphan.list" VmOrphanList(Empty) -> VmOrphanListResult, v3 ["vm/orphans"];
    /// Removes the orphans that are proven to be ours and old enough.
    command "vm.orphan.clean" VmOrphanClean(Empty) -> VmOrphanCleanResult, v3 [];
    /// Reads the desktop template, and starts building it when `build` is set.
    command "vm.gui_template" VmGuiTemplate(VmGuiTemplateParams) -> VmTemplate, v3 ["vm/gui_template"];
}

crate::topics! {
    /// Machines created, changed or removed.
    single "vms" VmsTopic => VmsEvent;
    /// Everything that happens in one machine.
    keyed "vm" VmTopic => VmEvent;
}

#[dto]
pub enum VmState {
    NotCreated,
    Creating,
    Running,
    Attaching,
    Stopped,
    Error,
}

#[dto]
pub enum VmNetworkPreset {
    /// Internet, but not the local network; only the model gateway of the host.
    Default,
    /// Out through the proxy of the host only. Changing to it restarts the machine.
    ProxyOnly,
    Offline,
}

/// Defaults of new machines, or the override for one employee or session.
#[dto]
pub struct VmSettings {
    pub processors: u32,
    pub ram_mib: SafeU64,
    /// Most memory that can be added while running; worked out when omitted.
    pub ram_max_mib: Option<SafeU64>,
    pub scratch_gib: u32,
    pub root_workload: bool,
    pub network: VmNetworkPreset,
    /// The machine is ended when its work folder grows past this.
    pub work_quota_mib: Option<SafeU64>,
    pub data_root: Option<String>,
    pub runtime_root: Option<String>,
    pub scratch_template: Option<String>,
    /// Gives the guest a desktop, and the agent tools to use it.
    pub gui: bool,
}

#[dto]
pub enum VmFeatureName {
    /// The long-running daemon in the guest is connected.
    Guestd,
    ConcurrentExec,
    MemoryGrow,
    MemoryShrink,
    CpuHotplug,
    Display,
    GuiTools,
    Vsock,
    Root,
}

#[dto]
pub struct VmFeature {
    pub name: VmFeatureName,
    pub supported: bool,
    /// Usable right now.
    pub active: bool,
    /// Why it is not supported or not active, in Vietnamese.
    pub limitation: Option<String>,
}

#[dto]
pub struct VmStatus {
    pub vm_id: VmId,
    pub name: Option<String>,
    /// Set for the machine of a session.
    pub session_id: Option<SessionId>,
    pub state: VmState,
    pub pid: Option<u32>,
    /// Percent of one host core times 100: 1234 is 12.34%.
    pub cpu_percent_x100: Option<u32>,
    pub ram_bytes: Option<SafeU64>,
    /// Processors of the machine; omitted when not known yet.
    pub cpus: Option<u32>,
    /// Memory of the machine in MiB; omitted when not known yet.
    pub memory_mib: Option<SafeU64>,
    /// Disk of the machine in GiB; omitted when not known yet.
    pub disk_gib: Option<SafeU64>,
    pub scratch_used_bytes: Option<SafeU64>,
    pub work_used_bytes: Option<SafeU64>,
    pub network: VmNetworkPreset,
    pub root: bool,
    /// In Vietnamese.
    pub message: Option<String>,
    /// Paths changed on both sides; see `vm.sync.resolve`.
    pub conflicts: Vec<String>,
    pub features: Vec<VmFeature>,
}

#[dto]
pub struct VmIdParams {
    pub vm_id: VmId,
}

#[dto]
pub struct VmStatusResult {
    pub vm: VmStatus,
    /// Position in topic `vm:<vm_id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct VmImportResult {
    /// Files written into the workspace.
    pub files_changed: u32,
    /// Files removed from the workspace.
    pub files_deleted: u32,
    /// Paths changed on both sides; see `vm.sync.resolve`.
    pub conflicts: Vec<String>,
}

#[dto]
pub struct VmExportResult {
    /// Files changed in the shared work folder.
    pub files_changed: u32,
}

#[dto]
pub struct VmListParams {
    /// Only the machines of this workspace.
    pub workspace_id: Option<WorkspaceId>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct VmSummary {
    pub title: Option<String>,
    pub updated_ms: SafeU64,
    pub vm: VmStatus,
}

#[dto]
pub struct VmListResult {
    pub items: Vec<VmSummary>,
    pub host: HostMachine,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `vms`.
    pub watermark: Watermark,
}

/// The computer the host runs on. Its activity has commands only.
#[dto]
pub struct HostMachine {
    pub os: String,
    pub cpus: u32,
    pub memory_mib: SafeU64,
    pub disk_gib: SafeU64,
}

#[dto]
pub struct VmCreateParams {
    pub name: String,
    pub vcpus: u32,
    pub memory_mib: SafeU64,
    pub disk_gib: u32,
}

#[dto]
pub struct VmDeleteParams {
    pub vm_id: VmId,
    pub delete_data: bool,
}

#[dto]
pub struct VmResizeParams {
    pub vm_id: VmId,
    pub vcpu: u32,
    pub ram_mib: SafeU64,
}

/// Use and limits of one session inside a machine.
#[dto]
pub struct VmSessionResourceUsage {
    /// CPU time used so far.
    pub cpu_usage_usec: SafeU64,
    pub memory_bytes: SafeU64,
    /// CPU time allowed per period; no limit when omitted.
    pub cpu_max_quota_us: Option<SafeU64>,
    pub cpu_max_period_us: SafeU64,
    /// No limit when omitted.
    pub memory_max_bytes: Option<SafeU64>,
}

#[dto]
pub struct VmResources {
    pub vm_id: VmId,
    pub running: bool,
    pub online_vcpu: Option<u32>,
    pub max_vcpu: u32,
    pub mem_total_mib: Option<SafeU64>,
    pub mem_available_mib: Option<SafeU64>,
    /// Boot memory plus what was added.
    pub mem_target_mib: SafeU64,
    pub mem_min_mib: SafeU64,
    pub mem_capacity_mib: SafeU64,
    pub autoscale_cpu: bool,
    pub autoscale_memory: bool,
    pub disk_total_bytes: Option<SafeU64>,
    pub disk_free_bytes: Option<SafeU64>,
    pub session_usage: Option<VmSessionResourceUsage>,
}

/// Omitted fields stay as they are.
#[dto]
pub struct VmResourceSetParams {
    pub vm_id: VmId,
    /// Session whose limits to set, in the shared machine.
    pub session_id: Option<SessionId>,
    pub vcpu: Option<u32>,
    /// A multiple of 128 between `mem_min_mib` and `mem_capacity_mib`.
    pub memory_mib: Option<SafeU64>,
    pub autoscale_cpu: Option<bool>,
    pub autoscale_memory: Option<bool>,
    /// Percent of one vCPU; 0 removes the limit. Shared machine only.
    pub session_cpu_limit_percent: Option<u32>,
    /// 0 removes the limit. Shared machine only.
    pub session_memory_limit_mib: Option<SafeU64>,
}

#[dto]
pub struct VmNetworkSetParams {
    pub vm_id: VmId,
    pub preset: VmNetworkPreset,
    /// Port of the host proxy, for `proxy_only`.
    pub proxy_port: Option<u32>,
}

#[dto]
pub struct VmLogParams {
    pub vm_id: VmId,
    pub tail_lines: Option<u32>,
}

#[dto]
pub struct VmLogResult {
    pub lines: Vec<String>,
}

#[dto]
pub struct VmConsoleParams {
    pub vm_id: VmId,
    /// 64 KiB when omitted, at most 128 KiB.
    pub max_bytes: Option<u32>,
}

/// The end of a text.
#[dto]
pub struct VmText {
    pub text: String,
    /// Earlier text was left out.
    pub truncated: bool,
}

#[dto]
pub enum VmOrphanKind {
    Process,
    SessionDir,
    TempDir,
}

#[dto]
pub struct VmOrphan {
    pub kind: VmOrphanKind,
    pub session_id: Option<SessionId>,
    pub pid: Option<u32>,
    pub path: Option<String>,
    /// Size on disk of a folder.
    pub bytes: Option<SafeU64>,
    /// In Vietnamese.
    pub reason: String,
    /// Removed by this call.
    pub cleaned: bool,
}

#[dto]
pub struct VmOrphanListResult {
    pub items: Vec<VmOrphan>,
}

#[dto]
pub struct VmOrphanCleanResult {
    pub items: Vec<VmOrphan>,
    pub freed_bytes: SafeU64,
}

#[dto]
pub struct VmGuiTemplateParams {
    pub build: bool,
}

#[dto]
pub enum VmTemplateState {
    Missing,
    Building,
    Ready,
    Failed,
}

#[dto]
pub struct VmTemplate {
    pub state: VmTemplateState,
    pub version: Option<String>,
    pub path: Option<String>,
    pub size_bytes: Option<SafeU64>,
    /// Progress or why it failed, in Vietnamese.
    pub message: Option<String>,
}

/// A loopback address to open once, soon, for audio, screen or terminal data.
#[dto]
pub struct StreamTicket {
    /// `ws://127.0.0.1:<port>/?token=...`; the token works once.
    pub url: String,
    pub expires_ms: SafeU64,
}

#[dto(tag = "type", content = "data")]
pub enum VmsEvent {
    /// Created or changed.
    #[serde(rename = "vm.updated")]
    VmUpdated(VmStatus),
    #[serde(rename = "vm.deleted")]
    VmDeleted { vm_id: VmId },
    #[serde(rename = "shared.updated")]
    SharedUpdated(SharedVmStatus),
    #[serde(rename = "gui_template.updated")]
    GuiTemplateUpdated(VmTemplate),
}

#[dto(tag = "type", content = "data")]
pub enum VmEvent {
    #[serde(rename = "vm.updated")]
    Updated(VmStatus),
    #[serde(rename = "shared.updated")]
    SharedUpdated(SharedVmStatus),
    #[serde(rename = "resource.updated")]
    ResourceUpdated(VmResources),
    #[serde(rename = "exec.updated")]
    ExecUpdated(VmExec),
    /// Append `text` to the output of the command.
    #[serde(rename = "exec.output_added")]
    ExecOutputAdded { exec_id: crate::value::ExecId, text: String },
    #[serde(rename = "sync.recorded")]
    SyncRecorded(VmSyncEntry),
    #[serde(rename = "display.updated")]
    DisplayUpdated(VmDisplayStatus),
    #[serde(rename = "vm.activity_added")]
    ActivityAdded(VmActivity),
    #[serde(rename = "vm.measured")]
    Measured(VmMetricSample),
}
