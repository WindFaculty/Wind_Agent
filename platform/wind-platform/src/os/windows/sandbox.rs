//! Windows AppContainer mechanics for the managed process launcher (G04-06).
//!
//! This is an AppContainer with an explicitly granted filesystem surface and
//! no network capabilities. Capability is only advertised when the kernel
//! mechanism is available; every failure below fails closed — the process
//! launcher refuses to run instead of falling back to an unrestricted spawn.

use crate::error::PlatformError;
use crate::process::AppContainerPolicy;
use std::collections::BTreeMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
    TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};

/// Stable profile name for this product. Reused across runs so the granted
/// ACLs stay attached to one identity.
const PROFILE_NAME: &str = "WindAgent.Sandbox";

struct Identity {
    sid: PSID,
}

// The SID is immutable for the lifetime of the process and only used as an
// opaque OS identifier; it is intentionally never freed.
unsafe impl Send for Identity {}
unsafe impl Sync for Identity {}

fn identity() -> Result<&'static Identity, PlatformError> {
    static IDENTITY: OnceLock<Result<Identity, String>> = OnceLock::new();
    IDENTITY
        .get_or_init(|| unsafe {
            let name: Vec<u16> = PROFILE_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut sid: PSID = std::ptr::null_mut();
            let created = CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            );
            if created >= 0 && !sid.is_null() {
                return Ok(Identity { sid });
            }
            // The profile may already exist (earlier run) or have been won
            // by a concurrent process. Deriving the SID covers both; a
            // genuine platform failure fails the derive as well.
            let derived = DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid);
            if derived >= 0 && !sid.is_null() {
                return Ok(Identity { sid });
            }
            Err(format!(
                "AppContainer profile {PROFILE_NAME} is unavailable (create hr=0x{:08x}, derive hr=0x{:08x})",
                created as u32, derived as u32
            ))
        })
        .as_ref()
        .map_err(|reason| PlatformError::SandboxUnsupported(reason.clone()))
}

/// Grant the AppContainer SID access to one directory tree. The ACE is
/// merged into the existing DACL (never replacing it) and inherited by
/// child objects.
pub(crate) fn grant_directory(path: &Path, write: bool) -> Result<(), PlatformError> {
    static GRANTED: OnceLock<Mutex<BTreeMap<std::path::PathBuf, bool>>> = OnceLock::new();
    let cache = GRANTED.get_or_init(|| Mutex::new(BTreeMap::new()));
    {
        let guard = cache
            .lock()
            .map_err(|_| PlatformError::Invariant("sandbox ACL cache poisoned".to_string()))?;
        if let Some(previous) = guard.get(path) {
            if *previous || !write {
                return Ok(());
            }
        }
    }
    let identity = identity()?;
    grant_acl(identity.sid, path, write)?;
    let mut guard = cache
        .lock()
        .map_err(|_| PlatformError::Invariant("sandbox ACL cache poisoned".to_string()))?;
    guard.insert(path.to_path_buf(), write);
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

/// Prepare the filesystem surface for one launch and return the temporary
/// directory the sandboxed process should use.
pub(crate) fn prepare(policy: &AppContainerPolicy) -> Result<std::path::PathBuf, PlatformError> {
    let root = plain_path(&policy.workspace_root);
    if !root.is_dir() {
        return Err(PlatformError::SandboxUnsupported(format!(
            "sandbox workspace root is not a directory: {}",
            root.display()
        )));
    }
    grant_directory(&root, policy.workspace_write)?;
    for extra in &policy.read_roots {
        let extra = plain_path(extra);
        if extra.is_dir() {
            grant_directory(&extra, false)?;
        }
    }
    let temp = root.join(".wind").join("tmp").join("sandbox");
    std::fs::create_dir_all(&temp)
        .map_err(|error| PlatformError::SandboxUnsupported(format!("sandbox temp: {error}")))?;
    grant_directory(&temp, true)?;
    Ok(temp)
}

pub(crate) fn sid() -> Result<PSID, PlatformError> {
    Ok(identity()?.sid)
}

/// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` list passed to
/// `CreateProcessW`. Owns the backing buffers until the process is
/// created.
pub(crate) struct AttributeList {
    _buffer: Vec<u8>,
    list: windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST,
    _capabilities: Box<windows_sys::Win32::Security::SECURITY_CAPABILITIES>,
}

unsafe impl Send for AttributeList {}
unsafe impl Sync for AttributeList {}

impl AttributeList {
    pub(crate) fn create(sid: PSID) -> Result<Self, PlatformError> {
        use windows_sys::Win32::System::Threading::{
            DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        };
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
