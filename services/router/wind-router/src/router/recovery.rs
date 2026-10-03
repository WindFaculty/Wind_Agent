//! Transport recovery for explicitly enabled OpenRouter-compatible routes.

use wind_model::domain::{ModelRequest, ProviderOptions};

#[derive(Default)]
pub(super) struct TransportRecovery {
    next_stream: Option<bool>,
}

impl TransportRecovery {
    pub(super) fn prepare(&self, request: &mut ModelRequest) {
        let Some(stream) = self.next_stream else {
            return;
        };
        let options = request
            .provider_options
            .get_or_insert_with(|| ProviderOptions::new("openrouter"));
        if options.protocol == "openrouter" {
            options.values.insert("stream".into(), stream.into());
        }
    }

    // Called only after the runner established that a transient failure was
    // answered and uncommitted. Messages, model and generation stay identical.
    pub(super) fn advance(&mut self, request: &ModelRequest) {
        if request
            .provider_options
            .as_ref()
            .is_some_and(|options| options.protocol != "openrouter")
        {
            return;
        }
        let current = request
            .provider_options
            .as_ref()
            .and_then(|options| options.values.get("stream"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        self.next_stream = Some(!current);
    }
}
