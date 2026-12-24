//! Restricted-token sandbox and its ACL grant lifecycle (DES-G4-070..072).
//!
//! Grants are persistent: each workspace root and the profile sandbox keep a
//! stable capability SID in `<profile>/sandbox/workspaces.json`. The ACE is
//! applied on the first restricted run and reused afterwards; later runs only
//! verify that it is still on the root DACL. Every entry is journalled before
//! its ACE is applied, so a crash between the two heals on the next run. Only
//! ACEs for our own SIDs are ever removed.
//!
//! The older per-run journal (`grants.jsonl`) is still swept at startup so a
//! crash left behind by the previous implementation is cleaned up.

#[cfg(windows)]
mod imp {
    use std::{
        collections::{HashMap, hash_map::RandomState},
        ffi::{OsStr, OsString, c_void},
        fs,
        hash::{BuildHasher, Hash, Hasher},
        io,
        mem::size_of,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        ptr,
        sync::atomic::{AtomicU64, Ordering},
        sync::{Arc, Mutex, MutexGuard, OnceLock},
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    use serde::{Deserialize, Serialize};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LUID, LocalFree},
        Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSidToSidW,
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, REVOKE_ACCESS,
            SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
        Security::{
            ACL, AdjustTokenPrivileges, CONTAINER_INHERIT_ACE, CreateRestrictedToken,
            CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
            GetTokenInformation, IsValidSid, LUA_TOKEN, LookupPrivilegeValueW, OBJECT_INHERIT_ACE,
            PSID, SE_PRIVILEGE_ENABLED, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES,
            TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_DEFAULT_DACL, TOKEN_GROUPS,
            TOKEN_PRIVILEGES, TokenDefaultDacl, TokenLogonSid, WRITE_RESTRICTED, WinWorldSid,
        },
        Storage::FileSystem::FILE_ALL_ACCESS,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    use crate::{
        error::PlatformError,
        job::{self, ChildPipes, CommandSpec, Job},
    };

    /// DES-G4-070: 2 GiB per process, 64 active processes.
    pub const PROCESS_MEMORY_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    pub const ACTIVE_PROCESS_LIMIT: u32 = 64;

