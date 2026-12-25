//! Chuyển kiểu giữa kiểu nội bộ của máy ảo và hợp đồng API v4.

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::SafeU64;

use super::super::convert::num;
use super::super::error;

pub fn state(value: windagent_vm_api::VmState) -> q::VmState {
    match value {
        windagent_vm_api::VmState::NotCreated => q::VmState::NotCreated,
        windagent_vm_api::VmState::Creating => q::VmState::Creating,
        windagent_vm_api::VmState::Running => q::VmState::Running,
        windagent_vm_api::VmState::Attaching => q::VmState::Attaching,
        windagent_vm_api::VmState::Stopped => q::VmState::Stopped,
        windagent_vm_api::VmState::Error => q::VmState::Error,
    }
}

pub fn network(value: windagent_vm_api::VmNetworkPreset) -> q::VmNetworkPreset {
    match value {
        windagent_vm_api::VmNetworkPreset::Default => q::VmNetworkPreset::Default,
        windagent_vm_api::VmNetworkPreset::ProxyOnly => q::VmNetworkPreset::ProxyOnly,
        windagent_vm_api::VmNetworkPreset::Offline => q::VmNetworkPreset::Offline,
    }
}

pub fn wide(value: u32) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::new(u64::from(value))
}

pub fn domain_network(value: q::VmNetworkPreset) -> windagent_vm_api::VmNetworkPreset {
    match value {
        q::VmNetworkPreset::Default => windagent_vm_api::VmNetworkPreset::Default,
        q::VmNetworkPreset::ProxyOnly => windagent_vm_api::VmNetworkPreset::ProxyOnly,
        q::VmNetworkPreset::Offline => windagent_vm_api::VmNetworkPreset::Offline,
    }
}

fn feature_name(value: windagent_vm_api::VmFeatureName) -> q::VmFeatureName {
    match value {
        windagent_vm_api::VmFeatureName::Guestd => q::VmFeatureName::Guestd,
        windagent_vm_api::VmFeatureName::ConcurrentExec => q::VmFeatureName::ConcurrentExec,
        windagent_vm_api::VmFeatureName::MemoryGrow => q::VmFeatureName::MemoryGrow,
        windagent_vm_api::VmFeatureName::MemoryShrink => q::VmFeatureName::MemoryShrink,
        windagent_vm_api::VmFeatureName::CpuHotplug => q::VmFeatureName::CpuHotplug,
        windagent_vm_api::VmFeatureName::Display => q::VmFeatureName::Display,
        windagent_vm_api::VmFeatureName::GuiTools => q::VmFeatureName::GuiTools,
        windagent_vm_api::VmFeatureName::Vsock => q::VmFeatureName::Vsock,
        windagent_vm_api::VmFeatureName::Root => q::VmFeatureName::Root,
    }
}

fn feature(value: windagent_vm_api::VmFeature) -> q::VmFeature {
    q::VmFeature {
        name: feature_name(value.name),
        supported: value.supported,
        active: value.active,
        limitation: value.limitation,
    }
}

