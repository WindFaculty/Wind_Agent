//! Provider adapters (G03-04 scripted, G03-12 OpenRouter MVP).
//!
//! Adapters translate the canonical request into a provider payload, stream
//! canonical [`ModelStreamEvent`]s back and map every failure into the
//! canonical [`ProviderError`]. No adapter logs or stores credentials.

pub mod adapter;
pub mod openrouter;
pub mod scripted;
pub mod sse;

pub use adapter::{AdapterRequest, ProviderAdapter, SinkOutcome, StreamSink};
pub use openrouter::OpenRouterAdapter;
pub use scripted::{ScriptedAdapter, ScriptedScenario, ScriptedStep};
pub use sse::{SseBuffer, SseEvent};
