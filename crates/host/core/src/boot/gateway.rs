//! Host callbacks for the Gateway service.

use std::{path::PathBuf, sync::Arc};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_gateway::local::{GatewayCore, GatewayOptions};
use windagent_gateway_api::{
    BoxFuture, BrowserSearchBackend, BrowserSearchError, DiagnosticEvent, GatewayClient,
    GatewayEvent, GatewayHost, GatewayHostHandler, GatewaySettings, SearchEntry, SearchRequest,
};
use windagent_host_base::models::gateway::{
    GatewayPort, GatewayReplay, Snapshot, accept_snapshot, install_snapshot,
};
use windagent_service_process::{Service, ServiceConfig, Start};
use windagent_types::Profile;

use super::services::{Services, proxies};

impl Services<'_> {
    pub(super) fn gateway(
        &mut self,
        callbacks: Arc<GatewayCallbacks>,
        settings: GatewaySettings,
        test_credentials: bool,
    ) -> std::io::Result<Arc<GatewayPort>> {
        let snapshot = Arc::clone(&callbacks.snapshot);
        let replay = Arc::new(GatewayReplay::new(settings));
        let Some(program) = self.paths.service_program("gateway") else {
            self.runs_inside("gateway");
            let core = GatewayCore::open(
                &self.base.profile_root,
                self.base.profile,
                &replay.settings(),
                callbacks,
                test_credentials,
            )?;
            install_snapshot(&snapshot, core.current_snapshot());
            return Ok(Arc::new(GatewayPort::new(core, snapshot, replay)));
        };
        let profile = match self.base.profile {
            Profile::Dev => "dev",
            Profile::Production => "production",
        };
        let mut args = vec![
            "--profile-root".into(),
            self.base.profile_root.root().to_string_lossy().into_owned(),
            "--profile".into(),
            profile.into(),
        ];
        if test_credentials {
            args.push("--test-credentials".into());
        }
        let options = GatewayOptions::from_env();
        args.push("--options".into());
        args.push(serde_json::to_string(&options)?);
        let reconnect = Arc::clone(&replay);
        let cache = Arc::clone(&snapshot);
        let log = Arc::clone(&self.base.log);
        let service = Service::new(
            ServiceConfig {
                name: "gateway",
                program,
                args,
                env: proxies(),
                start: Start::Always,
            },
            Arc::clone(self.supervisor),
            Arc::new(GatewayHostHandler(callbacks)),
            move |peer| {
                let reconnect = Arc::clone(&reconnect);
                let cache = Arc::clone(&cache);
                let log = Arc::clone(&log);
                Box::pin(async move {
                    let errors = reconnect
                        .introduce(Arc::new(GatewayClient(peer)), &cache)
                        .await
                        .map_err(|error| error.message.into_string())?;
                    for error in errors {
                        log.log(
                            "gateway_loopback_restore_failed",
                            serde_json::json!({ "error": error.message }),
                        );
                    }
                    Ok(())
                })
            },
        );
        self.processes.push(Arc::clone(&service));
        Ok(Arc::new(GatewayPort::new(
            Arc::new(GatewayClient(service)),
            snapshot,
            replay,
        )))
    }
}

pub(super) struct GatewayCallbacks {
    pub snapshot: Snapshot,
    pub browser: Arc<dyn BrowserSearchBackend>,
    pub shutdown: CancellationToken,
    pub events: mpsc::UnboundedSender<GatewayEvent>,
    diagnostics: HostDiagnosticEventSink,
}

impl GatewayCallbacks {
    pub(super) fn new(
        snapshot: Snapshot,
        browser: Arc<dyn BrowserSearchBackend>,
        shutdown: CancellationToken,
        events: mpsc::UnboundedSender<GatewayEvent>,
        path: PathBuf,
    ) -> Self {
        Self {
            snapshot,
            browser,
            shutdown,
            events,
            diagnostics: HostDiagnosticEventSink::new(path),
        }
    }
}

impl GatewayHost for GatewayCallbacks {
    fn browser_search(
        &self,
        request: SearchRequest,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<SearchEntry>, BrowserSearchError>> {
        Box::pin(async move { self.browser.search(&request, limit, &self.shutdown).await })
    }

    fn open_codex_login(&self, url: String) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { windagent_extension::mcp::oauth::default_url_opener()(&url) })
    }

    fn event(&self, event: GatewayEvent) {
        match event {
            GatewayEvent::Snapshot(snapshot) => accept_snapshot(&self.snapshot, *snapshot),
            GatewayEvent::Diagnostic(event) => self.diagnostics.on_event(&event),
            GatewayEvent::Secret(print) => windagent_redaction::register_print(print),
            event => {
                let _ = self.events.send(event);
            }
        }
    }
}

/// Ghi sự kiện chẩn đoán gateway (`gw.*`) dạng JSONL có cấu trúc vào thư mục
/// logs của profile; xoay tệp khi vượt 2 MiB để tránh phình ổ đĩa.
struct HostDiagnosticEventSink {
    path: PathBuf,
    write_lock: std::sync::Mutex<()>,
}

impl HostDiagnosticEventSink {
    const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

    fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_lock: std::sync::Mutex::new(()),
        }
    }
}

impl HostDiagnosticEventSink {
    fn on_event(&self, event: &DiagnosticEvent) {
        let Ok(mut line) = serde_json::to_string(event) else {
            return;
        };
        line.push('\n');
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(meta) = std::fs::metadata(&self.path)
            && meta.len() >= Self::MAX_LOG_BYTES
        {
            let rotated = self.path.with_extension("jsonl.1");
            let _ = std::fs::rename(&self.path, rotated);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
    }
}
