//! Sink for ephemeral `browser/update` notifications.

use windagent_desktop_api::BrowserUpdate;

/// Sink for ephemeral `browser/update` notifications (not persisted to event log).
pub trait BrowserUpdateSink: Send + Sync {
    fn send(&self, update: BrowserUpdate);
}

#[derive(Default)]
pub struct NoopBrowserUpdateSink;

impl BrowserUpdateSink for NoopBrowserUpdateSink {
    fn send(&self, _update: BrowserUpdate) {}
}
