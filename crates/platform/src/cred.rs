//! Windows Credential Manager access (generic credentials, UTF-8 blob,
//! `CRED_PERSIST_LOCAL_MACHINE`) and the CredUI key prompt.
//!
//! Targets are `WindAgentV2.Dev/<provider>` or `WindAgentV2.Prod/<provider>`
//! where `<provider>` matches `[a-z0-9._-]{1,64}`.

use windagent_protocol::Profile;

use crate::error::PlatformError;

/// Configured credential target for a provider in a profile.
pub fn target(profile: Profile, provider: &str) -> String {
    format!("{}/{provider}", profile.credential_namespace())
}

/// Result of the Win32 credential dialog. The secret itself is never returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome {
    Stored,
    Cancelled,
}

fn validate_target(target: &str) -> Result<(), PlatformError> {
    let valid = [Profile::Dev, Profile::Production]
        .into_iter()
        .any(|profile| {
            target
                .strip_prefix(profile.credential_namespace())
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(valid_provider)
        });
    if valid {
        Ok(())
    } else {
        Err(PlatformError::invalid_argument(
            "credential target",
            "expected WindAgentV2.Dev/<provider> or WindAgentV2.Prod/<provider> with [a-z0-9._-]{1,64}",
        ))
    }
}

fn valid_provider(provider: &str) -> bool {
    !provider.is_empty()
        && provider.len() <= 64
        && provider.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

#[cfg(windows)]
mod imp {
    use std::{ffi::c_void, io, ptr, slice};

    use windows_sys::Win32::{
        Foundation::{ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_FOUND, ERROR_SUCCESS},
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PACK_GENERIC_CREDENTIALS,
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CREDUI_INFOW,
            CREDUIWIN_GENERIC, CredDeleteW, CredFree, CredReadW,
            CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CredWriteW,
        },
        System::Com::CoTaskMemFree,
    };

    use super::{PromptOutcome, validate_target};
    use crate::error::PlatformError;

    const USER_NAME: &str = "windagent";
    const MAX_UNPACK_CHARS: u32 = 4096;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct CredentialGuard(*mut CREDENTIALW);

    impl CredentialGuard {
        fn get(&self) -> Option<&CREDENTIALW> {
            // SAFETY: non-null and owned by CredReadW until CredFree.
            (!self.0.is_null()).then(|| unsafe { &*self.0 })
        }
    }

    impl Drop for CredentialGuard {
        fn drop(&mut self) {
            if let Some(credential) = self.get()
                && !credential.CredentialBlob.is_null()
                && credential.CredentialBlobSize > 0
            {
                // Best effort: clear the blob before returning the memory to Windows.
                // SAFETY: CredentialBlob points at CredentialBlobSize bytes owned by this guard.
                unsafe {
                    ptr::write_bytes(
                        credential.CredentialBlob,
                        0,
                        credential.CredentialBlobSize as usize,
                    );
                }
            }
            if !self.0.is_null() {
                // SAFETY: pointer came from CredReadW and is freed exactly once here.
                unsafe { CredFree(self.0.cast()) };
            }
        }
    }

    fn read_raw(target: &str) -> Result<Option<CredentialGuard>, PlatformError> {
        let target = wide(target);
        let mut raw: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: target is a valid NUL-terminated UTF-16 string and raw is a valid out pointer.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut raw) };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(PlatformError::new(
                "CredReadW",
                Some(code),
                io::Error::from_raw_os_error(code as i32).to_string(),
            ));
        }
        Ok(Some(CredentialGuard(raw)))
    }

    pub fn write(target: &str, secret: &str) -> Result<(), PlatformError> {
        validate_target(target)?;
        if secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(PlatformError::invalid_argument(
                "CredWriteW",
                "secret exceeds the 2560 byte Credential Manager blob limit",
            ));
        }
        let mut blob = zeroize::Zeroizing::new(secret.as_bytes().to_vec());
        let mut target = wide(target);
        let mut user = wide(USER_NAME);
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..CREDENTIALW::default()
        };
        // SAFETY: every pointer in `credential` points at a live buffer for the duration of the call.
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CredWriteW"));
        }
        Ok(())
    }

    pub fn read(target: &str) -> Result<Option<zeroize::Zeroizing<String>>, PlatformError> {
        validate_target(target)?;
        let Some(guard) = read_raw(target)? else {
            return Ok(None);
        };
        let Some(credential) = guard.get() else {
            return Ok(None);
        };
        let size = credential.CredentialBlobSize as usize;
        if credential.CredentialBlob.is_null() || size == 0 {
            return Ok(Some(zeroize::Zeroizing::new(String::new())));
        }
        // SAFETY: CredReadW guarantees CredentialBlob points at CredentialBlobSize bytes.
        let bytes = zeroize::Zeroizing::new(
            unsafe { slice::from_raw_parts(credential.CredentialBlob, size) }.to_vec(),
        );
        let secret = std::str::from_utf8(bytes.as_slice()).map_err(|_| {
            PlatformError::invalid_argument("CredReadW", "credential blob is not valid UTF-8")
        })?;
        Ok(Some(zeroize::Zeroizing::new(secret.to_owned())))
    }

    pub fn delete(target: &str) -> Result<(), PlatformError> {
        validate_target(target)?;
        let target = wide(target);
        // SAFETY: target is a valid NUL-terminated UTF-16 string.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code != ERROR_NOT_FOUND {
                return Err(PlatformError::new(
                    "CredDeleteW",
                    Some(code),
                    io::Error::from_raw_os_error(code as i32).to_string(),
                ));
            }
        }
        Ok(())
    }

    pub fn exists(target: &str) -> bool {
        validate_target(target).is_ok() && matches!(read_raw(target), Ok(Some(_)))
    }

    struct AuthBuffer {
        ptr: *mut c_void,
        size: u32,
    }

    impl Drop for AuthBuffer {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: the buffer is owned by us and sized `size`.
                unsafe {
                    ptr::write_bytes(self.ptr.cast::<u8>(), 0, self.size as usize);
                    CoTaskMemFree(self.ptr);
                }
            }
        }
    }

    pub fn prompt(
        target: &str,
        provider_display_name: &str,
        parent_hwnd: isize,
    ) -> Result<PromptOutcome, PlatformError> {
        validate_target(target)?;
        let caption = wide(&format!(
            "WindAgent — Đặt khóa API cho {provider_display_name}"
        ));
        let message =
            wide("Dán khóa API vào ô mật khẩu. Khóa được lưu trong Windows Credential Manager.");
        let info = CREDUI_INFOW {
            cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
            hwndParent: parent_hwnd as *mut c_void,
            pszMessageText: message.as_ptr(),
            pszCaptionText: caption.as_ptr(),
            hbmBanner: ptr::null_mut(),
        };
        let mut auth_package: u32 = 0;
        let mut auth_buffer: *mut c_void = ptr::null_mut();
        let mut auth_size: u32 = 0;
        let mut save: windows_sys::core::BOOL = 0;
        // SAFETY: all pointers reference live locals; the returned buffer is freed by AuthBuffer.
        let result = unsafe {
            CredUIPromptForWindowsCredentialsW(
                &info,
                0,
                &mut auth_package,
                ptr::null(),
                0,
                &mut auth_buffer,
                &mut auth_size,
                &mut save,
                CREDUIWIN_GENERIC,
            )
        };
        if result == ERROR_CANCELLED {
            return Ok(PromptOutcome::Cancelled);
        }
        if result != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "CredUIPromptForWindowsCredentialsW",
                Some(result),
                io::Error::from_raw_os_error(result as i32).to_string(),
            ));
        }
        let auth_buffer = AuthBuffer {
            ptr: auth_buffer,
            size: auth_size,
        };

        let mut user_len: u32 = 0;
        let mut domain_len: u32 = 0;
        let mut password_len: u32 = 0;
        // SAFETY: null buffers ask Windows for the required sizes.
        let sized = unsafe {
            CredUnPackAuthenticationBufferW(
                CRED_PACK_GENERIC_CREDENTIALS,
                auth_buffer.ptr,
                auth_buffer.size,
                ptr::null_mut(),
                &mut user_len,
                ptr::null_mut(),
                &mut domain_len,
                ptr::null_mut(),
                &mut password_len,
            )
        };
        if sized == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER {
                return Err(PlatformError::new(
                    "CredUnPackAuthenticationBufferW",
                    Some(code),
                    io::Error::from_raw_os_error(code as i32).to_string(),
                ));
            }
        }
        if user_len > MAX_UNPACK_CHARS
            || domain_len > MAX_UNPACK_CHARS
            || password_len > MAX_UNPACK_CHARS
        {
            return Err(PlatformError::invalid_argument(
                "CredUnPackAuthenticationBufferW",
                "credential fields are unexpectedly large",
            ));
        }

        let mut user = zeroize::Zeroizing::new(vec![0u16; user_len as usize + 1]);
        let mut domain = zeroize::Zeroizing::new(vec![0u16; domain_len as usize + 1]);
        let mut password = zeroize::Zeroizing::new(vec![0u16; password_len as usize + 1]);
        let mut user_len = user.len() as u32;
        let mut domain_len = domain.len() as u32;
        let mut password_len = password.len() as u32;
        // SAFETY: every buffer is allocated with the corresponding capacity above.
        let unpacked = unsafe {
            CredUnPackAuthenticationBufferW(
                CRED_PACK_GENERIC_CREDENTIALS,
                auth_buffer.ptr,
                auth_buffer.size,
                user.as_mut_ptr(),
                &mut user_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                password.as_mut_ptr(),
                &mut password_len,
            )
        };
        if unpacked == 0 {
            return Err(PlatformError::from_last_error(
                "CredUnPackAuthenticationBufferW",
            ));
        }
        // The reported length may or may not include the terminating NUL; stop at the
        // first NUL either way so the stored key never carries a trailing `\0`.
        let reported = (password_len as usize).min(password.len());
        let end = password[..reported]
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(reported);
        let secret = String::from_utf16(&password[..end]).map_err(|_| {
            PlatformError::invalid_argument(
                "CredUnPackAuthenticationBufferW",
                "password is not valid UTF-16",
            )
        })?;
        let secret = zeroize::Zeroizing::new(secret);
        // Pasted keys often carry a trailing newline or spaces.
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::invalid_argument(
                "CredUIPromptForWindowsCredentialsW",
                "the API key field was empty",
            ));
        }
        write(target, trimmed)?;
        Ok(PromptOutcome::Stored)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{PromptOutcome, validate_target};
    use crate::error::PlatformError;

    pub fn write(target: &str, _secret: &str) -> Result<(), PlatformError> {
        validate_target(target)?;
        Err(PlatformError::unsupported("CredWriteW"))
    }

    pub fn read(target: &str) -> Result<Option<zeroize::Zeroizing<String>>, PlatformError> {
        validate_target(target)?;
        Err(PlatformError::unsupported("CredReadW"))
    }

    pub fn delete(target: &str) -> Result<(), PlatformError> {
        validate_target(target)?;
        Err(PlatformError::unsupported("CredDeleteW"))
    }

    pub fn exists(target: &str) -> bool {
        let _ = target;
        false
    }

    pub fn prompt(
        target: &str,
        _provider_display_name: &str,
        _parent_hwnd: isize,
    ) -> Result<PromptOutcome, PlatformError> {
        validate_target(target)?;
        Err(PlatformError::unsupported(
            "CredUIPromptForWindowsCredentialsW",
        ))
    }
}

pub use imp::{delete, exists, prompt, read, write};
