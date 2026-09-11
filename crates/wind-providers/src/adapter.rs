//! Provider adapter contract shared by scripted and live providers.

use wind_contracts::dto::{ChatMessage, ToolSchema};
use wind_contracts::model::{
    GenerationOptions, ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderOptions,
    RequestTimeouts, StructuredOutputSpec,
};
use wind_model_catalog::ProviderProtocol;
use wind_secrets::SecretValue;

/// One physical attempt handed to an adapter. Credentials are *not* part of
/// this structure; they are passed as a borrow into `stream`.
#[derive(Debug, Clone)]
pub struct AdapterRequest {
    pub request_id: String,
    pub provider_instance_id: String,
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

/// Adapter contract. Implementations must:
/// * never persist or log the credential,
/// * check `cancel` frequently and abort the transport on cancellation,
/// * classify every failure as a canonical [`ProviderError`].
pub trait ProviderAdapter: Send + Sync {
    fn provider_id(&self) -> &str;

    fn protocol(&self) -> ProviderProtocol;

    fn stream(
        &self,
        request: &AdapterRequest,
        credential: Option<&SecretValue>,
        sink: &mut dyn StreamSink,
        cancel: &wind_contracts::model::CancelToken,
    ) -> Result<(), ProviderError>;
}

pub(crate) fn malformed(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::MalformedResponse, message)
}
