//! Windows Credential Manager access for API keys (generic credentials,
//! target `WindAgentV2.Dev/<provider>`, UTF-8 bytes in `CredentialBlob`).

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    pub const TARGET_PREFIX: &str = "WindAgentV2.Dev/";

    #[derive(Debug)]
    pub enum CredError {
        NotFound,
        InvalidBlob,
        Windows(u32),
    }

    impl std::fmt::Display for CredError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::NotFound => write!(f, "credential not found"),
                Self::InvalidBlob => write!(f, "credential blob is not valid UTF-8"),
                Self::Windows(code) => write!(f, "Credential Manager error {code}"),
            }
        }
    }

    impl std::error::Error for CredError {}

    pub fn target_name(provider: &str) -> String {
        format!("{TARGET_PREFIX}{provider}")
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn write_secret(provider: &str, secret: &str) -> Result<(), CredError> {
        let target = wide(&target_name(provider));
        let mut blob = secret.as_bytes().to_vec();
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_ptr() as *mut u16;
        credential.CredentialBlobSize = blob.len() as u32;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;

        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(CredError::Windows(unsafe { GetLastError() }));
        }
        Ok(())
    }

    pub fn read_secret(provider: &str) -> Result<String, CredError> {
        let target = wide(&target_name(provider));
        let mut credential: *mut CREDENTIALW = null_mut();
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(if code == ERROR_NOT_FOUND {
                CredError::NotFound
            } else {
                CredError::Windows(code)
            });
        }

        let result = unsafe {
            let credential = &*credential;
            if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
                Err(CredError::InvalidBlob)
            } else {
                let bytes = std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                );
                String::from_utf8(bytes.to_vec()).map_err(|_| CredError::InvalidBlob)
            }
        };
        unsafe { CredFree(credential as *const c_void) };
        result
    }

    pub fn delete_secret(provider: &str) -> Result<(), CredError> {
        let target = wide(&target_name(provider));
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_NOT_FOUND {
                return Err(CredError::Windows(code));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use imp::{CredError, TARGET_PREFIX, delete_secret, read_secret, target_name, write_secret};

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn e6_credential_round_trip() {
        let provider = "poc-test";
        assert_eq!(target_name(provider), "WindAgentV2.Dev/poc-test");

        let _ = delete_secret(provider); // clean up a stale entry, if any
        let secret = "poc-secret-\u{2713}-1234";
        write_secret(provider, secret).expect("write");
        assert_eq!(read_secret(provider).expect("read"), secret);
        delete_secret(provider).expect("delete");
        assert!(matches!(read_secret(provider), Err(CredError::NotFound)));
    }
}
