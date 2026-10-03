//! Provider adapters (G03-04 scripted, G03-12 OpenRouter MVP).
//!
//! Adapters translate the canonical request into a provider payload, stream
//! canonical [`wind_model::domain::ModelStreamEvent`]s back and map every
//! failure into the canonical [`wind_model::domain::ProviderError`]. The port
//! contract itself is owned by `wind-model`. No adapter logs or stores
//! credentials.
//!
//! P05: the `ProviderAdapter` trait is now the compatibility alias of
//! [`wind_model::ports::ProviderPort`].

pub mod adapter;
pub mod health_store;
pub(crate) mod normalize;
pub mod openrouter;
pub(crate) mod openrouter_body;
pub(crate) mod openrouter_buffered;
pub(crate) mod openrouter_parse;
pub mod scripted;
pub(crate) mod scripted_scenarios;
pub mod sse;

pub use adapter::{AdapterRequest, ProviderAdapter, ProviderPort, SinkOutcome, StreamSink};
pub use health_store::{HealthStoreError, SqliteProviderHealthStore};
pub use openrouter::OpenRouterAdapter;
pub use scripted::ScriptedAdapter;
pub use scripted_scenarios::{ScriptedScenario, ScriptedStep};
pub use sse::{SseBuffer, SseEvent};
