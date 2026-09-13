//! Windows Credential Manager primitives (P09).
//!
//! Generic credential blobs keyed by an opaque target name. Naming policy,
//! secret schemes and error taxonomy stay in the credential capability
//! adapter; this module only talks to the OS.

use thiserror::Error;

/// Credential store failure. The message is the original Win32 diagnosis so
/// adapters can surface it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct CredentialError(pub String);

#[cfg(windows)]
mod imp {
    use super::CredentialError;
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read(target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
        let target = wide(target);
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(CredentialError(format!(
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

    pub fn write(target: &str, secret: &[u8]) -> Result<(), CredentialError> {
        let target = wide(target);
        let mut blob = secret.to_vec();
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
            return Err(CredentialError(format!(
                "CredWriteW failed with code {code}"
            )));
        }
        Ok(())
    }

    pub fn delete(target: &str) -> Result<(), CredentialError> {
        let target = wide(target);
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(());
            }
            return Err(CredentialError(format!(
                "CredDeleteW failed with code {code}"
            )));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::CredentialError;

    const UNSUPPORTED: &str = "OS credential store is only implemented on Windows";

    pub fn read(_target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
        Err(CredentialError(UNSUPPORTED.to_string()))
    }

    pub fn write(_target: &str, _secret: &[u8]) -> Result<(), CredentialError> {
        Err(CredentialError(UNSUPPORTED.to_string()))
    }

    pub fn delete(_target: &str) -> Result<(), CredentialError> {
        Err(CredentialError(UNSUPPORTED.to_string()))
    }
}

pub use imp::{delete, read, write};
