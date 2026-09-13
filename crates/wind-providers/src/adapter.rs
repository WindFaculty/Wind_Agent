//! Provider adapter surface (P05).
//!
//! The port contract itself is owned by `wind-model`
//! ([`wind_model::ports::ProviderPort`]); adapters implement it. This module
//! re-exports the contract under its historical names so existing callers keep
//! compiling, and keeps the shared `malformed()` constructor.

use wind_model::domain::{ProviderError, ProviderErrorKind};

pub use wind_model::ports::provider_port::{
    AdapterRequest, ProviderPort as ProviderAdapter, SinkOutcome, StreamSink,
};
/// The canonical port name (plan P05). `ProviderAdapter` is the legacy alias.
pub use wind_model::ports::ProviderPort;

pub(crate) fn malformed(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::MalformedResponse, message)
}
