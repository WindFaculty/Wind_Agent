//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    ops::Deref,
    sync::{Arc, RwLock},
};

use windagent_host_schedules::scheduler::Schedules;

/// Current recovery progress reported by `host/status`.
#[derive(Debug, Clone)]
pub struct RecoveryView {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

impl Default for RecoveryView {
    fn default() -> Self {
        Self {
            phase: "idle".to_string(),
            done: 0,
            total: 0,
        }
    }
}

/// The host side of one v3 connection.
pub struct HostState {
    pub layer: Arc<Schedules>,
    pub memory: Arc<windagent_memory::Memory>,
    /// PH21: Look around lock.
    pub maintenance: Arc<windagent_host_machines::maintenance::MaintenanceService>,
    pub recovery: RwLock<RecoveryView>,
    /// Trợ lý ảo Gemini 4 Live.
    pub assistant: Arc<windagent_assistant::Assistant>,
    /// The machine service, when it runs inside the host.
    pub(crate) vm_core: Option<Arc<windagent_vm_core::service::VmService>>,
    /// Services that run in a process of their own.
    pub services: Vec<Arc<windagent_service_process::Service>>,
}

// The target is the `Arc`, so a function that keeps the layer (`&Arc<Schedules>`)
// also takes a `&Arc<HostState>` as is.
impl Deref for HostState {
    type Target = Arc<Schedules>;

    fn deref(&self) -> &Arc<Schedules> {
        &self.layer
    }
}

impl HostState {
    /// For tests that look inside the machine service.
    #[doc(hidden)]
    pub fn vm_core(&self) -> &Arc<windagent_vm_core::service::VmService> {
        self.vm_core.as_ref().expect("runs inside this host")
    }

    pub fn recovery_view(&self) -> RecoveryView {
        self.recovery
            .read()
            .map(|view| view.clone())
            .unwrap_or_default()
    }

    /// True when the VM service runs in-process or its detached process is
    /// currently connected, so background tasks and shutdown do not spawn it.
    pub(crate) fn vm_service_live(&self) -> bool {
        any_vm_service_running(self.vm_core.is_some(), &self.services)
    }
}

fn any_vm_service_running(
    in_process: bool,
    services: &[Arc<windagent_service_process::Service>],
) -> bool {
    in_process
        || services
            .iter()
            .any(|service| service.status().borrow().name == "vm" && service.is_running())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use windagent_host_machines::vm::host::VmHostSide;
    use windagent_host_machines::vm::session::VmSessionManager;
    use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
    use windagent_service_process::{Service, ServiceConfig, Start};
    use windagent_vm_api::VmHostHandler;

    use super::*;

    #[test]
    fn stopped_vm_service_is_not_reported_live() {
        let supervisor = Arc::new(ProcessSupervisor::new());
        let host = VmHostSide::new(Arc::new(VmSessionManager::new()));
        let service = Service::new(
            ServiceConfig {
                name: "vm",
                program: PathBuf::from("windagent-vm-service.exe"),
                args: Vec::new(),
                env: ManagedEnv::new(),
                start: Start::OnDemand {
                    idle: Duration::from_secs(60),
                },
            },
            supervisor,
            Arc::new(VmHostHandler(host as _)),
            |_| Box::pin(async { Ok(()) }),
        );
        assert!(!any_vm_service_running(false, &[service]));
        assert!(any_vm_service_running(true, &[]));
    }
}
