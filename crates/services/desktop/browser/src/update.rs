//! Sink for ephemeral `browser/update` notifications.

use windagent_desktop_api::BrowserUpdate;
pub use windagent_desktop_api::BrowserUpdateSink;

#[derive(Default)]
pub struct NoopBrowserUpdateSink;

impl BrowserUpdateSink for NoopBrowserUpdateSink {
    fn send(&self, _update: BrowserUpdate) {}
}
