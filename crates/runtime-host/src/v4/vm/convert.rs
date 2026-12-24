//! Chuyển kiểu giữa giao thức v3 (host đang chạy) và hợp đồng v4 của máy ảo.

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::SafeU64;
use windagent_protocol::v3 as p;

use super::super::convert::num;
use super::super::error;

pub fn state(value: p::VmState) -> q::VmState {
    match value {
        p::VmState::NotCreated => q::VmState::NotCreated,
        p::VmState::Creating => q::VmState::Creating,
        p::VmState::Running => q::VmState::Running,
        p::VmState::Attaching => q::VmState::Attaching,
        p::VmState::Stopped => q::VmState::Stopped,
        p::VmState::Error => q::VmState::Error,
    }
}

pub fn network(value: p::VmNetworkPreset) -> q::VmNetworkPreset {
    match value {
        p::VmNetworkPreset::Default => q::VmNetworkPreset::Default,
        p::VmNetworkPreset::ProxyOnly => q::VmNetworkPreset::ProxyOnly,
        p::VmNetworkPreset::Offline => q::VmNetworkPreset::Offline,
    }
}

pub fn wide(value: u32) -> p::SafeU64 {
    p::SafeU64::new(u64::from(value))
}

pub fn v3_network(value: q::VmNetworkPreset) -> p::VmNetworkPreset {
    match value {
        q::VmNetworkPreset::Default => p::VmNetworkPreset::Default,
        q::VmNetworkPreset::ProxyOnly => p::VmNetworkPreset::ProxyOnly,
        q::VmNetworkPreset::Offline => p::VmNetworkPreset::Offline,
    }
}

fn feature_name(value: p::VmFeatureName) -> q::VmFeatureName {
    match value {
        p::VmFeatureName::Guestd => q::VmFeatureName::Guestd,
        p::VmFeatureName::ConcurrentExec => q::VmFeatureName::ConcurrentExec,
        p::VmFeatureName::MemoryGrow => q::VmFeatureName::MemoryGrow,
        p::VmFeatureName::MemoryShrink => q::VmFeatureName::MemoryShrink,
        p::VmFeatureName::CpuHotplug => q::VmFeatureName::CpuHotplug,
        p::VmFeatureName::Display => q::VmFeatureName::Display,
        p::VmFeatureName::GuiTools => q::VmFeatureName::GuiTools,
        p::VmFeatureName::Vsock => q::VmFeatureName::Vsock,
        p::VmFeatureName::Root => q::VmFeatureName::Root,
    }
}

fn feature(value: p::VmFeature) -> q::VmFeature {
    q::VmFeature {
        name: feature_name(value.name),
        supported: value.supported,
        active: value.active,
        limitation: value.limitation,
    }
}

pub fn template_from_gui(value: p::VmGuiTemplateResult) -> q::VmTemplate {
    q::VmTemplate {
        state: match value.state {
            p::VmGuiTemplateState::Missing => q::VmTemplateState::Missing,
            p::VmGuiTemplateState::Building => q::VmTemplateState::Building,
            p::VmGuiTemplateState::Ready => q::VmTemplateState::Ready,
            p::VmGuiTemplateState::Failed => q::VmTemplateState::Failed,
        },
        version: value.version,
        path: value.path,
        size_bytes: value.size_bytes.map(num),
        message: value.message,
    }
}

/// Thông tin đặc tả đọc từ bản ghi `vm.json`.
#[derive(Clone, Copy, Default)]
pub struct SpecInfo {
    pub processors: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u32>,
}

