//! The services that can run in a process of their own.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::json;
use windagent_code::remote::HostSide;
use windagent_code::service::CodeCore;
use windagent_code_api::{CodeClient, CodeService, HostFilesHandler, LspSettings};
use windagent_desktop_api::{
    Browser, BrowserClient, BrowserHost, BrowserUpdateSink, ControlClient, DesktopControl,
    DesktopHostHandler, RemoteBrowser, RemoteDesktop,
};
use windagent_desktop_control::LocalDesktop;
use windagent_host_base::base::Base;
use windagent_host_base::base::paths::HostPaths;
use windagent_host_sessions::code::{Code, CodeFiles};
use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
use windagent_service_process::{Service, ServiceConfig, Start};

/// Longer than a pause in the work on one project: building the graph again
/// takes a while.
const CODE_IDLE: Duration = Duration::from_secs(30 * 60);

/// A browser left unused is closed by its service; then the service rests.
const DESKTOP_IDLE: Duration = Duration::from_secs(10 * 60);

/// What Edge needs from the environment besides what every child gets.
fn system_folders() -> ManagedEnv {
    [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "ALLUSERSPROFILE",
        "PUBLIC",
        "SystemDrive",
        "HOMEDRIVE",
        "HOMEPATH",
        "USERNAME",
        "USERDOMAIN",
        "COMPUTERNAME",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
    ]
    .into_iter()
    .filter_map(|name| Some((name, std::env::var(name).ok()?)))
    .fold(proxies(), |env, (name, value)| env.plain(name, value))
}

/// The browser and the desktop, wherever they run.
pub(super) struct Desktop {
    pub browser: Arc<dyn Browser>,
    pub control: Arc<dyn DesktopControl>,
}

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

    pub(super) fn desktop(&mut self, updates: Arc<dyn BrowserUpdateSink>) -> Desktop {
        let profile =
            windagent_platform::fs::strip_verbatim(&self.base.profile_root.browser_profile_dir());
        let frames = windagent_browser::StoreFrameStore::new(self.base.objects.clone());
        let local: Arc<dyn DesktopControl> = Arc::new(LocalDesktop);
        let Some(program) = self.paths.service_program("desktop") else {
            self.runs_inside("desktop");
            let manager = windagent_browser::BrowserManager::new(
                windagent_browser::LaunchOptions::persistent(profile),
            );
            manager.set_sink(updates);
            manager.set_frame_store(frames);
            return Desktop {
                browser: manager.shared(),
                control: local,
            };
        };
        let host = BrowserHost::new(frames, updates);
        let started = Arc::clone(&host);
        let service = Service::new(
            ServiceConfig {
                name: "desktop",
                program,
                args: vec![
                    "--browser-profile".into(),
                    profile.to_string_lossy().into_owned(),
                ],
                env: system_folders(),
                start: Start::OnDemand { idle: DESKTOP_IDLE },
            },
            Arc::clone(self.supervisor),
            Arc::new(DesktopHostHandler(Arc::clone(&host) as _)),
            move |peer| {
                let host = Arc::clone(&started);
                Box::pin(async move {
                    host.watch_connection(async move { peer.drained().await })
                        .await;
                    Ok(())
                })
            },
        );
        let up = Arc::downgrade(&service);
        let browser = RemoteBrowser::new(
            BrowserClient(Arc::clone(&service) as _),
            move || up.upgrade().is_some_and(|service| service.is_running()),
            &host,
        );
        let control = RemoteDesktop::new(ControlClient(Arc::clone(&service) as _), local);
        self.processes.push(service);
        Desktop {
            browser,
            control: Arc::new(control),
        }
    }

    fn runs_inside(&self, name: &str) {
        self.base
            .log
            .log("service_inside_host", json!({ "service": name }));
    }
}
