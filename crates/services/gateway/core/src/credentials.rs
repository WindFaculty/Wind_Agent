//! Credential lookup at call time (DES-G3-054).
//!
//! The production source reads Windows Credential Manager through
//! `windagent_platform::cred`. Tests and hosts can supply their own source so
//! no key ever has to live in a catalog file.

use std::collections::BTreeMap;
use std::sync::Mutex;

use windagent_types::Profile;
use windagent_types::ProviderId;
use zeroize::Zeroizing;

use crate::error::GatewayError;

pub trait CredentialSource: Send + Sync {
    /// Reads the key for a provider; `None` means the user has not set one.
    fn read(&self, provider: &ProviderId) -> Result<Option<Zeroizing<String>>, GatewayError>;
    fn exists(&self, provider: &ProviderId) -> bool;
}

#[derive(Debug, Clone, Copy)]
pub struct PlatformCredentials {
    profile: Profile,
}

impl PlatformCredentials {
    #[must_use]
    pub const fn new(profile: Profile) -> Self {
        Self { profile }
    }

    fn target(&self, provider: &ProviderId) -> String {
        windagent_platform::cred::target(self.profile, provider.as_str())
    }
}

impl CredentialSource for PlatformCredentials {
    fn read(&self, provider: &ProviderId) -> Result<Option<Zeroizing<String>>, GatewayError> {
        windagent_platform::cred::read(&self.target(provider)).map_err(|_| GatewayError::Auth)
    }

    fn exists(&self, provider: &ProviderId) -> bool {
        windagent_platform::cred::exists(&self.target(provider))
    }
}

/// Why an entered key was rejected (SEC-G4-013). The value itself is never
/// logged or echoed.
pub use windagent_gateway_api::{KeyError, normalise_key};

/// In-memory credential source for tests. Values are zeroized on drop.
#[derive(Default)]
pub struct MemoryCredentials {
    values: Mutex<BTreeMap<String, Zeroizing<String>>>,
}

impl MemoryCredentials {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, provider: &ProviderId, secret: &str) {
        let mut values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        values.insert(
            provider.as_str().to_string(),
            Zeroizing::new(secret.to_string()),
        );
    }

    pub fn remove(&self, provider: &ProviderId) {
        let mut values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        values.remove(provider.as_str());
    }
}

impl CredentialSource for MemoryCredentials {
    fn read(&self, provider: &ProviderId) -> Result<Option<Zeroizing<String>>, GatewayError> {
        let values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(values.get(provider.as_str()).cloned())
    }

    fn exists(&self, provider: &ProviderId) -> bool {
        let values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        values.contains_key(provider.as_str())
    }
}
