//! Windows AppContainer mechanics for the managed process launcher (G04-06).
//!
//! This is an AppContainer with an explicitly granted filesystem surface and
//! no network capabilities. Capability is only advertised when the kernel
//! mechanism is available; every failure below fails closed — the process
//! launcher refuses to run instead of falling back to an unrestricted spawn.

use crate::error::PlatformError;
use crate::process::AppContainerPolicy;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HLOCAL,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW,
    DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
    TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath,
};
use windows_sys::Win32::Security::{
    FreeSid, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;

const PROFILE_PREFIX: &str = "WindAgent.Sandbox.";
const PROFILE_HASH_BYTES: usize = 16;

struct Identity {
    sid: PSID,
    created: bool,
}

impl Drop for Identity {
    fn drop(&mut self) {
        unsafe {
            if !self.sid.is_null() {
                FreeSid(self.sid);
            }
        }
    }
}

fn profile_name(canonical_root: &Path) -> String {
    let mut hasher = Sha256::new();
    for unit in canonical_root.as_os_str().encode_wide() {
        hasher.update(unit.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut name = String::with_capacity(PROFILE_PREFIX.len() + PROFILE_HASH_BYTES * 2);
    name.push_str(PROFILE_PREFIX);
    for byte in digest.iter().take(PROFILE_HASH_BYTES) {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Resolve the AppContainer identity for `name`, registering the profile only
/// when it does not exist yet.
///
/// Calling `CreateAppContainerProfile` for an already-registered profile is
/// not free: while one process re-registers it, concurrent `CreateProcessW`
/// launches in the same profile fail with `ERROR_FILE_NOT_FOUND` under load
/// (WA01/B01). The steady state therefore derives the SID and checks the
/// registration without creating anything.
fn ensure_identity(name: &str) -> Result<Identity, String> {
    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut sid: PSID = std::ptr::null_mut();
        let derived = DeriveAppContainerSidFromAppContainerName(name_w.as_ptr(), &mut sid);
        if derived < 0 || sid.is_null() {
            if !sid.is_null() {
                FreeSid(sid);
            }
            return Err(format!(
                "cannot derive the AppContainer SID for {name} (hr=0x{:08x})",
                derived as u32
            ));
        }
        match profile_registered(name, sid) {
            Ok(true) => {
                // Steady state: the profile exists; reuse it untouched.
                return Ok(Identity {
                    sid,
                    created: false,
                });
            }
            Ok(false) => {}
            Err(reason) => {
                FreeSid(sid);
                return Err(reason);
            }
        }

        // First run (or the profile was deleted): register it once.
        let mut created_sid: PSID = std::ptr::null_mut();
        let created = CreateAppContainerProfile(
            name_w.as_ptr(),
            name_w.as_ptr(),
            name_w.as_ptr(),
            std::ptr::null(),
            0,
            &mut created_sid,
        );
        if created >= 0 && !created_sid.is_null() {
            FreeSid(sid);
            return Ok(Identity {
                sid: created_sid,
                created: true,
            });
        }
        if created as u32 & 0xffff == ERROR_ALREADY_EXISTS {
            // Another process registered the profile concurrently; the
            // derived SID is the same identity.
            if !created_sid.is_null() {
                FreeSid(created_sid);
            }
            return Ok(Identity {
                sid,
                created: false,
            });
        }
        FreeSid(sid);
        if !created_sid.is_null() {
            FreeSid(created_sid);
        }
        Err(format!(
            "AppContainer profile {name} is unavailable (create hr=0x{:08x}, derive hr=0x{:08x})",
            created as u32, derived as u32
        ))
    }
}

/// Whether the AppContainer profile for `sid` is registered in the OS.
/// `GetAppContainerFolderPath` reports `ERROR_FILE_NOT_FOUND` for an
/// unregistered profile and never creates one.
fn profile_registered(name: &str, sid: PSID) -> Result<bool, String> {
    unsafe {
        let mut sid_string: windows_sys::core::PWSTR = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut sid_string) == 0 || sid_string.is_null() {
            return Err("cannot format the AppContainer SID".to_string());
        }
        let mut path: windows_sys::core::PWSTR = std::ptr::null_mut();
        let queried = GetAppContainerFolderPath(sid_string, &mut path);
        LocalFree(sid_string as HLOCAL);
        if !path.is_null() {
            CoTaskMemFree(path as *const core::ffi::c_void);
        }
        if queried >= 0 {
            return Ok(true);
        }
        if queried as u32 & 0xffff == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        Err(format!(
            "GetAppContainerFolderPath for {name} failed (hr=0x{:08x})",
            queried as u32
        ))
    }
}

/// Cheap, read-only registration check for startup diagnostics.
pub(crate) fn probe_registration() -> Result<bool, String> {
    let wide: Vec<u16> = PROFILE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut sid: PSID = std::ptr::null_mut();
        let derived = DeriveAppContainerSidFromAppContainerName(wide.as_ptr(), &mut sid);
        if derived < 0 || sid.is_null() {
            if !sid.is_null() {
                FreeSid(sid);
            }
            return Err(format!(
                "profile SID derivation failed (hr=0x{:08x})",
                derived as u32
            ));
        }
        let result = profile_registered(PROFILE_NAME, sid);
        FreeSid(sid);
        result
    }
}

/// Grant the AppContainer SID access to one directory tree. The ACE is
/// merged into the existing DACL (never replacing it) and inherited by
/// child objects.
pub(crate) fn grant_directory(
    sid: PSID,
    profile: &str,
    path: &Path,
    write: bool,
) -> Result<(), PlatformError> {
    static GRANTED: OnceLock<Mutex<BTreeMap<(String, std::path::PathBuf), bool>>> = OnceLock::new();
    let cache = GRANTED.get_or_init(|| Mutex::new(BTreeMap::new()));
    let key = (profile.to_string(), path.to_path_buf());
    {
        let guard = cache
            .lock()
            .map_err(|_| PlatformError::Invariant("sandbox ACL cache poisoned".to_string()))?;
        if let Some(previous) = guard.get(&key) {
            if *previous || !write {
                return Ok(());
            }
        }
    }
    grant_acl(sid, path, write)?;
    let mut guard = cache
        .lock()
        .map_err(|_| PlatformError::Invariant("sandbox ACL cache poisoned".to_string()))?;
    guard.insert(key, write);
    Ok(())
}

fn grant_acl(sid: PSID, path: &Path, write: bool) -> Result<(), PlatformError> {
    let mut permissions = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    if write {
        permissions |= FILE_GENERIC_WRITE;
    }
    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: permissions,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid as *mut u16,
        },
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut old_dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let read = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if read != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot read ACL of {} (win32 {read})",
                path.display()
            )));
        }
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let merged = SetEntriesInAclW(1, &explicit, old_dacl, &mut new_dacl);
        LocalFree(descriptor as HLOCAL);
        if merged != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot build ACL for {} (win32 {merged})",
                path.display()
            )));
        }
        let applied = SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_dacl,
            std::ptr::null_mut(),
        );
        LocalFree(new_dacl as HLOCAL);
        if applied != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot apply ACL to {} (win32 {applied})",
                path.display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn deny_directory(sid: PSID, path: &Path) -> Result<(), PlatformError> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut old_dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let read = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if read != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot read ACL of {} (win32 {read})",
                path.display()
            )));
        }
        let explicit = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE,
            grfAccessMode: DENY_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: sid as *mut u16,
            },
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let merged = SetEntriesInAclW(1, &explicit, old_dacl, &mut new_dacl);
        LocalFree(descriptor as HLOCAL);
        if merged != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot build deny ACL for {} (win32 {merged})",
                path.display()
            )));
        }
        let applied = SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_dacl,
            std::ptr::null_mut(),
        );
        LocalFree(new_dacl as HLOCAL);
        if applied != ERROR_SUCCESS {
            return Err(PlatformError::SandboxUnsupported(format!(
                "cannot apply deny ACL to {} (win32 {applied})",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Strip the Windows verbatim prefix (`\\?\`, `\\?\UNC\`) that
/// `std::fs::canonicalize` produces. `CreateProcessW` current directories
/// and AppContainer ACL APIs must receive plain paths.
pub fn plain_path(path: &Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        std::path::PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        std::path::PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub(crate) struct PreparedSandbox {
    temp: std::path::PathBuf,
    identity: Identity,
}

impl PreparedSandbox {
    pub(crate) fn temp(&self) -> &Path {
        &self.temp
    }

    pub(crate) fn into_attribute_list(self) -> Result<AttributeList, PlatformError> {
        AttributeList::create(self.identity)
    }
}

pub(crate) fn prepare(policy: &AppContainerPolicy) -> Result<PreparedSandbox, PlatformError> {
    let canonical_root = std::fs::canonicalize(&policy.workspace_root).map_err(|error| {
        PlatformError::SandboxUnsupported(format!(
            "cannot canonicalize sandbox workspace root {}: {error}",
            policy.workspace_root.display()
        ))
    })?;
    let root = plain_path(&canonical_root);
    if !root.is_dir() {
        return Err(PlatformError::SandboxUnsupported(format!(
            "sandbox workspace root is not a directory: {}",
            root.display()
        )));
    }
    let profile = profile_name(&canonical_root);
    let identity = ensure_identity(&profile).map_err(PlatformError::SandboxUnsupported)?;
    if identity.created {
        tracing::debug!(profile = %profile, "registered AppContainer profile");
    }
    grant_directory(identity.sid, &profile, &root, policy.workspace_write)?;
    for protected in [".windagent", "config", ".git"] {
        let path = root.join(protected);
        if path.exists() {
            deny_directory(identity.sid, &path)?;
        }
    }
    for extra in &policy.read_roots {
        let extra = plain_path(extra);
        if extra.is_dir() {
            grant_directory(identity.sid, &profile, &extra, false)?;
        }
    }
    let temp = root.join(".wind").join("tmp").join("sandbox");
    std::fs::create_dir_all(&temp)
        .map_err(|error| PlatformError::SandboxUnsupported(format!("sandbox temp: {error}")))?;
    grant_directory(identity.sid, &profile, &temp, true)?;
    Ok(PreparedSandbox { temp, identity })
}

/// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` list passed to
/// `CreateProcessW`. Owns the backing buffers until the process is
/// created.
pub(crate) struct AttributeList {
    _buffer: Vec<u8>,
    list: windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST,
    _capabilities: Box<windows_sys::Win32::Security::SECURITY_CAPABILITIES>,
    _identity: Identity,
}

unsafe impl Send for AttributeList {}
unsafe impl Sync for AttributeList {}

impl AttributeList {
    fn create(identity: Identity) -> Result<Self, PlatformError> {
        use windows_sys::Win32::System::Threading::{
            DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        };
        let sid = identity.sid;
        unsafe {
            let mut size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            if size == 0 {
                return Err(PlatformError::SandboxUnsupported(
                    "InitializeProcThreadAttributeList sizing failed".to_string(),
                ));
            }
            let mut buffer = vec![0u8; size];
            let list = buffer.as_mut_ptr() as *mut core::ffi::c_void;
            if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
                return Err(PlatformError::SandboxUnsupported(
                    "InitializeProcThreadAttributeList failed".to_string(),
                ));
            }
            let capabilities = Box::new(windows_sys::Win32::Security::SECURITY_CAPABILITIES {
                AppContainerSid: sid,
                Capabilities: std::ptr::null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            });
            let updated = UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                capabilities.as_ref() as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<windows_sys::Win32::Security::SECURITY_CAPABILITIES>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if updated == 0 {
                DeleteProcThreadAttributeList(list);
                return Err(PlatformError::SandboxUnsupported(
                    "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed".to_string(),
                ));
            }
            Ok(Self {
                _buffer: buffer,
                list,
                _capabilities: capabilities,
                _identity: identity,
            })
        }
    }

    pub(crate) fn as_ptr(
        &self,
    ) -> windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList(self.list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile;

    fn delete_profile(name: &str) {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            DeleteAppContainerProfile(wide.as_ptr());
        }
    }

    #[test]
    fn profile_names_are_deterministic_per_canonical_root() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_root = std::fs::canonicalize(first.path()).unwrap();
        let first_alias = std::fs::canonicalize(first.path().join(".")).unwrap();
        let second_root = std::fs::canonicalize(second.path()).unwrap();

        let first_name = profile_name(&first_root);
        assert_eq!(first_name, profile_name(&first_alias));
        assert_ne!(first_name, profile_name(&second_root));
    }

    /// The steady state must not re-register an existing profile: repeated
    /// `CreateAppContainerProfile` in the same profile breaks concurrent
    /// `CreateProcessW` launches (WA01/B01).
    #[test]
    fn existing_profile_is_reused_without_recreation() {
        let name = format!(
            "WindAgent.Sandbox.Test.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        );
        let first = ensure_identity(&name).expect("profile registration");
        assert!(
            first.created,
            "a missing profile must be registered on first use"
        );
        let registered = profile_registered(&name, first.sid).expect("registration probe");
        assert!(
            registered,
            "profile must be registered after ensure_identity"
        );

        // A second resolution must take the reuse path without recreating.
        let second = ensure_identity(&name).expect("profile reuse");
        assert!(
            !second.created,
            "an existing profile must be reused, never re-registered"
        );
        let reused = profile_registered(&name, second.sid).expect("registration probe");
        assert!(reused, "profile must still be registered");
        delete_profile(&name);
    }
}
