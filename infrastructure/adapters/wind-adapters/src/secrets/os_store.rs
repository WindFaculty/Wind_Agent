//! OS credential store adapter (G03-02). Windows Credential Manager entries
//! are named `<prefix>/<secret name>` with generic persistence.
//!
//! P09: the Win32 mechanics moved to `wind_platform::os`; this adapter owns
//! the naming policy, scheme validation and error mapping only.

use crate::secrets::error::SecretError;
use crate::secrets::reference::{SecretRef, SecretScheme};
use crate::secrets::store::{SecretMetadata, SecretStore};
use crate::secrets::value::SecretValue;

/// Default namespace for WindAgent credentials.
pub const DEFAULT_PREFIX: &str = "WindAgent";

/// OS credential-store adapter, keyed by `<prefix>/<name>`.
#[derive(Debug, Clone)]
pub struct OsCredentialStore {
    prefix: String,
}

impl OsCredentialStore {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn with_default_prefix() -> Self {
        Self::new(DEFAULT_PREFIX)
    }

    pub fn target(&self, name: &str) -> String {
        format!("{}/{}", self.prefix, name)
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use wind_platform::os::windows::credentials;

    impl SecretStore for OsCredentialStore {
        fn put(&self, name: &str, secret: &str) -> Result<(), SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            credentials::write(&self.target(reference.name()), secret.as_bytes())
                .map_err(SecretError::backend)
        }

        fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            if reference.scheme() != SecretScheme::Secret {
                return Err(SecretError::NotFound(reference.as_string()));
            }
            let Some(blob) =
                credentials::read(&self.target(reference.name())).map_err(SecretError::backend)?
            else {
                return Err(SecretError::NotFound(reference.as_string()));
            };
            let value = String::from_utf8_lossy(&blob).to_string();
            Ok(SecretValue::new(value))
        }

        fn delete(&self, name: &str) -> Result<(), SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            credentials::delete(&self.target(reference.name())).map_err(SecretError::backend)
        }

        fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            let present = credentials::read(&self.target(reference.name()))
                .map_err(SecretError::backend)?
                .is_some();
            Ok(Some(SecretMetadata {
                name: name.to_string(),
                backend: self.backend().to_string(),
                present,
            }))
        }

        fn backend(&self) -> &'static str {
            "windows-credential-manager"
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    impl SecretStore for OsCredentialStore {
        fn put(&self, _name: &str, _secret: &str) -> Result<(), SecretError> {
            Err(SecretError::Unsupported(
                "OS credential store is only implemented on Windows".to_string(),
            ))
        }

        fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            Err(SecretError::Unsupported(reference.as_string()))
        }

        fn delete(&self, _name: &str) -> Result<(), SecretError> {
            Err(SecretError::Unsupported(
                "OS credential store is only implemented on Windows".to_string(),
            ))
        }

        fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
            Ok(Some(SecretMetadata {
                name: name.to_string(),
                backend: self.backend().to_string(),
                present: false,
            }))
        }

        fn backend(&self) -> &'static str {
            "unsupported-os-store"
        }
    }
}
