use windagent_types::{CallId, Event, ProviderId};

/// Providers, models or their prices are not what they were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogChanged;

impl Event for CatalogChanged {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialChanged {
    pub provider_id: ProviderId,
    pub has_key: bool,
}

impl Event for CredentialChanged {}

/// A model call is in the call log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecorded {
    pub call_id: CallId,
    /// False for a failed attempt of a call that is still being retried.
    pub is_final: bool,
}

impl Event for UsageRecorded {}

/// Progress of a model that Ollama downloads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OllamaPull {
    pub model: String,
    pub completed: u64,
    pub total: u64,
    pub status: String,
}

impl Event for OllamaPull {}
