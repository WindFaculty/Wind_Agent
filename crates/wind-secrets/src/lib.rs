//! Credential boundary for the model gateway (G03-02).
//!
//! Configuration stores only a [`SecretRef`]; plaintext credentials live in an
//! OS credential store (Windows Credential Manager) or, for CI and smoke jobs,
//! an explicit environment variable. Resolved values are registered with the
//! observability redactor and never cross into agent context, events or logs.

pub mod error;
pub mod os_store;
pub mod reference;
pub mod store;
pub mod value;

pub use error::SecretError;
pub use os_store::OsCredentialStore;
pub use reference::{SecretRef, SecretScheme};
pub use store::{
    EnvSecretStore, LayeredSecretStore, MemorySecretStore, SecretMetadata, SecretStore,
};
pub use value::SecretValue;
