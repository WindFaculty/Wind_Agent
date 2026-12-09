//! Credential storage abstraction for MCP env vars, HTTP headers, OAuth tokens
//! and PAT fallbacks (SEC-G5-002, SEC-G5-006, DES-G5-108).
//!
//! Production uses Windows Credential Manager (`crates/platform/src/cred.rs`);
//! tests inject [`MemoryMcpCredentialStore`] and never touch the OS vault.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use windagent_protocol::redaction::register_secret;

use crate::supervisor::{EnvCredentialResolver, SupervisorError};

/// Secret storage trait for MCP credentials (OAuth tokens, PATs, env/header refs).
pub trait McpCredentialStore: Send + Sync {
    fn read(&self, target: &str) -> Result<Option<String>, String>;
    fn write(&self, target: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, target: &str) -> Result<(), String>;
    fn exists(&self, target: &str) -> bool {
        matches!(self.read(target), Ok(Some(_)))
    }
}

/// Production store backed by Windows Credential Manager.
#[derive(Debug, Default)]
pub struct PlatformMcpCredentialStore;

impl McpCredentialStore for PlatformMcpCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>, String> {
        let value = windagent_platform::cred::read(target)
            .map_err(|error| error.to_string())?
            .map(|secret| secret.as_str().to_owned());
        if let Some(secret) = &value {
            register_secret(secret);
        }
        Ok(value)
    }

    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        register_secret(secret);
        windagent_platform::cred::write(target, secret).map_err(|error| error.to_string())
    }

    fn delete(&self, target: &str) -> Result<(), String> {
        windagent_platform::cred::delete(target).map_err(|error| error.to_string())
    }

    fn exists(&self, target: &str) -> bool {
        windagent_platform::cred::exists(target)
    }
}

/// In-memory credential store for tests and `WINDAGENT_TEST_CREDENTIALS=memory`.
#[derive(Debug, Default)]
pub struct MemoryMcpCredentialStore {
    entries: Mutex<HashMap<String, String>>,
}

impl MemoryMcpCredentialStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl McpCredentialStore for MemoryMcpCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>, String> {
        let value = self
            .entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .get(target)
            .cloned();
        if let Some(secret) = &value {
            register_secret(secret);
        }
        Ok(value)
    }

    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        register_secret(secret);
        self.entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .insert(target.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<(), String> {
        self.entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .remove(target);
        Ok(())
    }

    fn exists(&self, target: &str) -> bool {
        self.entries
            .lock()
            .map(|entries| entries.contains_key(target))
            .unwrap_or(false)
    }
}

/// Bridges an [`McpCredentialStore`] into F2's [`EnvCredentialResolver`] so
/// supervised stdio MCP servers read declared env credentials from the same
/// store (production Credential Manager or mock store in tests).
pub struct SupervisorCredentialAdapter {
    store: Arc<dyn McpCredentialStore>,
}

impl SupervisorCredentialAdapter {
    #[must_use]
    pub fn new(store: Arc<dyn McpCredentialStore>) -> Self {
        Self { store }
    }
}

impl EnvCredentialResolver for SupervisorCredentialAdapter {
    fn read_secret(&self, target: &str) -> Result<Option<String>, SupervisorError> {
        self.store
            .read(target)
            .map_err(SupervisorError::CredentialRead)
    }
}
