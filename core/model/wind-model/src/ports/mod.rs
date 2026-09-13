//! Ports owned by the model capability.
//!
//! * [`provider_port::ProviderPort`] — implemented by provider adapters
//!   (`wind-providers` and future `adapters/providers/*`);
//! * [`credential_port::CredentialResolver`] — implemented by the composition
//!   root over a concrete credential store.

pub mod credential_port;
pub mod provider_port;

pub use credential_port::CredentialResolver;
pub use provider_port::{AdapterRequest, ProviderPort, SinkOutcome, StreamSink};