pub fn status(
    vm_id: &str,
    session_id: Option<&str>,
    name: Option<String>,
    value: p::VmStatusResult,
    spec: SpecInfo,
) -> q::VmStatus {
    q::VmStatus {
        vm_id: vm_id.into(),
        name,
        session_id: session_id.map(Into::into),
        state: state(value.state),
        pid: value.pid.and_then(|pid| u32::try_from(pid.get()).ok()),
        cpu_percent_x100: value
            .cpu_percent_x100
            .and_then(|v| u32::try_from(v.get()).ok()),
        ram_bytes: value.ram_bytes.map(num),
        cpus: spec.processors,
        memory_mib: spec.memory_mib.map(SafeU64::new),
        disk_gib: spec.disk_gib.map(|gib| SafeU64::new(u64::from(gib))),
        scratch_used_bytes: value.scratch_used_bytes.map(num),
        work_used_bytes: value.work_used_bytes.map(num),
        network: network(value.preset),
        root: value.root,
        message: value.message,
        conflicts: value.conflicts,
        features: value.features.into_iter().map(feature).collect(),
    }
}

pub fn shared(value: p::AgentVmStatusResult) -> q::SharedVmStatus {
    q::SharedVmStatus {
        name: value.name,
        state: state(value.state),
        pid: value.pid.and_then(|pid| u32::try_from(pid.get()).ok()),
        processors: u32::try_from(value.processors.get()).unwrap_or(u32::MAX),
        online_processors: value
            .online_processors
            .and_then(|v| u32::try_from(v.get()).ok()),
        memory_mib: num(value.memory_mib),
        disk_gib: u32::try_from(value.disk_gib.get()).unwrap_or(u32::MAX),
        uptime_s: value.uptime_s.map(num),
        template_state: match value.template_state {
            p::AgentVmTemplateState::Missing => q::VmTemplateState::Missing,
            p::AgentVmTemplateState::Building => q::VmTemplateState::Building,
            p::AgentVmTemplateState::Ready => q::VmTemplateState::Ready,
            p::AgentVmTemplateState::Failed => q::VmTemplateState::Failed,
        },
        template_version: value.template_version,
        disk_total_bytes: value.disk_total_bytes.map(num),
        disk_free_bytes: value.disk_free_bytes.map(num),
        mem_total_mib: value.mem_total_mib.map(num),
        mem_available_mib: value.mem_available_mib.map(num),
        sessions: value
            .sessions
            .into_iter()
            .map(|session| q::SharedVmSession {
                session_id: session.session_id.into(),
                used_bytes: num(session.used_bytes),
            })
            .collect(),
        message: value.message,
    }
}

pub fn resources(vm_id: &str, value: p::VmResourcesResult) -> q::VmResources {
    q::VmResources {
        vm_id: vm_id.into(),
        running: value.running,
        online_vcpu: value.online_vcpu.and_then(|v| u32::try_from(v.get()).ok()),
        max_vcpu: u32::try_from(value.max_vcpu.get()).unwrap_or(u32::MAX),
        mem_total_mib: value.mem_total_mib.map(num),
        mem_available_mib: value.mem_available_mib.map(num),
        mem_target_mib: num(value.mem_target_mib),
        mem_min_mib: num(value.mem_min_mib),
        mem_capacity_mib: num(value.mem_capacity_mib),
        autoscale_cpu: value.autoscale_cpu,
        autoscale_memory: value.autoscale_memory,
        disk_total_bytes: value.disk_total_bytes.map(num),
        disk_free_bytes: value.disk_free_bytes.map(num),
        session_usage: value.session_usage.map(|usage| q::VmSessionResourceUsage {
            cpu_usage_usec: num(usage.cpu_usage_usec),
            memory_bytes: num(usage.memory_bytes),
            cpu_max_quota_us: usage.cpu_max_quota_us.map(num),
            cpu_max_period_us: num(usage.cpu_max_period_us),
            memory_max_bytes: usage.memory_max_bytes.map(num),
        }),
    }
}

pub fn exec(_vm_id: &str, value: p::VmExecInfo) -> q::VmExec {
    q::VmExec {
        exec_id: value.exec_id.into(),
        session_id: value.session_id.0.into(),
        tool_call_id: value.tool_call_id.map(|id| id.0.into()),
        command: value.command,
        cwd_guest: value.cwd_guest,
        started_ms: num(value.started_ms),
        state: match value.state {
            p::VmExecState::Running => q::VmExecState::Running,
            p::VmExecState::Exited => q::VmExecState::Exited,
        },
        stdin_open: value.stdin_open,
        exit_code: value.exit_code,
        detached: value.detached,
    }
}

