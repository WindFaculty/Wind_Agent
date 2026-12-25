//! Host callbacks for the Gateway service.

use std::{path::PathBuf, sync::Arc};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{
    BoxFuture, BrowserSearchBackend, BrowserSearchError, DiagnosticEvent, GatewayEvent,
    GatewayHost, SearchEntry, SearchRequest,
};
use windagent_host_base::models::gateway::{Snapshot, accept_snapshot};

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