pub fn template_from_gui(value: windagent_vm_api::VmGuiTemplateResult) -> q::VmTemplate {
    q::VmTemplate {
        state: match value.state {
            windagent_vm_api::VmGuiTemplateState::Missing => q::VmTemplateState::Missing,
            windagent_vm_api::VmGuiTemplateState::Building => q::VmTemplateState::Building,
            windagent_vm_api::VmGuiTemplateState::Ready => q::VmTemplateState::Ready,
            windagent_vm_api::VmGuiTemplateState::Failed => q::VmTemplateState::Failed,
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
    value: windagent_vm_api::VmStatusResult,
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

pub fn shared(value: windagent_vm_api::AgentVmStatusResult) -> q::SharedVmStatus {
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
            windagent_vm_api::AgentVmTemplateState::Missing => q::VmTemplateState::Missing,
            windagent_vm_api::AgentVmTemplateState::Building => q::VmTemplateState::Building,
            windagent_vm_api::AgentVmTemplateState::Ready => q::VmTemplateState::Ready,
            windagent_vm_api::AgentVmTemplateState::Failed => q::VmTemplateState::Failed,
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

pub fn resources(vm_id: &str, value: windagent_vm_api::VmResourcesResult) -> q::VmResources {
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

pub fn exec(_vm_id: &str, value: windagent_vm_api::VmExecInfo) -> q::VmExec {
    q::VmExec {
        exec_id: value.exec_id.into(),
        session_id: value.session_id.0.into(),
        tool_call_id: value.tool_call_id.map(|id| id.0.into()),
        command: value.command,
        cwd_guest: value.cwd_guest,
        started_ms: num(value.started_ms),
        state: match value.state {
            windagent_vm_api::VmExecState::Running => q::VmExecState::Running,
            windagent_vm_api::VmExecState::Exited => q::VmExecState::Exited,
        },
        stdin_open: value.stdin_open,
        exit_code: value.exit_code,
        detached: value.detached,
    }
}

pub fn process(value: windagent_vm_api::VmProcess) -> q::VmProcess {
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

pub fn sync_entry(value: windagent_vm_api::VmSyncEntry) -> q::VmSyncEntry {
    q::VmSyncEntry {
        at_ms: num(value.at_ms),
        direction: match value.direction {
            windagent_vm_api::VmSyncDirection::HostToVm => q::VmSyncDirection::HostToVm,
            windagent_vm_api::VmSyncDirection::VmToWork => q::VmSyncDirection::VmToWork,
            windagent_vm_api::VmSyncDirection::Import => q::VmSyncDirection::Import,
            windagent_vm_api::VmSyncDirection::Export => q::VmSyncDirection::Export,
            windagent_vm_api::VmSyncDirection::Resolve => q::VmSyncDirection::Resolve,
        },
        trigger: match value.trigger {
            windagent_vm_api::VmSyncTrigger::Exec => q::VmSyncTrigger::Exec,
            windagent_vm_api::VmSyncTrigger::TurnStart => q::VmSyncTrigger::TurnStart,
            windagent_vm_api::VmSyncTrigger::TurnEnd => q::VmSyncTrigger::TurnEnd,
            windagent_vm_api::VmSyncTrigger::User => q::VmSyncTrigger::User,
        },
        files_changed: u32::try_from(value.files_changed.get()).unwrap_or(u32::MAX),
        files_deleted: u32::try_from(value.files_deleted.get()).unwrap_or(u32::MAX),
        conflicts: value.conflicts,
        duration_ms: num(value.duration_ms),
        error: value.error,
    }
}

pub fn file_change(value: windagent_vm_api::VmFileChange) -> q::VmFileChange {
    q::VmFileChange {
        path: value.path,
        change: match value.change {
            windagent_vm_api::VmFileChangeKind::Added => q::VmFileChangeKind::Added,
            windagent_vm_api::VmFileChangeKind::Modified => q::VmFileChangeKind::Modified,
            windagent_vm_api::VmFileChangeKind::Deleted => q::VmFileChangeKind::Deleted,
        },
        conflict: value.conflict,
        guest_size: value.guest_size.map(num),
    }
}

pub fn orphan(value: windagent_vm_api::VmOrphan) -> q::VmOrphan {
    q::VmOrphan {
        kind: match value.kind {
            windagent_vm_api::VmOrphanKind::Process => q::VmOrphanKind::Process,
            windagent_vm_api::VmOrphanKind::SessionDir => q::VmOrphanKind::SessionDir,
            windagent_vm_api::VmOrphanKind::TempDir => q::VmOrphanKind::TempDir,
        },
        session_id: value.session_id.map(|id| id.0.into()),
        pid: value.pid.and_then(|v| u32::try_from(v.get()).ok()),
        path: value.path,
        bytes: value.bytes.map(num),
        reason: value.reason,
        cleaned: value.cleaned,
    }
}

/// Vé WebSocket nội bộ chỉ chứa URL và có hiệu lực 30 giây.
pub fn ticket(url: String) -> q::StreamTicket {
    let now = u64::try_from(super::super::convert::now_ms()).unwrap_or(0);
    q::StreamTicket {
        url,
        expires_ms: SafeU64::new(now.saturating_add(30_000)),
    }
}

/// Chuyển lỗi nội bộ của thao tác máy ảo, giữ mã `unsupported` cho trường hợp chưa làm được.
pub fn not_session() -> windagent_api_v4::error::ApiError {
    error::unsupported(
        "vm_id",
        "Máy ảo này chưa hỗ trợ thao tác đó; hãy dùng máy ảo của một phiên.",
    )
}