pub fn process(value: p::VmProcess) -> q::VmProcess {
    q::VmProcess {
        pid: u32::try_from(value.pid.get()).unwrap_or(u32::MAX),
        ppid: value.ppid.and_then(|v| u32::try_from(v.get()).ok()),
        user: value.user,
        cpu_percent_x100: value
            .cpu_percent_x100
            .and_then(|v| u32::try_from(v.get()).ok()),
        rss_bytes: value.rss_bytes.map(num),
        elapsed_s: value.elapsed_s.map(num),
        command: value.command,
    }
}

pub fn sync_entry(value: p::VmSyncEntry) -> q::VmSyncEntry {
    q::VmSyncEntry {
        at_ms: num(value.at_ms),
        direction: match value.direction {
            p::VmSyncDirection::HostToVm => q::VmSyncDirection::HostToVm,
            p::VmSyncDirection::VmToWork => q::VmSyncDirection::VmToWork,
            p::VmSyncDirection::Import => q::VmSyncDirection::Import,
            p::VmSyncDirection::Export => q::VmSyncDirection::Export,
            p::VmSyncDirection::Resolve => q::VmSyncDirection::Resolve,
        },
        trigger: match value.trigger {
            p::VmSyncTrigger::Exec => q::VmSyncTrigger::Exec,
            p::VmSyncTrigger::TurnStart => q::VmSyncTrigger::TurnStart,
            p::VmSyncTrigger::TurnEnd => q::VmSyncTrigger::TurnEnd,
            p::VmSyncTrigger::User => q::VmSyncTrigger::User,
        },
        files_changed: u32::try_from(value.files_changed.get()).unwrap_or(u32::MAX),
        files_deleted: u32::try_from(value.files_deleted.get()).unwrap_or(u32::MAX),
        conflicts: value.conflicts,
        duration_ms: num(value.duration_ms),
        error: value.error,
    }
}

pub fn file_change(value: p::VmFileChange) -> q::VmFileChange {
    q::VmFileChange {
        path: value.path,
        change: match value.change {
            p::VmFileChangeKind::Added => q::VmFileChangeKind::Added,
            p::VmFileChangeKind::Modified => q::VmFileChangeKind::Modified,
            p::VmFileChangeKind::Deleted => q::VmFileChangeKind::Deleted,
        },
        conflict: value.conflict,
        guest_size: value.guest_size.map(num),
    }
}

pub fn orphan(value: p::VmOrphan) -> q::VmOrphan {
    q::VmOrphan {
        kind: match value.kind {
            p::VmOrphanKind::Process => q::VmOrphanKind::Process,
            p::VmOrphanKind::SessionDir => q::VmOrphanKind::SessionDir,
            p::VmOrphanKind::TempDir => q::VmOrphanKind::TempDir,
        },
        session_id: value.session_id.map(|id| id.0.into()),
        pid: value.pid.and_then(|v| u32::try_from(v.get()).ok()),
        path: value.path,
        bytes: value.bytes.map(num),
        reason: value.reason,
        cleaned: value.cleaned,
    }
}

/// Vé WebSocket v3 chỉ có URL; v3 giữ vé 30 giây.
pub fn ticket(url: String) -> q::StreamTicket {
    let now = u64::try_from(super::super::convert::now_ms()).unwrap_or(0);
    q::StreamTicket {
        url,
        expires_ms: SafeU64::new(now.saturating_add(30_000)),
    }
}

/// Chuyển lỗi v3 của thao tác máy ảo, giữ mã `unsupported` cho trường hợp chưa làm được.
pub fn not_session() -> windagent_api_v4::error::ApiError {
    error::unsupported(
        "vm_id",
        "Máy ảo này chưa hỗ trợ thao tác đó; hãy dùng máy ảo của một phiên.",
    )
}
