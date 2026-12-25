//! G2-era credential and cancellation API kept stable for the host. Every
//! Win32 call now lives in `windagent-platform`.

use std::sync::Arc;
use tokio::sync::watch;
use windagent_protocol::ErrorCode;
use windagent_types::Profile;

#[derive(Clone)]
pub struct CancellationToken {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

pub trait CredentialStore: Send + Sync {
    fn set_secret(&self, profile: Profile, provider: &str, secret: &str) -> Result<(), ErrorCode>;
    fn get_secret(&self, profile: Profile, provider: &str) -> Result<Option<String>, ErrorCode>;
    fn delete_secret(&self, profile: Profile, provider: &str) -> Result<(), ErrorCode>;
}

#[derive(Default)]
pub struct InMemoryCredentialStore {
    entries: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl InMemoryCredentialStore {
    fn key(profile: Profile, provider: &str) -> String {
        windagent_platform::cred::target(profile, provider)
    }
}

impl CredentialStore for InMemoryCredentialStore {
    fn set_secret(&self, profile: Profile, provider: &str, secret: &str) -> Result<(), ErrorCode> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        guard.insert(Self::key(profile, provider), secret.to_string());
        Ok(())
    }

    fn get_secret(&self, profile: Profile, provider: &str) -> Result<Option<String>, ErrorCode> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        Ok(guard.get(&Self::key(profile, provider)).cloned())
    }

    fn delete_secret(&self, profile: Profile, provider: &str) -> Result<(), ErrorCode> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        guard.remove(&Self::key(profile, provider));
        Ok(())
    }
}

#[cfg(windows)]
pub struct WindowsCredentialManagerStore;

#[cfg(not(windows))]
pub type WindowsCredentialManagerStore = InMemoryCredentialStore;

#[cfg(windows)]
impl CredentialStore for WindowsCredentialManagerStore {
    fn set_secret(&self, profile: Profile, provider: &str, secret: &str) -> Result<(), ErrorCode> {
        let target = windagent_platform::cred::target(profile, provider);
        windagent_platform::cred::write(&target, secret).map_err(|_| ErrorCode::BridgeUnavailable)
    }

    fn get_secret(&self, profile: Profile, provider: &str) -> Result<Option<String>, ErrorCode> {
        let target = windagent_platform::cred::target(profile, provider);
        match windagent_platform::cred::read(&target) {
            Ok(secret) => Ok(secret.map(|secret| secret.to_string())),
            Err(_) => Err(ErrorCode::BridgeUnavailable),
        }
    }

    fn delete_secret(&self, profile: Profile, provider: &str) -> Result<(), ErrorCode> {
        let target = windagent_platform::cred::target(profile, provider);
        windagent_platform::cred::delete(&target).map_err(|_| ErrorCode::BridgeUnavailable)
    }
}

pub struct DpapiVault;

impl DpapiVault {
    pub fn protect(profile: Profile, plaintext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        windagent_platform::dpapi::protect(profile, plaintext)
            .map_err(|_| ErrorCode::BridgeUnavailable)
    }

    pub fn unprotect(profile: Profile, ciphertext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        windagent_platform::dpapi::unprotect(profile, ciphertext)
            .map_err(|_| ErrorCode::PolicyDenied)
    }
}
