//! The services that can run in a process of their own.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::json;
use windagent_code::remote::HostSide;
use windagent_code::service::CodeCore;
use windagent_code_api::{CodeClient, CodeService, HostFilesHandler, LspSettings};
use windagent_host_base::base::Base;
use windagent_host_base::base::paths::HostPaths;
use windagent_host_sessions::code::{Code, CodeFiles};
use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
use windagent_service_process::{Service, ServiceConfig, Start};

/// Longer than a pause in the work on one project: building the graph again
/// takes a while.
const CODE_IDLE: Duration = Duration::from_secs(30 * 60);

/// Services download through the proxy of the host.
pub(super) fn proxies() -> ManagedEnv {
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

    pub(super) fn runs_inside(&self, name: &str) {
        self.base
            .log
            .log("service_inside_host", json!({ "service": name }));
    }
}
