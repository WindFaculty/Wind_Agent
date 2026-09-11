//! OS credential store adapter (G03-02). Windows Credential Manager entries
//! are named `<prefix>/<secret name>` with generic persistence.

use crate::error::SecretError;
use crate::reference::{SecretRef, SecretScheme};
use crate::store::{SecretMetadata, SecretStore};
use crate::value::SecretValue;

/// Default namespace for WindAgent credentials.
pub const DEFAULT_PREFIX: &str = "WindAgent";

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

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

        fn target_wide(&self, name: &str) -> Vec<u16> {
            wide(&self.target(name))
        }

        fn read_blob(&self, name: &str) -> Result<Option<Vec<u8>>, SecretError> {
            let target = self.target_wide(name);
            let mut credential: *mut CREDENTIALW = ptr::null_mut();
            let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
            if ok == 0 {
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(SecretError::backend(format!(
                    "CredReadW failed with code {code}"
                )));
            }
            let blob = unsafe {
                let credential = &*credential;
                let blob = std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .to_vec();
                CredFree(credential as *const _ as *const core::ffi::c_void);
                blob
            };
            Ok(Some(blob))
        }
    }

    impl SecretStore for OsCredentialStore {
        fn put(&self, name: &str, secret: &str) -> Result<(), SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            let target = self.target_wide(reference.name());
            let mut blob = secret.as_bytes().to_vec();
            let credential: CREDENTIALW = unsafe {
                let mut credential: CREDENTIALW = std::mem::zeroed();
                credential.Type = CRED_TYPE_GENERIC;
                credential.TargetName = target.as_ptr() as *mut u16;
                credential.CredentialBlobSize = blob.len() as u32;
                credential.CredentialBlob = blob.as_mut_ptr();
                credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
                credential
            };
            let ok = unsafe { CredWriteW(&credential, 0) };
            let code = unsafe { GetLastError() };
            for byte in blob.iter_mut() {
                *byte = 0;
            }
            if ok == 0 {
                return Err(SecretError::backend(format!(
                    "CredWriteW failed with code {code}"
                )));
            }
            Ok(())
        }

        fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            if reference.scheme() != SecretScheme::Secret {
                return Err(SecretError::NotFound(reference.as_string()));
            }
            let Some(blob) = self.read_blob(reference.name())? else {
                return Err(SecretError::NotFound(reference.as_string()));
            };
            let value = String::from_utf8_lossy(&blob).to_string();
            Ok(SecretValue::new(value))
        }

        fn delete(&self, name: &str) -> Result<(), SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            let target = self.target_wide(reference.name());
            let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(());
                }
                return Err(SecretError::backend(format!(
                    "CredDeleteW failed with code {code}"
                )));
            }
            Ok(())
        }

        fn metadata(&self, name: &str) -> Result<Option<SecretMetadata>, SecretError> {
            let reference = SecretRef::new(SecretScheme::Secret, name)?;
            let present = self.read_blob(reference.name())?.is_some();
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

pub use platform::OsCredentialStore;
