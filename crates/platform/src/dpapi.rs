//! DPAPI protection used by the profile credential vault, with the profile
//! identifier as optional entropy (Dev and Production cannot decrypt each other).

#[cfg(windows)]
mod imp {
    use std::{ffi::c_void, ptr, slice};

    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    use crate::error::PlatformError;
    use windagent_protocol::Profile;
    use zeroize::Zeroizing;

    fn blob(data: &mut [u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_mut_ptr(),
        }
    }

    pub fn protect(profile: Profile, plaintext: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let mut input = Zeroizing::new(plaintext.to_vec());
        let mut entropy = Zeroizing::new(profile.app_identifier().as_bytes().to_vec());
        let input_blob = blob(&mut input);
        let entropy_blob = blob(&mut entropy);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: both input blobs point at live buffers; output is written by Windows.
        let ok = unsafe {
            CryptProtectData(
                &input_blob,
                ptr::null(),
                &entropy_blob,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CryptProtectData"));
        }
        // SAFETY: on success Windows allocated output.pbData with LocalAlloc.
        Ok(unsafe { take_local_blob(output) })
    }

    pub fn unprotect(profile: Profile, ciphertext: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let mut input = Zeroizing::new(ciphertext.to_vec());
        let mut entropy = Zeroizing::new(profile.app_identifier().as_bytes().to_vec());
        let input_blob = blob(&mut input);
        let entropy_blob = blob(&mut entropy);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: both input blobs point at live buffers; output is written by Windows.
        let ok = unsafe {
            CryptUnprotectData(
                &input_blob,
                ptr::null_mut(),
                &entropy_blob,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CryptUnprotectData"));
        }
        // SAFETY: on success Windows allocated output.pbData with LocalAlloc.
        Ok(unsafe { take_local_blob(output) })
    }

    /// Copy and clear an output blob allocated by crypt32, then free it.
    unsafe fn take_local_blob(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if output.pbData.is_null() || output.cbData == 0 {
            // SAFETY: null is accepted by LocalFree.
            unsafe { LocalFree(output.pbData.cast::<c_void>()) };
            return Vec::new();
        }
        // SAFETY: crypt32 guarantees pbData points at cbData bytes.
        let bytes = unsafe { slice::from_raw_parts(output.pbData, output.cbData as usize) };
        let copy = bytes.to_vec();
        // SAFETY: clear the secret before handing the memory back to the allocator.
        unsafe {
            ptr::write_bytes(output.pbData, 0, output.cbData as usize);
            LocalFree(output.pbData.cast::<c_void>());
        }
        copy
    }
}

#[cfg(not(windows))]
mod imp {
    use crate::error::PlatformError;
    use windagent_protocol::Profile;

    pub fn protect(_profile: Profile, plaintext: &[u8]) -> Result<Vec<u8>, PlatformError> {
        Ok(plaintext.to_vec())
    }

    pub fn unprotect(_profile: Profile, ciphertext: &[u8]) -> Result<Vec<u8>, PlatformError> {
        Ok(ciphertext.to_vec())
    }
}

pub use imp::{protect, unprotect};
