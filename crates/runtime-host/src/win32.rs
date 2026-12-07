use std::sync::Arc;
use tokio::sync::watch;
use windagent_protocol::{ErrorCode, Profile};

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
        format!("{}/{provider}", profile.credential_namespace())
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
mod windows_impl {
    use super::CredentialStore;
    use std::{ffi::c_void, io, mem::size_of, ptr};
    use windagent_protocol::{ErrorCode, Profile};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_NOT_FOUND, GetLastError, HANDLE, LocalFree},
        Security::{
            Credentials::{
                CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
                CredReadW, CredWriteW,
            },
            Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
            },
        },
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
        },
    };

    pub struct JobObject {
        handle: HANDLE,
    }

    // SAFETY: Win32 Job Object handles are thread-safe kernel handles.
    unsafe impl Send for JobObject {}
    // SAFETY: Win32 Job Object handles can be shared across threads; Drop runs once.
    unsafe impl Sync for JobObject {}

    impl JobObject {
        pub fn new_kill_on_close() -> io::Result<Self> {
            // SAFETY: null security attributes and null name create a private anonymous job object.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self { handle };
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign_raw_handle(&self, process_handle: *mut c_void) -> io::Result<()> {
            let ok = unsafe { AssignProcessToJobObject(self.handle, process_handle as HANDLE) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn assign_pid(&self, pid: u32) -> io::Result<()> {
            let process_handle =
                unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if process_handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let assign_res = self.assign_raw_handle(process_handle);
            unsafe {
                CloseHandle(process_handle);
            }
            assign_res
        }

        pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
            let ok = unsafe { TerminateJobObject(self.handle, exit_code) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }

    pub struct WindowsCredentialManagerStore;

    impl WindowsCredentialManagerStore {
        fn target_name(profile: Profile, provider: &str) -> Vec<u16> {
            format!("{}/{provider}", profile.credential_namespace())
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        }

        fn user_name(profile: Profile) -> Vec<u16> {
            profile
                .app_identifier()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        }
    }

    impl CredentialStore for WindowsCredentialManagerStore {
        fn set_secret(
            &self,
            profile: Profile,
            provider: &str,
            secret: &str,
        ) -> Result<(), ErrorCode> {
            let mut target = Self::target_name(profile, provider);
            let mut user = Self::user_name(profile);
            let mut secret_bytes = secret.as_bytes().to_vec();
            let cred = CREDENTIALW {
                Flags: 0,
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Comment: ptr::null_mut(),
                LastWritten: unsafe { std::mem::zeroed() },
                CredentialBlobSize: secret_bytes.len() as u32,
                CredentialBlob: secret_bytes.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                AttributeCount: 0,
                Attributes: ptr::null_mut(),
                TargetAlias: ptr::null_mut(),
                UserName: user.as_mut_ptr(),
            };
            let ok = unsafe { CredWriteW(&raw const cred, 0) };
            secret_bytes.fill(0);
            if ok == 0 {
                Err(ErrorCode::BridgeUnavailable)
            } else {
                Ok(())
            }
        }

        fn get_secret(
            &self,
            profile: Profile,
            provider: &str,
        ) -> Result<Option<String>, ErrorCode> {
            let target = Self::target_name(profile, provider);
            let mut raw_cred: *mut CREDENTIALW = ptr::null_mut();
            let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut raw_cred) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(ErrorCode::BridgeUnavailable);
            }
            if raw_cred.is_null() {
                return Ok(None);
            }
            let result = unsafe {
                let cred = &*raw_cred;
                if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                    Ok(Some(String::new()))
                } else {
                    let slice = std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    );
                    String::from_utf8(slice.to_vec())
                        .map(Some)
                        .map_err(|_| ErrorCode::InvalidResponse)
                }
            };
            unsafe {
                CredFree(raw_cred.cast::<c_void>());
            }
            result
        }

        fn delete_secret(&self, profile: Profile, provider: &str) -> Result<(), ErrorCode> {
            let target = Self::target_name(profile, provider);
            let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_NOT_FOUND {
                    return Err(ErrorCode::BridgeUnavailable);
                }
            }
            Ok(())
        }
    }

    pub struct DpapiVault;

    impl DpapiVault {
        pub fn protect(profile: Profile, plaintext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
            let mut input_copy = plaintext.to_vec();
            let mut entropy_copy = profile.app_identifier().as_bytes().to_vec();
            let in_blob = CRYPT_INTEGER_BLOB {
                cbData: input_copy.len() as u32,
                pbData: input_copy.as_mut_ptr(),
            };
            let entropy_blob = CRYPT_INTEGER_BLOB {
                cbData: entropy_copy.len() as u32,
                pbData: entropy_copy.as_mut_ptr(),
            };
            let mut out_blob = CRYPT_INTEGER_BLOB::default();
            let ok = unsafe {
                CryptProtectData(
                    &raw const in_blob,
                    ptr::null(),
                    &raw const entropy_blob,
                    ptr::null_mut(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &raw mut out_blob,
                )
            };
            input_copy.fill(0);
            if ok == 0 {
                return Err(ErrorCode::BridgeUnavailable);
            }
            let encrypted = unsafe {
                let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
                let out = bytes.to_vec();
                LocalFree(out_blob.pbData.cast::<c_void>());
                out
            };
            Ok(encrypted)
        }

        pub fn unprotect(profile: Profile, ciphertext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
            let mut input_copy = ciphertext.to_vec();
            let mut entropy_copy = profile.app_identifier().as_bytes().to_vec();
            let in_blob = CRYPT_INTEGER_BLOB {
                cbData: input_copy.len() as u32,
                pbData: input_copy.as_mut_ptr(),
            };
            let entropy_blob = CRYPT_INTEGER_BLOB {
                cbData: entropy_copy.len() as u32,
                pbData: entropy_copy.as_mut_ptr(),
            };
            let mut out_blob = CRYPT_INTEGER_BLOB::default();
            let ok = unsafe {
                CryptUnprotectData(
                    &raw const in_blob,
                    ptr::null_mut(),
                    &raw const entropy_blob,
                    ptr::null_mut(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &raw mut out_blob,
                )
            };
            if ok == 0 {
                return Err(ErrorCode::PolicyDenied);
            }
            let decrypted = unsafe {
                let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
                let out = bytes.to_vec();
                LocalFree(out_blob.pbData.cast::<c_void>());
                out
            };
            Ok(decrypted)
        }
    }
}

#[cfg(windows)]
pub use windows_impl::{DpapiVault, JobObject, WindowsCredentialManagerStore};

#[cfg(not(windows))]
mod fallback_impl {
    use super::{CredentialStore, InMemoryCredentialStore};
    use std::{ffi::c_void, io};
    use windagent_protocol::{ErrorCode, Profile};

    pub struct JobObject;

    impl JobObject {
        pub fn new_kill_on_close() -> io::Result<Self> {
            Ok(Self)
        }
        pub fn assign_raw_handle(&self, _process_handle: *mut c_void) -> io::Result<()> {
            Ok(())
        }
        pub fn assign_pid(&self, _pid: u32) -> io::Result<()> {
            Ok(())
        }
        pub fn terminate(&self, _exit_code: u32) -> io::Result<()> {
            Ok(())
        }
    }

    pub type WindowsCredentialManagerStore = InMemoryCredentialStore;

    pub struct DpapiVault;

    impl DpapiVault {
        pub fn protect(_profile: Profile, plaintext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
            Ok(plaintext.to_vec())
        }
        pub fn unprotect(_profile: Profile, ciphertext: &[u8]) -> Result<Vec<u8>, ErrorCode> {
            Ok(ciphertext.to_vec())
        }
    }
}

#[cfg(not(windows))]
pub use fallback_impl::{DpapiVault, JobObject, WindowsCredentialManagerStore};
