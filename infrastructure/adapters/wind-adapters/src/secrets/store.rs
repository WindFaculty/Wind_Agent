//! Secret store abstraction and the non-OS backends (G03-02 §17).

use crate::secrets::error::SecretError;
use crate::secrets::os_store::OsCredentialStore;
use crate::secrets::reference::{SecretRef, SecretScheme};
use crate::secrets::value::SecretValue;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Metadata about a stored secret. Never contains the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretMetadata {
    pub name: String,
    pub backend: String,
    pub present: bool,
}

/// Credential store contract. `resolve` is the only method that returns
/// plaintext, and the caller is expected to keep the value alive for the
/// shortest possible window.
pub trait SecretStore: Send + Sync {
    fn put(&self, name: &str, secret: &str) -> Result<(), SecretError>;
    fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError>;
    fn delete(&self, name: &str) -> Result<(), SecretError>;
    fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError>;
    /// Backend name used by diagnostics and `wind providers`.
    fn backend(&self) -> &'static str;
}

/// In-memory store for tests and deterministic scenarios. Does not survive
/// process restart by design.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: Mutex<BTreeMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_secret(name: &str, value: &str) -> Self {
        let store = Self::new();
        store
            .entries
            .lock()
            .expect("memory secret store poisoned")
            .insert(name.to_string(), value.to_string());
        store
    }
}

impl SecretStore for MemorySecretStore {
    fn put(&self, name: &str, secret: &str) -> Result<(), SecretError> {
        let reference = SecretRef::new(SecretScheme::Secret, name)?;
        self.entries
            .lock()
            .map_err(|_| SecretError::backend("memory store poisoned"))?
            .insert(reference.name().to_string(), secret.to_string());
        Ok(())
    }

    fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.scheme() != SecretScheme::Secret {
            return Err(SecretError::NotFound(reference.as_string()));
        }
        let value = self
            .entries
            .lock()
            .map_err(|_| SecretError::backend("memory store poisoned"))?
            .get(reference.name())
            .cloned()
            .ok_or_else(|| SecretError::NotFound(reference.as_string()))?;
        Ok(SecretValue::new(value))
    }

    fn delete(&self, name: &str) -> Result<(), SecretError> {
        self.entries
            .lock()
            .map_err(|_| SecretError::backend("memory store poisoned"))?
            .remove(name);
        Ok(())
    }

    fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
        let present = self
            .entries
            .lock()
            .map_err(|_| SecretError::backend("memory store poisoned"))?
            .contains_key(name);
        Ok(Some(SecretMetadata {
            name: name.to_string(),
            backend: self.backend().to_string(),
            present,
        }))
    }

    fn backend(&self) -> &'static str {
        "memory"
    }
}

/// Environment-backed store. Only `env://` references resolve here; the
/// environment is captured at construction so tests stay deterministic.
pub struct EnvSecretStore {
    env: BTreeMap<String, String>,
}

impl EnvSecretStore {
    pub fn from_process() -> Self {
        Self {
            env: std::env::vars().collect(),
        }
    }

    pub fn from_map(env: BTreeMap<String, String>) -> Self {
        Self { env }
    }

    /// Resolve a name from the captured environment, trying the exact name
    /// first and then an upper-snake-case variant.
    pub fn resolve_name(&self, name: &str) -> Option<SecretValue> {
        if let Some(value) = self.env.get(name) {
            if !value.is_empty() {
                return Some(SecretValue::new(value.clone()));
            }
        }
        let normalized: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .collect();
        self.env
            .get(&normalized)
            .filter(|value| !value.is_empty())
            .map(|value| SecretValue::new(value.clone()))
    }
}

impl SecretStore for EnvSecretStore {
    fn put(&self, _name: &str, _secret: &str) -> Result<(), SecretError> {
        Err(SecretError::Unsupported(
            "environment store is read-only".to_string(),
        ))
    }

    fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        match reference.scheme() {
            SecretScheme::Env => self
                .resolve_name(reference.name())
                .ok_or_else(|| SecretError::NotFound(reference.as_string())),
            SecretScheme::Secret => Err(SecretError::NotFound(reference.as_string())),
        }
    }

    fn delete(&self, _name: &str) -> Result<(), SecretError> {
        Err(SecretError::Unsupported(
            "environment store is read-only".to_string(),
        ))
    }

    fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
        Ok(Some(SecretMetadata {
            name: name.to_string(),
            backend: self.backend().to_string(),
            present: self.resolve_name(name).is_some(),
        }))
    }

    fn backend(&self) -> &'static str {
        "environment"
    }
}

/// Production store: `env://` references resolve from the captured environment;
/// every other reference (including bare names) resolves **only** from the OS
/// credential store.
///
/// P02 item 9: there is deliberately no name-based environment fallback. A
/// `secret://name` reference must never silently resolve from an ambient
/// variable, otherwise a durable OS-store guarantee (A02) would be
/// unverifiable. CI/smoke jobs name the environment explicitly with `env://`.
pub struct LayeredSecretStore {
    os: OsCredentialStore,
    env: EnvSecretStore,
}

impl LayeredSecretStore {
    pub fn new(os: OsCredentialStore, env: EnvSecretStore) -> Self {
        Self { os, env }
    }

    pub fn os_store(&self) -> &OsCredentialStore {
        &self.os
    }

    pub fn env_store(&self) -> &EnvSecretStore {
        &self.env
    }
}

impl SecretStore for LayeredSecretStore {
    fn put(&self, name: &str, secret: &str) -> Result<(), SecretError> {
        self.os.put(name, secret)
    }

    fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        match reference.scheme() {
            SecretScheme::Env => self.env.resolve(reference),
            SecretScheme::Secret => self.os.resolve(reference),
        }
    }

    fn delete(&self, name: &str) -> Result<(), SecretError> {
        self.os.delete(name)
    }

    fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
        self.os.metadata(name)
    }

    fn backend(&self) -> &'static str {
        "os+environment"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip() {
        let store = MemorySecretStore::new();
        store.put("openrouter", "sk-test-secret-123").unwrap();
        let reference = SecretRef::parse("secret://openrouter").unwrap();
        let value = store.resolve(&reference).unwrap();
        assert_eq!(value.expose(), "sk-test-secret-123");
        assert!(store
            .resolve(&SecretRef::parse("env://X").unwrap())
            .is_err());
        store.delete("openrouter").unwrap();
        assert!(store.resolve(&reference).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn secret_refs_never_fall_back_to_the_environment() {
        let mut env = BTreeMap::new();
        env.insert("P02_PROVIDER".to_string(), "ambient".to_string());
        let store = LayeredSecretStore::new(
            OsCredentialStore::new("P02TestNamespace"),
            EnvSecretStore::from_map(env),
        );
        // `env://` still resolves from the environment.
        let value = store
            .resolve(&SecretRef::parse("env://P02_PROVIDER").unwrap())
            .unwrap();
        assert_eq!(value.expose(), "ambient");
        // `secret://` and bare names must not silently resolve from env.
        for reference in ["secret://P02_PROVIDER", "P02_PROVIDER"] {
            match store.resolve(&SecretRef::parse(reference).unwrap()) {
                Err(SecretError::NotFound(_)) => {}
                other => panic!("{reference} must not resolve from env: {other:?}"),
            }
        }
    }

    #[test]
    fn env_store_resolves_only_env_refs() {
        let mut env = BTreeMap::new();
        env.insert(
            "OPENROUTER_API_KEY".to_string(),
            "sk-env-secret".to_string(),
        );
        let store = EnvSecretStore::from_map(env);
        let value = store
            .resolve(&SecretRef::parse("env://OPENROUTER_API_KEY").unwrap())
            .unwrap();
        assert_eq!(value.expose(), "sk-env-secret");
        // Normalized fallback: openrouter-api-key -> OPENROUTER_API_KEY.
        let normalized = store
            .resolve(&SecretRef::parse("env://openrouter-api-key").unwrap())
            .unwrap();
        assert_eq!(normalized.expose(), "sk-env-secret");
    }
}
