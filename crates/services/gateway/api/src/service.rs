//! The gateway as other parts of the app see it.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_types::{ModelRef, ProviderId};

use crate::{
    AutoResolution, AutoResolveInput, BoxFuture, DecisionBackendRef, DecisionClient, GatewayError,
    ModelRequest, ModelStream,
};

/// What a domain may ask of the model gateway. Keys never cross it: every call
/// that needs one is made on the gateway's side.
pub trait ModelService: Send + Sync {
    /// Whether the person has stored a key for this provider.
    fn has_key(&self, provider: &ProviderId) -> bool;

    /// The most a model writes in one answer, if the catalog knows.
    fn max_output_tokens(&self, model: &ModelRef) -> Option<u64>;

    fn call(&self, request: ModelRequest, cancel: CancellationToken) -> ModelStream;

    /// Picks the model for a turn that asks for the automatic one.
    fn choose(
        &self,
        input: AutoResolveInput,
    ) -> BoxFuture<'_, Result<AutoResolution, GatewayError>>;

    /// A client for a small decision model named `backend:model`. The error is
    /// a sentence for people.
    fn decider(&self, spec: &str) -> Result<Arc<dyn DecisionClient>, String>;

    /// The client that drives the browser: the configured model, or a local one
    /// that is known to work. The error is a sentence for people.
    fn browser_decider<'a>(
        &'a self,
        configured: Option<&'a DecisionBackendRef>,
    ) -> BoxFuture<'a, Result<Arc<dyn DecisionClient>, String>>;

    /// Opens a Gemini Live conversation and waits until Gemini accepts `setup`.
    fn open_live(&self, setup: Value) -> BoxFuture<'_, Result<LiveSocket, LiveError>>;

    /// The words spoken in a WAV clip. The error is a sentence for people.
    fn transcribe(&self, model: String, wav: Vec<u8>) -> BoxFuture<'_, Result<String, String>>;
}

/// An open Gemini Live conversation, as JSON messages. Drop `out` to close it.
pub struct LiveSocket {
    /// Sending fails once the conversation is over.
    pub out: mpsc::Sender<Value>,
    /// Ends after [`LiveEvent::Closed`].
    pub events: mpsc::UnboundedReceiver<LiveEvent>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LiveEvent {
    Message(Value),
    /// The conversation is over; `reason` says why unless Gemini ended it
    /// normally.
    Closed {
        reason: Option<String>,
    },
}

/// Why a Gemini Live conversation did not open. Displays as a sentence for
/// people.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LiveError {
    InsecureUrl,
    /// No key, or one that cannot be used.
    Key(String),
    Timeout,
    /// The connection failed or Gemini refused the setup.
    Refused(String),
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InsecureUrl => {
                "URL máy chủ Gemini không an toàn (yêu cầu HTTPS/WSS hoặc localhost)."
            }
            Self::Timeout => "Quá thời gian kết nối tới Gemini Live.",
            Self::Key(message) | Self::Refused(message) => message,
        })
    }
}

impl std::error::Error for LiveError {}
