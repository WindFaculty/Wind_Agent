//! The services that can run in a process of their own.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::json;
use windagent_code::remote::HostSide;
use windagent_code::service::CodeCore;
use windagent_code_api::{CodeClient, CodeService, HostFilesHandler, LspSettings};
use windagent_host_base::base::Base;
use windagent_host_base::base::paths::HostPaths;
use windagent_host_machines::vm::Vm;
use windagent_host_machines::vm::host::VmHostSide;
use windagent_host_sessions::code::{Code, CodeFiles};
use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
use windagent_service_process::{Service, ServiceConfig, Start};
use windagent_setting_api::HostSettings;
use windagent_vm::VmRoot;
use windagent_vm_api::{
    OwnMachinesClient, ScreensClient, SharedMachinesClient, TerminalsClient, VmHostHandler,
};
use windagent_vm_core::front::Front;
use windagent_vm_core::service::VmService;

/// Longer than a pause in the work on one project: building the graph again
/// takes a while.
const CODE_IDLE: Duration = Duration::from_secs(30 * 60);

/// Tests and the measuring scripts change these.
const VM_VARIABLES: &[&str] = &[
    "WINDAGENT_AGENT_VM_AUTOSCALE_COOLDOWN_MS",
    "WINDAGENT_AGENT_VM_AUTOSCALE_HIGH_SAMPLES",
    "WINDAGENT_AGENT_VM_AUTOSCALE_LOW_SAMPLES",
    "WINDAGENT_AGENT_VM_AUTOSCALE_MEM_LOW_SAMPLES",
    "WINDAGENT_AGENT_VM_AUTOSCALE_SAMPLE_MS",
    "WINDAGENT_CUA_DRIVER_TARBALL",
    "WINDAGENT_GUESTD_BIN",
    "WINDAGENT_GUEST_RUNTIME_BIN",
    "WINDAGENT_TEST_DISABLE_WHP",
    "WINDAGENT_VM_ADMISSION",
    "WINDAGENT_VM_SYNC_FASTPATH",
    "WINDAGENT_VM_SYNC_FULL_EVERY",
    "WINDAGENT_VM_SYNC_FULL_SECS",
];

/// Services download through the proxy of the host.
fn proxies() -> ManagedEnv {
    ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        .fold(ManagedEnv::new(), |env, (name, value)| {
            env.plain(name, value)
        })
}

/// Opens services and remembers those with a process.
pub(super) struct Services<'a> {
    pub paths: HostPaths,
    pub base: &'a Base,
    pub supervisor: &'a Arc<ProcessSupervisor>,
    pub processes: Vec<Arc<Service>>,
}

impl Services<'_> {
    pub(super) fn code(&mut self, files: Arc<CodeFiles>, settings: LspSettings) -> Arc<Code> {
        let lsp = Arc::new(RwLock::new(settings.clone()));
        let Some(program) = self.paths.service_program("code") else {
            self.runs_inside("code");
            let core = CodeCore::new(
                Arc::clone(&files) as _,
                Arc::clone(self.supervisor),
                settings,
            );
            return Code::new(core, files, lsp, None);
        };
        let current = Arc::clone(&lsp);
        let service = Service::new(
            ServiceConfig {
                name: "code",
                program,
                args: vec![
                    "--profile-root".into(),
                    self.base.profile_root.root().to_string_lossy().into_owned(),
                ],
                env: proxies(),
                start: Start::OnDemand { idle: CODE_IDLE },
            },
            Arc::clone(self.supervisor),
            Arc::new(HostFilesHandler(Arc::new(
                HostSide(Arc::clone(&files) as _),
            ))),
            move |peer| {
                let settings = current
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                Box::pin(async move { CodeClient(peer).lsp_configure(settings).await })
            },
        );
        let status = service.status();
        self.processes.push(Arc::clone(&service));
        Code::new(Arc::new(CodeClient(service)), files, lsp, Some(status))
    }

    /// With the service itself when it runs inside the host.
    pub(super) fn vm(
        &mut self,
        host: Arc<VmHostSide>,
        settings: &HostSettings,
    ) -> (Arc<Vm>, Option<Arc<VmService>>) {
        let folders = settings.vm.as_ref();
        let folder = |path: Option<&String>| path.map(PathBuf::from);
        let root = VmRoot::choose(
            folder(folders.and_then(|vm| vm.data_root.as_ref())),
            folder(folders.and_then(|vm| vm.runtime_root.as_ref())),
            self.base.profile_root.root(),
        );
        let Some(program) = self.paths.service_program("vm") else {
            self.runs_inside("vm");
            let core = VmService::open(root.clone(), settings.agent_vm.as_ref());
            let front = Front::new(Arc::new(core), Arc::clone(&host) as _);
            let core = Arc::clone(front.service());
            return (Vm::new(front, host, root), Some(core));
        };
        // Machines of another data folder belong to another process.
        let data = root.data_root.to_string_lossy();
        let id = windagent_text::sha256_hex(data.to_lowercase().as_bytes());
        let door = self.base.profile_root.cache_dir();
        let greeter = Arc::clone(&host);
        let service = Service::new(
            ServiceConfig {
                name: "vm",
                program,
                args: vec![
                    "--data-root".into(),
                    data.into_owned(),
                    "--runtime-root".into(),
                    root.runtime_root.to_string_lossy().into_owned(),
                ],
                env: proxies(),
                start: Start::Detached {
                    door: door.join(format!("vm-service-{}.json", &id[..16])),
                    inherit: VM_VARIABLES,
                },
            },
            Arc::clone(self.supervisor),
            Arc::new(VmHostHandler(Arc::clone(&host) as _)),
            move |peer| {
                let host = Arc::clone(&greeter);
                Box::pin(async move {
                    let own = OwnMachinesClient(Arc::clone(&peer) as _);
                    let shared = SharedMachinesClient(peer);
                    host.introduce(&own, &shared).await
                })
            },
        );
        self.processes.push(Arc::clone(&service));
        let vm = Vm::with(
            Arc::new(OwnMachinesClient(Arc::clone(&service) as _)),
            Arc::new(SharedMachinesClient(Arc::clone(&service) as _)),
            Arc::new(ScreensClient(Arc::clone(&service) as _)),
            Arc::new(TerminalsClient(Arc::clone(&service) as _)),
            host,
            root,
        );
        // Without a hypervisor it is started only when somebody asks.
        if vm.probe().reason().is_none() {
            service.keep_running();
        }
        (vm, None)
    }

    fn runs_inside(&self, name: &str) {
        self.base
            .log
            .log("service_inside_host", json!({ "service": name }));
    }
}