    /// One ACE left by the previous per-run grant implementation.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct JournalEntry {
        sid: String,
        path: String,
        created_ms: u64,
    }

    /// Persistent state in `<profile>/sandbox/workspaces.json`.
    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    struct WorkspacesJournal {
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        workspaces: Vec<WorkspaceGrantEntry>,
        #[serde(default)]
        revoked: Vec<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct WorkspaceGrantEntry {
        /// Canonical, case-folded workspace root.
        path: String,
        sid: String,
        /// 0 means the entry was journalled but its ACE may not be applied yet.
        granted_ms: u64,
    }

    /// Serialises every read-modify-write of the journal files.
    fn state_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Serialises grant work per workspace path, so concurrent runs never
    /// apply the same ACE twice.
    fn path_lock(key: &str) -> Arc<Mutex<()>> {
        static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
        let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut locks = locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(locks.entry(key.to_string()).or_default())
    }

    fn sandbox_root(profile: &Path) -> PathBuf {
        profile.join("sandbox")
    }

    fn journal_path(profile: &Path) -> PathBuf {
        sandbox_root(profile).join("grants.jsonl")
    }

    fn workspaces_path(profile: &Path) -> PathBuf {
        sandbox_root(profile).join("workspaces.json")
    }

    fn unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    fn read_journal(profile: &Path) -> Result<Vec<JournalEntry>, PlatformError> {
        let path = journal_path(profile);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(PlatformError::new(
                    "read sandbox grant journal",
                    None,
                    error.to_string(),
                ));
            }
        };
        Ok(raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<JournalEntry>(line).ok())
            .collect())
    }

    fn write_journal(profile: &Path, entries: &[JournalEntry]) -> Result<(), PlatformError> {
        let path = journal_path(profile);
        if entries.is_empty() {
            match fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => {
                    return Err(PlatformError::new(
                        "remove sandbox grant journal",
                        None,
                        error.to_string(),
                    ));
                }
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                PlatformError::new("create sandbox grant directory", None, error.to_string())
            })?;
        }
        let mut encoded = String::new();
        for entry in entries {
            let line = serde_json::to_string(entry).map_err(|error| {
                PlatformError::new("encode sandbox grant journal", None, error.to_string())
            })?;
            encoded.push_str(&line);
            encoded.push('\n');
        }
        let temp = path.with_extension("jsonl.tmp");
        fs::write(&temp, encoded).map_err(|error| {
            PlatformError::new("write sandbox grant journal", None, error.to_string())
        })?;
        fs::rename(&temp, &path).map_err(|error| {
            PlatformError::new("replace sandbox grant journal", None, error.to_string())
        })
    }

    fn read_workspaces(profile: &Path) -> Result<WorkspacesJournal, PlatformError> {
        let path = workspaces_path(profile);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(WorkspacesJournal::default());
            }
            Err(error) => {
                return Err(PlatformError::new(
                    "read sandbox workspaces",
                    None,
                    error.to_string(),
                ));
            }
        };
        serde_json::from_str(&raw).map_err(|error| {
            PlatformError::new("decode sandbox workspaces", None, error.to_string())
        })
    }

    fn write_workspaces(profile: &Path, state: &WorkspacesJournal) -> Result<(), PlatformError> {
        let path = workspaces_path(profile);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                PlatformError::new("create sandbox grant directory", None, error.to_string())
            })?;
        }
        let encoded = serde_json::to_string_pretty(state).map_err(|error| {
            PlatformError::new("encode sandbox workspaces", None, error.to_string())
        })?;
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, encoded).map_err(|error| {
            PlatformError::new("write sandbox workspaces", None, error.to_string())
        })?;
        fs::rename(&temp, &path).map_err(|error| {
            PlatformError::new("replace sandbox workspaces", None, error.to_string())
        })
    }

    /// Run `mutate` under the state lock; `mutate` also reports whether the
    /// journal changed, so most warm runs never rewrite the file.
    fn with_workspaces<T>(
        profile: &Path,
        mutate: impl FnOnce(&mut WorkspacesJournal) -> (T, bool),
    ) -> Result<T, PlatformError> {
        let _guard = state_lock();
        let mut state = read_workspaces(profile)?;
        let (value, changed) = mutate(&mut state);
        if changed {
            write_workspaces(profile, &state)?;
        }
        Ok(value)
    }

    fn random_capability_sid() -> String {
        let mut parts = [0u32; 4];
        let mut bytes = [0u8; 16];
        // Prefer the OS CSPRNG so capability SIDs are unpredictable.
        let ok = unsafe {
            BCryptGenRandom(
                ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        } == 0;
        if ok {
            for (index, part) in parts.iter_mut().enumerate() {
                let start = index * 4;
                *part = u32::from_le_bytes([
                    bytes[start],
                    bytes[start + 1],
                    bytes[start + 2],
                    bytes[start + 3],
                ]);
            }
        } else {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let mut hasher = RandomState::new().build_hasher();
            unix_ms().hash(&mut hasher);
            std::process::id().hash(&mut hasher);
            COUNTER.fetch_add(1, Ordering::Relaxed).hash(&mut hasher);
            let seed = hasher.finish();
            for (index, part) in parts.iter_mut().enumerate() {
                *part = RandomState::new().hash_one((seed, index)) as u32;
            }
        }
        format!(
            "S-1-5-21-{}-{}-{}-{}",
            parts[0], parts[1], parts[2], parts[3]
        )
    }

    /// Canonical path plus its case-folded journal key.
    fn canonical_key(path: &Path) -> Result<(PathBuf, String), PlatformError> {
        let canonical = crate::fs::final_path_display(path)?;
        let key = canonical.to_string_lossy().to_lowercase();
        Ok((canonical, key))
    }

    fn canonical_key_lossy(path: &Path) -> Result<(PathBuf, String), PlatformError> {
        match canonical_key(path) {
            Ok(value) => Ok(value),
            Err(_) if !path.exists() => {
                Ok((path.to_path_buf(), path.to_string_lossy().to_lowercase()))
            }
            Err(error) => Err(error),
        }
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Owned SID allocated by `ConvertStringSidToSidW`.
    struct OwnedSid(PSID);

    impl Drop for OwnedSid {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the SID was allocated by ConvertStringSidToSidW and is
                // owned by this guard.
                unsafe { LocalFree(self.0.cast::<c_void>()) };
            }
        }
    }

    fn sid_from_string(sid: &str) -> Result<OwnedSid, PlatformError> {
        let wide = wide(OsStr::new(sid));
        let mut raw: PSID = ptr::null_mut();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string and `raw` is a valid
        // out pointer; the returned allocation is owned by the guard.
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &raw mut raw) } == 0 {
            return Err(PlatformError::from_last_error("ConvertStringSidToSidW"));
        }
        Ok(OwnedSid(raw))
    }

    fn trustee(sid: PSID) -> TRUSTEE_W {
        TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast::<u16>(),
        }
    }

    struct SecurityInfo {
        descriptor: PSID,
    }

    impl Drop for SecurityInfo {
        fn drop(&mut self) {
            if !self.descriptor.is_null() {
                // SAFETY: GetNamedSecurityInfoW returned this allocation and
                // ownership was transferred to this guard.
                unsafe { LocalFree(self.descriptor.cast::<c_void>()) };
            }
        }
    }

    fn named_security(path: &Path) -> Result<(SecurityInfo, *mut ACL), PlatformError> {
        let wide = wide(path.as_os_str());
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor: PSID = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and the out pointers are valid; the
        // returned descriptor is owned by the SecurityInfo guard.
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                1, // SE_FILE_OBJECT
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut dacl,
                ptr::null_mut(),
                &raw mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "GetNamedSecurityInfoW",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        Ok((SecurityInfo { descriptor }, dacl))
    }

    /// Whether the DACL on `path` already contains an ACE for `sid`. Only the
    /// root object is read; no child is visited and nothing propagates.
    fn dacl_contains_sid(path: &Path, sid: &str) -> Result<bool, PlatformError> {
        let (security, _dacl) = named_security(path)?;
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: `security.descriptor` is a valid security descriptor returned
        // by GetNamedSecurityInfoW; `text` receives an allocation freed below.
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                security.descriptor,
                1, // SDDL_REVISION_1
                DACL_SECURITY_INFORMATION,
                &raw mut text,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(PlatformError::from_last_error(
                "ConvertSecurityDescriptorToStringSecurityDescriptorW",
            ));
        }
        let mut len = 0usize;
        // SAFETY: `text` points to a NUL-terminated UTF-16 string.
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: the length above was measured within the allocation.
        let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
        // SAFETY: `text` came from the conversion call and is no longer used.
        unsafe { LocalFree(text.cast::<c_void>()) };
        drop(security);
        // SDDL ACEs look like `(A;;FA;;;S-1-5-21-...)`; compare the SID field
        // exactly, not as a substring of a longer SID.
        Ok(sddl.split('(').any(|ace| {
            ace.strip_suffix(')')
                .and_then(|body| body.rsplit(';').next())
                .is_some_and(|ace_sid| ace_sid.eq_ignore_ascii_case(sid))
        }))
    }

    fn grant_path(path: &Path, sid: PSID) -> Result<(), PlatformError> {
        let (security, dacl) = named_security(path)?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            Trustee: trustee(sid),
        };
        let mut merged: *mut ACL = ptr::null_mut();
        // SAFETY: `access` and the old DACL are valid for the call; `merged`
        // receives an allocated ACL freed below.
        let status = unsafe { SetEntriesInAclW(1, &raw const access, dacl, &raw mut merged) };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "SetEntriesInAclW",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        let wide = wide(path.as_os_str());
        // SAFETY: `wide` is NUL-terminated and `merged` is an ACL allocated by
        // SetEntriesInAclW; it is freed after the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                1,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                merged,
                ptr::null_mut(),
            )
        };
        // SAFETY: `merged` was allocated by SetEntriesInAclW and is no longer used.
        unsafe { LocalFree(merged.cast::<c_void>()) };
        drop(security);
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "SetNamedSecurityInfoW",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        Ok(())
    }

    fn revoke_path(path: &Path, sid: PSID) -> Result<(), PlatformError> {
        if !path.exists() {
            return Ok(());
        }
        let (security, dacl) = named_security(path)?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: 0,
            grfAccessMode: REVOKE_ACCESS,
            grfInheritance: 0,
            Trustee: trustee(sid),
        };
        let mut merged: *mut ACL = ptr::null_mut();
        // SAFETY: `access` and the old DACL are valid for the call; `merged`
        // receives an allocated ACL freed below.
        let status = unsafe { SetEntriesInAclW(1, &raw const access, dacl, &raw mut merged) };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "SetEntriesInAclW(revoke)",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        let wide = wide(path.as_os_str());
        // SAFETY: `wide` is NUL-terminated and `merged` is an ACL allocated by
        // SetEntriesInAclW; it is freed after the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                1,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                merged,
                ptr::null_mut(),
            )
        };
        // SAFETY: `merged` was allocated by SetEntriesInAclW and is no longer used.
        unsafe { LocalFree(merged.cast::<c_void>()) };
        drop(security);
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "SetNamedSecurityInfoW(revoke)",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        Ok(())
    }

    /// Get or create the profile-level SID, then make sure the scratch and
    /// cache roots carry its inheritable ACE.
    fn ensure_profile_grant(profile: &Path) -> Result<String, PlatformError> {
        let scratch = sandbox_root(profile).join("scratch");
        let cache = sandbox_root(profile).join("cache");
        // PH10: restricted worker commands build into host-owned per-worker
        // target dirs under `<profile>/orchestration/targets` (CARGO_TARGET_DIR);
        // grant the inheritable profile ACE there like scratch/cache.
        let orchestration_targets = profile.join("orchestration").join("targets");
        let directories = [&scratch, &cache, &orchestration_targets];
        for directory in directories {
            fs::create_dir_all(directory).map_err(|error| {
                PlatformError::new("create sandbox directory", None, error.to_string())
            })?;
        }
        let lock = path_lock(&format!("profile:{}", profile.display()));
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let sid = with_workspaces(profile, |state| match &state.profile {
            Some(sid) => (sid.clone(), false),
            None => {
                let sid = random_capability_sid();
                state.profile = Some(sid.clone());
                (sid, true)
            }
        })?;
        let sid_ptr = sid_from_string(&sid)?;
        let mut first_error = None;
        for directory in directories {
            let present = dacl_contains_sid(directory, &sid);
            match present {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(error) = grant_path(directory, sid_ptr.0) {
                        first_error = Some(error);
                        break;
                    }
                }
                Err(error) => {
                    first_error = Some(error);
                    break;
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(sid),
        }
    }

    /// Get or create the workspace SID and apply its ACE when missing. Returns
    /// the SID and, when this call applied the ACE, how long it took.
    fn ensure_workspace_grant(
        profile: &Path,
        workspace: &Path,
    ) -> Result<(String, Option<u64>), PlatformError> {
        let (canonical, key) = canonical_key(workspace)?;
        let lock = path_lock(&format!("workspace:{key}"));
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let sid = with_workspaces(profile, |state| {
            if let Some(entry) = state.workspaces.iter().find(|entry| entry.path == key) {
                return (entry.sid.clone(), false);
            }
            let sid = random_capability_sid();
            // The entry exists before the ACE, so a crash between the two is
            // healed by the verification on the next run.
            state.workspaces.push(WorkspaceGrantEntry {
                path: key.clone(),
                sid: sid.clone(),
                granted_ms: 0,
            });
            (sid, true)
        })?;

        if dacl_contains_sid(&canonical, &sid)? {
            with_workspaces(profile, |state| {
                let Some(entry) = state.workspaces.iter_mut().find(|entry| entry.path == key)
                else {
                    return ((), false);
                };
                if entry.granted_ms != 0 {
                    return ((), false);
                }
                entry.granted_ms = unix_ms();
                ((), true)
            })?;
            return Ok((sid, None));
        }

        let sid_ptr = sid_from_string(&sid)?;
        let started = Instant::now();
        let granted = grant_path(&canonical, sid_ptr.0);
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        drop(sid_ptr);
        granted?;
        with_workspaces(profile, |state| {
            if let Some(entry) = state.workspaces.iter_mut().find(|entry| entry.path == key) {
                entry.granted_ms = unix_ms();
                ((), true)
            } else {
                ((), false)
            }
        })?;
        Ok((sid, Some(elapsed_ms)))
    }

    /// The restrictive SIDs for one run plus its own scratch directory.
    pub struct SandboxGrant {
        workspace_sid: Option<String>,
        profile_sid: String,
        scratch: PathBuf,
        first_grant_ms: Option<u64>,
    }

    fn validate_run_id(op: &'static str, run_id: &str) -> Result<(), PlatformError> {
        if run_id.is_empty() || run_id == "." || run_id == ".." || run_id.contains(['/', '\\', ':'])
        {
            return Err(PlatformError::invalid_argument(op, "invalid run id"));
        }
        Ok(())
    }

    impl SandboxGrant {
        /// Ensure the persistent profile and workspace grants, then create the
        /// per-run scratch directory (inheriting the profile ACE).
        pub fn prepare(
            profile: &Path,
            workspace: &Path,
            run_id: &str,
        ) -> Result<Self, PlatformError> {
            validate_run_id("SandboxGrant::prepare", run_id)?;
            let profile_sid = ensure_profile_grant(profile)?;
            let (workspace_sid, first_grant_ms) = ensure_workspace_grant(profile, workspace)?;
            let scratch = sandbox_root(profile).join("scratch").join(run_id);
            fs::create_dir_all(&scratch).map_err(|error| {
                PlatformError::new("create sandbox scratch", None, error.to_string())
            })?;
            Ok(Self {
                workspace_sid: Some(workspace_sid),
                profile_sid,
                scratch,
                first_grant_ms,
            })
        }

        /// Prepare a restricted-token grant WITHOUT any workspace write ACE
        /// (SEC-G5-009, DES-G5-013). Used when workspace write has been revoked.
        pub fn prepare_read_only(profile: &Path, run_id: &str) -> Result<Self, PlatformError> {
            validate_run_id("SandboxGrant::prepare_read_only", run_id)?;
            let profile_sid = ensure_profile_grant(profile)?;
            let scratch = sandbox_root(profile).join("scratch").join(run_id);
            fs::create_dir_all(&scratch).map_err(|error| {
                PlatformError::new("create sandbox scratch", None, error.to_string())
            })?;
            Ok(Self {
                workspace_sid: None,
                profile_sid,
                scratch,
                first_grant_ms: None,
            })
        }

        pub fn workspace_sid(&self) -> &str {
            self.workspace_sid.as_deref().unwrap_or("")
        }

        pub fn is_read_only(&self) -> bool {
            self.workspace_sid.is_none()
        }

        pub fn profile_sid(&self) -> &str {
            &self.profile_sid
        }

        pub fn scratch(&self) -> &Path {
            &self.scratch
        }

        /// How long this call spent applying the workspace ACE, when it had to.
        pub fn first_grant_ms(&self) -> Option<u64> {
            self.first_grant_ms
        }
    }

    impl Drop for SandboxGrant {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.scratch);
        }
    }

    /// Returns whether persistent workspace write access has been revoked in
    /// `<profile>/sandbox/workspaces.json`. A missing journal is `Ok(false)`;
    /// any other read, parse or canonicalisation error is `Err` so callers in
    /// the restricted path can fail closed instead of assuming a grant.
    pub fn is_workspace_write_revoked(
        profile: &Path,
        workspace: &Path,
    ) -> Result<bool, PlatformError> {
        let (_, key) = canonical_key_lossy(workspace)?;
        with_workspaces(profile, |state| {
            (state.revoked.iter().any(|entry| entry == &key), false)
        })
    }

    /// Revoke the workspace ACE and persist the workspace in the profile's
    /// revoked set (SEC-G5-009, DES-G5-013).
    pub fn revoke_workspace_write(profile: &Path, workspace: &Path) -> Result<(), PlatformError> {
        revoke_workspace_grant(profile, workspace)?;
        let (_, key) = canonical_key_lossy(workspace)?;
        with_workspaces(profile, |state| {
            if state.revoked.iter().any(|entry| entry == &key) {
                ((), false)
            } else {
                state.revoked.push(key.clone());
                ((), true)
            }
        })
    }

    /// Clear the workspace from the revoked set and re-apply its persistent
    /// write ACE (SEC-G5-009, DES-G5-013).
    pub fn grant_workspace_write(profile: &Path, workspace: &Path) -> Result<(), PlatformError> {
        let (_, key) = canonical_key(workspace)?;
        ensure_workspace_grant(profile, workspace)?;
        with_workspaces(profile, |state| {
            let before = state.revoked.len();
            state.revoked.retain(|entry| entry != &key);
            ((), state.revoked.len() != before)
        })
    }

    /// Remove the persistent ACE for one workspace and its journal entry. Only
    /// this grant's SID is revoked. The host calls this on workspace removal or
    /// when the owner switches the workspace to job_only.
    pub fn revoke_workspace_grant(profile: &Path, workspace: &Path) -> Result<(), PlatformError> {
        // A removed workspace has no ACE left; only its journal entry remains.
        let (canonical, key) = canonical_key_lossy(workspace)?;
        let lock = path_lock(&format!("workspace:{key}"));
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let sid = with_workspaces(profile, |state| {
            let sid = state
                .workspaces
                .iter()
                .find(|entry| entry.path == key)
                .map(|entry| entry.sid.clone());
            (sid, false)
        })?;
        let Some(sid) = sid else {
            return Ok(());
        };
        revoke_path(&canonical, sid_from_string(&sid)?.0)?;
        with_workspaces(profile, |state| {
            let before = state.workspaces.len();
            state.workspaces.retain(|entry| entry.path != key);
            ((), state.workspaces.len() != before)
        })?;
        Ok(())
    }

    /// Remove every persistent grant (workspace and profile). The host calls
    /// this when switching to job_only or removing the profile. Entries whose
    /// ACE could not be revoked are kept so a later call can retry.
    pub fn revoke_all_grants(profile: &Path) -> Result<(), PlatformError> {
        let state = with_workspaces(profile, |state| (state.clone(), false))?;
        let mut first_error = None;
        for entry in &state.workspaces {
            if let Err(error) = revoke_workspace_grant(profile, Path::new(&entry.path))
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(sid) = &state.profile {
            let sid = sid_from_string(sid)?;
            let mut revoked = true;
            for directory in [
                sandbox_root(profile).join("scratch"),
                sandbox_root(profile).join("cache"),
                profile.join("orchestration").join("targets"),
            ] {
                match revoke_path(&directory, sid.0) {
                    Ok(()) => {}
                    Err(error) => {
                        revoked = false;
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
            if revoked {
                with_workspaces(profile, |state| {
                    let changed = state.profile.take().is_some();
                    ((), changed)
                })?;
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Remove ACEs left behind by a crashed per-run grant from the previous
    /// implementation. Persistent workspace grants are never in this journal.
    pub fn sweep_dangling(profile: &Path) -> Result<usize, PlatformError> {
        let _guard = state_lock();
        let entries = read_journal(profile)?;
        let mut revoked = 0usize;
        let mut remaining = Vec::new();
        for entry in entries {
            let sid = match sid_from_string(&entry.sid) {
                Ok(sid) => sid,
                Err(_) => {
                    remaining.push(entry);
                    continue;
                }
            };
            let path = PathBuf::from(&entry.path);
            let result = revoke_path(&path, sid.0);
            drop(sid);
            match result {
                Ok(()) => revoked += 1,
                Err(error) => {
                    eprintln!("windagent: sweep could not revoke {}: {error}", entry.path);
                    remaining.push(entry);
                }
            }
        }
        write_journal(profile, &remaining)?;
        Ok(revoked)
    }

    /// An owned Win32 handle closed exactly once.
    struct TokenHandle(HANDLE);

    impl Drop for TokenHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the token handle is owned by this guard.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn logon_sid(token: HANDLE) -> Result<Vec<u8>, PlatformError> {
        let mut needed = 0u32;
        // SAFETY: a null buffer with a valid size pointer queries the size.
        unsafe {
            GetTokenInformation(token, TokenLogonSid, ptr::null_mut(), 0, &raw mut needed);
        }
        if needed == 0 {
            return Err(PlatformError::from_last_error(
                "GetTokenInformation(TokenLogonSid, size)",
            ));
        }
        let mut buffer = vec![0u8; needed as usize];
        // SAFETY: the buffer is at least `needed` bytes.
        if unsafe {
            GetTokenInformation(
                token,
                TokenLogonSid,
                buffer.as_mut_ptr().cast::<c_void>(),
                needed,
                &raw mut needed,
            )
        } == 0
        {
            return Err(PlatformError::from_last_error(
                "GetTokenInformation(TokenLogonSid)",
            ));
        }
        let offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
        let count = u32::from_ne_bytes(buffer[0..4].try_into().unwrap_or_default());
        if count == 0 || buffer.len() < offset + size_of::<SID_AND_ATTRIBUTES>() {
            return Err(PlatformError::invalid_argument(
                "TokenLogonSid",
                "the token has no logon SID",
            ));
        }
        // SAFETY: the buffer is at least `needed` bytes and the offset was
        // bounds-checked above.
        let entry = unsafe {
            ptr::read_unaligned(buffer.as_ptr().add(offset).cast::<SID_AND_ATTRIBUTES>())
        };
        let sid_offset = (entry.Sid as usize).wrapping_sub(buffer.as_ptr() as usize);
        if sid_offset > buffer.len().saturating_sub(8) || buffer[sid_offset] != 1 {
            return Err(PlatformError::invalid_argument(
                "TokenLogonSid",
                "the token logon SID is invalid",
            ));
        }
        let len = 8 + usize::from(buffer[sid_offset + 1]) * 4;
        // SAFETY: `entry.Sid` points inside `buffer` and the length was checked.
        if len > buffer.len() - sid_offset || unsafe { IsValidSid(entry.Sid) } == 0 {
            return Err(PlatformError::invalid_argument(
                "TokenLogonSid",
                "the token logon SID is invalid",
            ));
        }
        Ok(buffer[sid_offset..sid_offset + len].to_vec())
    }

    fn set_default_dacl(token: HANDLE, logon: PSID) -> Result<(), PlatformError> {
        let owner_rights = sid_from_string("S-1-3-4")?;
        let entries = [
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: 0x1000_0000, // GENERIC_ALL
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: 0,
                Trustee: trustee(logon),
            },
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: 0x0002_0000, // READ_CONTROL
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: 0,
                Trustee: trustee(owner_rights.0),
            },
        ];
        let mut dacl: *mut ACL = ptr::null_mut();
        // SAFETY: the entries are valid and `dacl` receives an allocated ACL.
        let status = unsafe {
            SetEntriesInAclW(
                entries.len() as u32,
                entries.as_ptr(),
                ptr::null(),
                &raw mut dacl,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::new(
                "SetEntriesInAclW(default DACL)",
                Some(status),
                io::Error::from_raw_os_error(status as i32).to_string(),
            ));
        }
        let mut info = TOKEN_DEFAULT_DACL { DefaultDacl: dacl };
        // SAFETY: `info` is a fully initialized TOKEN_DEFAULT_DACL.
        let ok = unsafe {
            windows_sys::Win32::Security::SetTokenInformation(
                token,
                TokenDefaultDacl,
                (&raw mut info).cast::<c_void>(),
                size_of::<TOKEN_DEFAULT_DACL>() as u32,
            )
        };
        // SAFETY: `dacl` was allocated by SetEntriesInAclW and is no longer used.
        unsafe { LocalFree(dacl.cast::<c_void>()) };
        if ok == 0 {
            return Err(PlatformError::from_last_error(
                "SetTokenInformation(TokenDefaultDacl)",
            ));
        }
        Ok(())
    }

    fn enable_change_notify(token: HANDLE) -> Result<(), PlatformError> {
        let name = wide(OsStr::new("SeChangeNotifyPrivilege"));
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        // SAFETY: the privilege name is NUL-terminated and `luid` is valid.
        if unsafe { LookupPrivilegeValueW(ptr::null(), name.as_ptr(), &raw mut luid) } == 0 {
            return Err(PlatformError::from_last_error("LookupPrivilegeValueW"));
        }
        let mut privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [windows_sys::Win32::Security::LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: `privileges` is a fully initialized TOKEN_PRIVILEGES.
        if unsafe {
            AdjustTokenPrivileges(
                token,
                0,
                &raw mut privileges,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(PlatformError::from_last_error("AdjustTokenPrivileges"));
        }
        Ok(())
    }

    impl TokenHandle {
        fn create(workspace_sid: Option<&str>, profile_sid: &str) -> Result<Self, PlatformError> {
            let mut base: HANDLE = ptr::null_mut();
            // SAFETY: GetCurrentProcess has no preconditions; `base` is an out pointer.
            if unsafe {
                OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_ALL_ACCESS | TOKEN_ADJUST_PRIVILEGES,
                    &raw mut base,
                )
            } == 0
            {
                return Err(PlatformError::from_last_error("OpenProcessToken"));
            }
            let base = TokenHandle(base);
            let logon = logon_sid(base.0)?;
            let workspace = workspace_sid
                .filter(|sid| !sid.is_empty())
                .map(sid_from_string)
                .transpose()?;
            let profile = sid_from_string(profile_sid)?;
            let mut world = [0u8; SECURITY_MAX_SID_SIZE as usize];
            let mut world_len = world.len() as u32;
            // SAFETY: `world` is writable for `world_len` bytes.
            let world_ok = unsafe {
                CreateWellKnownSid(
                    WinWorldSid,
                    ptr::null_mut(),
                    world.as_mut_ptr().cast::<c_void>(),
                    &raw mut world_len,
                )
            };
            if world_ok == 0 {
                return Err(PlatformError::from_last_error(
                    "CreateWellKnownSid(WinWorldSid)",
                ));
            }
            let mut logon_buffer = logon;
            let mut entries = Vec::with_capacity(4);
            if let Some(workspace) = &workspace {
                entries.push(SID_AND_ATTRIBUTES {
                    Sid: workspace.0,
                    Attributes: 0,
                });
            }
            entries.push(SID_AND_ATTRIBUTES {
                Sid: profile.0,
                Attributes: 0,
            });
            entries.push(SID_AND_ATTRIBUTES {
                Sid: logon_buffer.as_mut_ptr().cast::<c_void>(),
                Attributes: 0,
            });
            entries.push(SID_AND_ATTRIBUTES {
                Sid: world.as_mut_ptr().cast::<c_void>(),
                Attributes: 0,
            });
            let mut token: HANDLE = ptr::null_mut();
            // SAFETY: all SIDs are valid for the call; `token` is an out pointer.
            let ok = unsafe {
                CreateRestrictedToken(
                    base.0,
                    DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED,
                    0,
                    ptr::null(),
                    0,
                    ptr::null(),
                    entries.len() as u32,
                    entries.as_ptr(),
                    &raw mut token,
                )
            };
            if ok == 0 {
                return Err(PlatformError::from_last_error("CreateRestrictedToken"));
            }
            let token = TokenHandle(token);
            set_default_dacl(token.0, logon_buffer.as_mut_ptr().cast::<c_void>())?;
            enable_change_notify(token.0)?;
            Ok(token)
        }
    }

    /// Start `spec` suspended under a restricted token (optional workspace SID,
    /// profile sandbox SID, logon SID, Everyone) with `job` attached at creation.
    /// `environment` replaces the inherited block.
    pub fn spawn_restricted_in_job_piped(
        spec: &CommandSpec,
        job: &Job,
        sandbox: &SandboxGrant,
        environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        let token = TokenHandle::create(sandbox.workspace_sid.as_deref(), sandbox.profile_sid())?;
        job::spawn_piped_with_token(spec, job, environment, token.0)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use crate::{error::PlatformError, job::ChildPipes, job::CommandSpec, job::Job};

    pub const PROCESS_MEMORY_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    pub const ACTIVE_PROCESS_LIMIT: u32 = 64;

    pub struct SandboxGrant {
        scratch: PathBuf,
    }

    impl SandboxGrant {
        pub fn prepare(
            _profile: &Path,
            _workspace: &Path,
            _run_id: &str,
        ) -> Result<Self, PlatformError> {
            Err(PlatformError::unsupported("SandboxGrant::prepare"))
        }

        pub fn prepare_read_only(_profile: &Path, _run_id: &str) -> Result<Self, PlatformError> {
            Err(PlatformError::unsupported(
                "SandboxGrant::prepare_read_only",
            ))
        }

        pub fn workspace_sid(&self) -> &str {
            ""
        }

        pub fn is_read_only(&self) -> bool {
            true
        }

        pub fn profile_sid(&self) -> &str {
            ""
        }

        pub fn scratch(&self) -> &Path {
            &self.scratch
        }

        pub fn first_grant_ms(&self) -> Option<u64> {
            None
        }
    }

    pub fn is_workspace_write_revoked(
        _profile: &Path,
        _workspace: &Path,
    ) -> Result<bool, PlatformError> {
        Ok(false)
    }

    pub fn revoke_workspace_write(_profile: &Path, _workspace: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::unsupported("revoke_workspace_write"))
    }

    pub fn grant_workspace_write(_profile: &Path, _workspace: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::unsupported("grant_workspace_write"))
    }

    pub fn revoke_workspace_grant(_profile: &Path, _workspace: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::unsupported("revoke_workspace_grant"))
    }

    pub fn revoke_all_grants(_profile: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::unsupported("revoke_all_grants"))
    }

    pub fn sweep_dangling(_profile: &Path) -> Result<usize, PlatformError> {
        Err(PlatformError::unsupported("sweep_dangling"))
    }

    pub fn spawn_restricted_in_job_piped(
        _spec: &CommandSpec,
        _job: &Job,
        _sandbox: &SandboxGrant,
        _environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        Err(PlatformError::unsupported("spawn_restricted_in_job_piped"))
    }
}

pub use imp::{
    ACTIVE_PROCESS_LIMIT, PROCESS_MEMORY_LIMIT_BYTES, SandboxGrant, grant_workspace_write,
    is_workspace_write_revoked, revoke_all_grants, revoke_workspace_grant, revoke_workspace_write,
    spawn_restricted_in_job_piped, sweep_dangling,
};
