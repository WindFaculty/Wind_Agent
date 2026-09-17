//! Provider port: the contract every provider adapter implements (P05).
//!
//! This is the only provider-facing surface core knows. Adapters translate a
//! canonical [`AdapterRequest`] into a provider payload, emit canonical
//! [`ModelStreamEvent`]s and classify every failure as a
//! [`ProviderError`]. Adapters never persist or log credentials.

use crate::catalog::ProviderProtocol;
use crate::domain::cancel::CancelToken;
use crate::domain::credential::CredentialMaterial;
use crate::domain::error::ProviderError;
use crate::domain::message::{ChatMessage, ToolSchema};
use crate::domain::provider::ProviderInstanceId;
use crate::domain::request::{
    GenerationOptions, ProviderOptions, RequestTimeouts, StructuredOutputSpec,
};
use crate::domain::stream::ModelStreamEvent;

/// One physical attempt handed to an adapter. Credentials are *not* part of
/// this structure; they are passed as a borrow into `stream`.
#[derive(Debug, Clone)]
pub struct AdapterRequest {
    pub request_id: String,
    pub provider_instance_id: ProviderInstanceId,
    pub endpoint: Option<String>,
    pub protocol: ProviderProtocol,
    /// Catalog model id (persisted metadata).
    pub model_id: String,
    /// Provider-facing model id.
    pub provider_model_id: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSchema>,
    pub structured_output: Option<StructuredOutputSpec>,
    pub generation: GenerationOptions,
    pub provider_options: Option<ProviderOptions>,
    pub timeouts: RequestTimeouts,
    /// 1-based physical attempt number.
    pub attempt: u32,
}

/// Sink return value: `Stop` asks the adapter to end the stream early (the
/// caller committed/timed out); it is not an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkOutcome {
    Continue,
    Stop,
}

/// Receives canonical stream events. Implementations must be quick; the
/// gateway inserts a bounded channel between the adapter and the consumer.
pub trait StreamSink: Send {
    fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError>;
}

/// Provider adapter contract. Implementations must:
/// * never persist or log the credential,
/// * check `cancel` frequently and abort the transport on cancellation,
/// * classify every failure as a canonical [`ProviderError`].
pub trait ProviderPort: Send + Sync {
    fn provider_id(&self) -> &str;

    fn protocol(&self) -> ProviderProtocol;

    fn stream(
        &self,
        request: &AdapterRequest,
        credential: Option<&CredentialMaterial>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError>;
}
