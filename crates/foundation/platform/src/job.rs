//! Job Object sandboxing and process creation.
//!
//! `spawn_in_job` creates the process suspended, assigns it to the job and only
//! then resumes it, so no child can escape the job before assignment.

use std::path::PathBuf;

/// Limits applied to a Job Object at creation time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobLimits {
    /// Terminate every process in the job when the last job handle closes.
    pub kill_on_close: bool,
    /// Maximum number of active processes (SEC-G3-006 uses 64).
    pub active_process_limit: Option<u32>,
    /// Maximum committed memory for the whole job (SEC-G3-006 uses 4 GiB).
    pub job_memory_limit_bytes: Option<u64>,
    /// Block desktop switching and global atoms.
    pub ui_restrictions: bool,
    /// Let a process in the job start one outside it when it asks for that;
    /// everything else stays in the job.
    pub allow_breakaway: bool,
}

/// A process to start inside a job. Windows-only concept, but the spec is
/// platform-neutral so callers can build it on any host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Appended verbatim (after the quoted program) instead of `args`. Used for
    /// interpreters such as cmd.exe that have their own quoting rules.
    pub raw_args: Option<String>,
    pub current_dir: Option<PathBuf>,
    /// Start without a console window (the M1 sandbox default).
    pub no_window: bool,
}

impl CommandSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            raw_args: None,
            current_dir: None,
            no_window: true,
        }
    }

    pub fn raw_args(mut self, raw: impl Into<String>) -> Self {
        self.raw_args = Some(raw.into());
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn current_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(directory.into());
        self
    }
}

#[cfg(windows)]
mod imp {
    use std::{
        ffi::{OsStr, OsString, c_void},
        fs::File,
        mem::size_of,
        os::windows::ffi::OsStrExt,
        os::windows::io::{FromRawHandle, RawHandle},
        path::{Path, PathBuf},
        ptr,
    };

    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, FILETIME, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
            STILL_ACTIVE, SetHandleInformation,
        },
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
                JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_UILIMIT_DESKTOP,
                JOB_OBJECT_UILIMIT_GLOBALATOMS, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectBasicUIRestrictions,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, TerminateJobObject,
            },
            Pipes::CreatePipe,
            Threading::{
                CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
                CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
                CreateProcessWithTokenW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, GetProcessTimes,
                InitializeProcThreadAttributeList, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
                WaitForSingleObject,
            },
        },
    };

    use super::{CommandSpec, JobLimits};
    use crate::error::PlatformError;

    /// A Job Object handle. Kernel job handles are safe to share between threads.
    pub struct Job {
        handle: HANDLE,
        limits: JobLimits,
    }

    fn limit_info(
        limits: &JobLimits,
        process_memory_limit_bytes: Option<u64>,
    ) -> Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION, PlatformError> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if limits.kill_on_close {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        if limits.allow_breakaway {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        if let Some(limit) = limits.active_process_limit {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.BasicLimitInformation.ActiveProcessLimit = limit;
        }
        if let Some(bytes) = limits.job_memory_limit_bytes {
            info.JobMemoryLimit = usize::try_from(bytes).map_err(|_| {
                PlatformError::invalid_argument(
                    "Job Object memory limit",
                    "limit does not fit on this platform",
                )
            })?;
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        }
        if let Some(bytes) = process_memory_limit_bytes {
            info.ProcessMemoryLimit = usize::try_from(bytes).map_err(|_| {
                PlatformError::invalid_argument(
                    "Job Object process memory limit",
                    "limit does not fit on this platform",
                )
            })?;
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        }
        Ok(info)
    }

    // SAFETY: Win32 job handles are kernel handles with no thread affinity.
    unsafe impl Send for Job {}
    // SAFETY: Win32 job handles can be used from any thread; Drop closes once.
    unsafe impl Sync for Job {}

    impl Job {
        pub fn create(limits: JobLimits) -> Result<Self, PlatformError> {
            // SAFETY: null attributes and name create a private anonymous job.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(PlatformError::from_last_error("CreateJobObjectW"));
            }
            let job = Self { handle, limits };
            let info = limit_info(&limits, None)?;
            // SAFETY: `info` is a fully initialized structure of the declared size.
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(PlatformError::from_last_error("SetInformationJobObject"));
            }
            if limits.ui_restrictions {
                let restrictions = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                    UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                        | JOB_OBJECT_UILIMIT_GLOBALATOMS,
                };
                // SAFETY: `restrictions` is a fully initialized structure of the declared size.
                let ok = unsafe {
                    SetInformationJobObject(
                        job.handle,
                        JobObjectBasicUIRestrictions,
                        (&raw const restrictions).cast::<c_void>(),
                        size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
                    )
                };
                if ok == 0 {
                    return Err(PlatformError::from_last_error("SetInformationJobObject"));
                }
            }
            Ok(job)
        }

        /// Assign an already-open process handle (requires PROCESS_SET_QUOTA and
        /// PROCESS_TERMINATE). Use `spawn_in_job` to avoid an assignment race.
        // A Win32 HANDLE is an opaque kernel handle value, not dereferenceable memory.
        #[allow(clippy::not_unsafe_ptr_arg_deref)]
        pub fn assign_process_handle(&self, process: *mut c_void) -> Result<(), PlatformError> {
            // SAFETY: both handles are owned by the caller/self and valid.
            let ok = unsafe { AssignProcessToJobObject(self.handle, process) };
            if ok == 0 {
                return Err(PlatformError::from_last_error("AssignProcessToJobObject"));
            }
            Ok(())
        }

        pub fn assign_pid(&self, pid: u32) -> Result<(), PlatformError> {
            // SAFETY: OpenProcess has no preconditions; the returned handle is closed below.
            let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if process.is_null() {
                return Err(PlatformError::from_last_error("OpenProcess"));
            }
            let result = self.assign_process_handle(process);
            // SAFETY: handle was opened by OpenProcess and is no longer used.
            unsafe { CloseHandle(process) };
            result
        }

        pub fn terminate(&self, exit_code: u32) -> Result<(), PlatformError> {
            // SAFETY: self.handle is a valid job handle.
            if unsafe { TerminateJobObject(self.handle, exit_code) } == 0 {
                return Err(PlatformError::from_last_error("TerminateJobObject"));
            }
            Ok(())
        }

        /// Raw job handle for `PROC_THREAD_ATTRIBUTE_JOB_LIST` in this module.
        pub(crate) fn raw_handle(&self) -> HANDLE {
            self.handle
        }

        /// Cap committed memory of each process in the job (DES-G4-070).
        /// Reapplies the creation limits because `SetInformationJobObject`
        /// replaces the whole basic limit structure.
        pub fn set_process_memory_limit(&self, bytes: u64) -> Result<(), PlatformError> {
            let info = limit_info(&self.limits, Some(bytes))?;
            // SAFETY: `info` is a fully initialized structure of the declared size.
            let ok = unsafe {
                SetInformationJobObject(
                    self.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(PlatformError::from_last_error("SetInformationJobObject"));
            }
            Ok(())
        }

        pub fn active_processes(&self) -> Result<u32, PlatformError> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `info` is a fully initialized structure of the declared size.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.handle,
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast::<c_void>(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(PlatformError::from_last_error("QueryInformationJobObject"));
            }
            Ok(info.ActiveProcesses)
        }

        pub fn is_member(&self, pid: u32) -> Result<bool, PlatformError> {
            // SAFETY: OpenProcess has no preconditions; the handle is closed below.
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if process.is_null() {
                return Err(PlatformError::from_last_error("OpenProcess"));
            }
            let mut result = 0i32;
            // SAFETY: both handles are valid and result is a valid out pointer.
            let ok = unsafe { IsProcessInJob(process, self.handle, &raw mut result) };
            let error = PlatformError::from_last_error("IsProcessInJob");
            // SAFETY: process handle was opened by OpenProcess and is closed once.
            unsafe { CloseHandle(process) };
            if ok == 0 {
                return Err(error);
            }
            Ok(result != 0)
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: handle is owned by self and closed exactly once.
                unsafe { CloseHandle(self.handle) };
            }
        }
    }

    struct ProcessHandles {
        process: HANDLE,
        thread: HANDLE,
    }

    impl Drop for ProcessHandles {
        fn drop(&mut self) {
            // SAFETY: both handles are owned by this guard and closed exactly once.
            unsafe {
                CloseHandle(self.thread);
                CloseHandle(self.process);
            }
        }
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Quote one argument following the `CommandLineToArgvW` / MSVCRT rules.
    fn quote_arg(arg: &OsStr, out: &mut Vec<u16>) {
        let units: Vec<u16> = arg.encode_wide().collect();
        let needs_quotes = units.is_empty()
            || units
                .iter()
                .any(|&unit| unit == u16::from(b' ') || unit == u16::from(b'\t') || unit == 34);
        if !needs_quotes {
            out.extend_from_slice(&units);
            return;
        }
        out.push(34);
        let mut backslashes = 0usize;
        for unit in units {
            if unit == u16::from(b'\\') {
                backslashes += 1;
                continue;
            }
            if unit == 34 {
                out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
                out.push(34);
            } else {
                out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
                out.push(unit);
            }
            backslashes = 0;
        }
        out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
        out.push(34);
    }

    /// Owned Win32 handle closed exactly once on drop.
    struct OwnedKernelHandle(HANDLE);

    // SAFETY: Win32 kernel handles have no thread affinity.
    unsafe impl Send for OwnedKernelHandle {}
    // SAFETY: Win32 kernel handles can be used from any thread; Drop closes once.
    unsafe impl Sync for OwnedKernelHandle {}

    impl OwnedKernelHandle {
        fn into_file(self) -> File {
            let handle = self.0;
            std::mem::forget(self);
            // SAFETY: ownership of the Win32 handle is transferred to File exactly once.
            unsafe { File::from_raw_handle(handle as RawHandle) }
        }
    }

    impl Drop for OwnedKernelHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle is owned by this guard and closed exactly once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// A spawned process whose stdout/stderr (and optionally stdin) are
    /// connected to the caller.
    pub struct ChildPipes {
        pub pid: u32,
        stdout: Option<File>,
        stderr: Option<File>,
        stdin: Option<File>,
        process: OwnedKernelHandle,
    }

    impl ChildPipes {
        /// Take the stdout reader exactly once.
        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        /// Take the stderr reader exactly once.
        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }

        /// Take the stdin writer exactly once (only for
        /// [`spawn_in_job_piped_stdin`]).
        pub fn take_stdin(&mut self) -> Option<File> {
            self.stdin.take()
        }

        /// Exit code once the process has exited, or `None` while it is running.
        pub fn try_wait(&mut self) -> Result<Option<u32>, PlatformError> {
            let mut exit_code = 0u32;
            // SAFETY: process is a valid handle owned by self.
            let ok = unsafe { GetExitCodeProcess(self.process.0, &raw mut exit_code) };
            if ok == 0 {
                return Err(PlatformError::from_last_error("GetExitCodeProcess"));
            }
            if exit_code == STILL_ACTIVE as u32 {
                Ok(None)
            } else {
                Ok(Some(exit_code))
            }
        }
    }

    fn build_command_line(spec: &CommandSpec) -> Vec<u16> {
        let mut command_line = Vec::new();
        quote_arg(spec.program.as_os_str(), &mut command_line);
        if let Some(raw) = &spec.raw_args {
            command_line.push(u16::from(b' '));
            command_line.extend(OsStr::new(raw).encode_wide());
        } else {
            for arg in &spec.args {
                command_line.push(u16::from(b' '));
                quote_arg(OsStr::new(arg), &mut command_line);
            }
        }
        command_line.push(0);
        command_line
    }

    fn ascii_lower(unit: u16) -> u16 {
        if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
            unit + 32
        } else {
            unit
        }
    }

    fn environment_block(environment: &[(OsString, OsString)]) -> Vec<u16> {
        let mut entries: Vec<(Vec<u16>, Vec<u16>)> = environment
            .iter()
            .map(|(name, value)| (name.encode_wide().collect(), value.encode_wide().collect()))
            .collect();
        entries.sort_by(|left, right| {
            left.0
                .iter()
                .map(|unit| ascii_lower(*unit))
                .cmp(right.0.iter().map(|unit| ascii_lower(*unit)))
        });
        let mut block = Vec::new();
        for (name, value) in entries {
            block.extend(name);
            block.push(u16::from(b'='));
            block.extend(value);
            block.push(0);
        }
        block.push(0);
        block
    }

    struct AttributeListGuard(*mut c_void);

    impl Drop for AttributeListGuard {
        fn drop(&mut self) {
            // SAFETY: the list was initialised by InitializeProcThreadAttributeList.
            unsafe { DeleteProcThreadAttributeList(self.0) };
        }
    }

    /// A spawned process kept alive by its handle for exit-code polling and
    /// clean termination (used by the browser session launcher).
    pub struct SpawnedProcess {
        pub pid: u32,
        process: OwnedKernelHandle,
    }

    impl SpawnedProcess {
        pub fn try_wait(&self) -> Result<Option<u32>, PlatformError> {
            let mut exit_code = 0u32;
            // SAFETY: process is a valid handle owned by self.
            let ok = unsafe { GetExitCodeProcess(self.process.0, &raw mut exit_code) };
            if ok == 0 {
                return Err(PlatformError::from_last_error("GetExitCodeProcess"));
            }
            if exit_code == STILL_ACTIVE as u32 {
                Ok(None)
            } else {
                Ok(Some(exit_code))
            }
        }

        pub fn is_running(&self) -> bool {
            matches!(self.try_wait(), Ok(None))
        }

        pub fn terminate(&self, exit_code: u32) -> Result<(), PlatformError> {
            // SAFETY: process is a valid handle owned by self.
            if unsafe { TerminateProcess(self.process.0, exit_code) } == 0 {
                return Err(PlatformError::from_last_error("TerminateProcess"));
            }
            Ok(())
        }

        pub fn wait_timeout(&self, timeout_ms: u32) -> Result<Option<u32>, PlatformError> {
            // SAFETY: process is a valid handle owned by self.
            unsafe { WaitForSingleObject(self.process.0, timeout_ms) };
            self.try_wait()
        }
    }

    impl SpawnedProcess {
        /// The running process `pid` if it is `program`: after its end the
        /// number may belong to any other process.
        pub fn open(pid: u32, program: &Path) -> Option<Self> {
            let access =
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
            // SAFETY: OpenProcess takes no pointers.
            let handle = unsafe { OpenProcess(access, 0, pid) };
            if handle.is_null() {
                return None;
            }
            let process = OwnedKernelHandle(handle);
            let mut name = [0u16; 1024];
            let mut length = name.len() as u32;
            // SAFETY: `name` holds `length` units and both outlive the call.
            let ok = unsafe {
                QueryFullProcessImageNameW(process.0, 0, name.as_mut_ptr(), &raw mut length)
            };
            let image = PathBuf::from(String::from_utf16_lossy(
                name.get(..length as usize).unwrap_or_default(),
            ));
            let same = ok != 0
                && image
                    .file_name()
                    .zip(program.file_name())
                    .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right));
            let process = Self { pid, process };
            (same && process.is_running()).then_some(process)
        }

        /// When the process began, in the clock of the system. With the pid it
        /// names one process for good.
        pub fn began(&self) -> Option<u64> {
            let mut times = [FILETIME::default(); 4];
            let [began, ended, kernel, user] = &mut times;
            // SAFETY: the handle is owned by self and the four outlive the call.
            let ok = unsafe { GetProcessTimes(self.process.0, began, ended, kernel, user) };
            (ok != 0).then(|| {
                u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime)
            })
        }
    }

    /// Starts `spec` outside every job of this process, without a window and
    /// without any of its handles, so it lives on when this process ends. A job
    /// that does not allow that keeps it; `outside` is false then.
    pub fn spawn_outside_jobs(
        spec: &CommandSpec,
        environment: &[(OsString, OsString)],
    ) -> Result<(SpawnedProcess, bool), PlatformError> {
        let block = environment_block(environment);
        let current_dir = spec.current_dir.as_ref().map(|path| wide_path(path));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..STARTUPINFOW::default()
        };
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;
        let start = |flags: u32| {
            let mut command_line = build_command_line(spec);
            let mut info = PROCESS_INFORMATION::default();
            // SAFETY: the command line, environment and optional directory are
            // live, NUL-terminated buffers.
            let ok = unsafe {
                CreateProcessW(
                    ptr::null(),
                    command_line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    flags,
                    block.as_ptr().cast(),
                    current_dir
                        .as_ref()
                        .map_or(ptr::null(), |directory| directory.as_ptr()),
                    &startup,
                    &mut info,
                )
            };
            if ok == 0 {
                return Err(PlatformError::from_last_error("CreateProcessW"));
            }
            drop(OwnedKernelHandle(info.hThread));
            Ok(SpawnedProcess {
                pid: info.dwProcessId,
                process: OwnedKernelHandle(info.hProcess),
            })
        };
        match start(flags | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(process) => Ok((process, true)),
            Err(_) => start(flags).map(|process| (process, false)),
        }
    }

    /// Start `spec` suspended inside `job`, resume it, and return the owned
    /// process handle so callers can observe early exit or wait for shutdown.
    pub fn spawn_process_in_job(
        spec: &CommandSpec,
        job: &Job,
    ) -> Result<SpawnedProcess, PlatformError> {
        let mut command_line = build_command_line(spec);
        let current_dir = spec.current_dir.as_ref().map(|path| wide_path(path));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..STARTUPINFOW::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
        if spec.no_window {
            flags |= CREATE_NO_WINDOW;
        }
        // SAFETY: the command line and optional current directory are live,
        // NUL-terminated buffers; the process is created suspended.
        let ok = unsafe {
            CreateProcessW(
                ptr::null(),
                command_line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                flags,
                ptr::null(),
                current_dir
                    .as_ref()
                    .map_or(ptr::null(), |directory| directory.as_ptr()),
                &startup,
                &mut info,
            )
        };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CreateProcessW"));
        }
        let process = OwnedKernelHandle(info.hProcess);
        let thread = OwnedKernelHandle(info.hThread);
        if let Err(error) = job.assign_process_handle(process.0) {
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(process.0, 1) };
            return Err(error);
        }
        // SAFETY: thread is the primary thread of the suspended process.
        let resumed = unsafe { ResumeThread(thread.0) };
        if resumed == u32::MAX {
            let error = PlatformError::from_last_error("ResumeThread");
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(process.0, 1) };
            return Err(error);
        }
        Ok(SpawnedProcess {
            pid: info.dwProcessId,
            process,
        })
    }

    /// Lists all descendant PIDs of `root_pid` at the instant of the snapshot.
    pub fn descendant_pids(root_pid: u32) -> Result<Vec<u32>, PlatformError> {
        // SAFETY: TH32CS_SNAPPROCESS takes no process filter.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(PlatformError::from_last_error("CreateToolhelp32Snapshot"));
        }
        let snapshot = OwnedKernelHandle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..PROCESSENTRY32W::default()
        };
        let mut pairs = Vec::new();
        // SAFETY: entry.dwSize is initialized and snapshot is a valid handle.
        let mut ok = unsafe { Process32FirstW(snapshot.0, &raw mut entry) };
        while ok != 0 {
            pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
            // SAFETY: iterating valid toolhelp snapshot.
            ok = unsafe { Process32NextW(snapshot.0, &raw mut entry) };
        }
        let mut descendants = Vec::new();
        let mut frontier = vec![root_pid];
        while let Some(parent) = frontier.pop() {
            for &(pid, ppid) in &pairs {
                if ppid == parent && pid != root_pid && !descendants.contains(&pid) {
                    descendants.push(pid);
                    frontier.push(pid);
                }
            }
        }
        Ok(descendants)
    }

    /// Start `spec` suspended inside `job` and resume it only after assignment.
    ///
    /// `CreateProcessW` is used directly because `std::process::Command` does not
    /// expose the primary thread handle needed to resume a suspended process.
    // This variant captures no output and inherits the environment; tool
    // execution uses `spawn_in_job_piped` instead.
    pub fn spawn_in_job(spec: &CommandSpec, job: &Job) -> Result<u32, PlatformError> {
        let mut command_line = build_command_line(spec);
        let current_dir = spec.current_dir.as_ref().map(|path| wide_path(path));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..STARTUPINFOW::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut flags = CREATE_SUSPENDED;
        if spec.no_window {
            flags |= CREATE_NO_WINDOW;
        }
        // SAFETY: the command line and optional current directory are live,
        // NUL-terminated buffers; the process is created suspended.
        let ok = unsafe {
            CreateProcessW(
                ptr::null(),
                command_line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                flags,
                ptr::null(),
                current_dir
                    .as_ref()
                    .map_or(ptr::null(), |directory| directory.as_ptr()),
                &startup,
                &mut info,
            )
        };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CreateProcessW"));
        }
        let handles = ProcessHandles {
            process: info.hProcess,
            thread: info.hThread,
        };
        if let Err(error) = job.assign_process_handle(handles.process) {
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(handles.process, 1) };
            return Err(error);
        }
        // SAFETY: handles.thread is the primary thread of the suspended process.
        let resumed = unsafe { ResumeThread(handles.thread) };
        if resumed == u32::MAX {
            let error = PlatformError::from_last_error("ResumeThread");
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(handles.process, 1) };
            return Err(error);
        }
        Ok(info.dwProcessId)
    }

    /// Spawn `spec` suspended inside `job` with stdout/stderr pipes and stdin
    /// from NUL. The child starts only after the job assignment, and only the
    /// three child-side handles are inherited.
    pub fn spawn_in_job_piped(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        spawn_piped(spec, job, environment, false, None)
    }

    /// Same as [`spawn_in_job_piped`] with a writable stdin pipe (ACP stdio).
    pub fn spawn_in_job_piped_stdin(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        spawn_piped(spec, job, environment, true, None)
    }

    /// Spawn with an already-restricted primary token. The job is attached
    /// through `PROC_THREAD_ATTRIBUTE_JOB_LIST` before the process runs.
    pub(crate) fn spawn_piped_with_token(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
        token: HANDLE,
    ) -> Result<ChildPipes, PlatformError> {
        spawn_piped(spec, job, environment, false, Some(token))
    }

    fn spawn_piped(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
        stdin_pipe: bool,
        restricted_token: Option<HANDLE>,
    ) -> Result<ChildPipes, PlatformError> {
        let mut command_line = build_command_line(spec);
        let current_dir = spec.current_dir.as_ref().map(|path| wide_path(path));

        // SECURITY: inheritable security attributes are required for the child
        // ends of the pipes; the parent ends are made non-inheritable below.
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: 1,
        };
        let mut stdout_read: HANDLE = ptr::null_mut();
        let mut stdout_write: HANDLE = ptr::null_mut();
        let mut stderr_read: HANDLE = ptr::null_mut();
        let mut stderr_write: HANDLE = ptr::null_mut();
        // SAFETY: the out pointers are valid; on success both handles are created.
        if unsafe { CreatePipe(&raw mut stdout_read, &raw mut stdout_write, &attributes, 0) } == 0 {
            return Err(PlatformError::from_last_error("CreatePipe"));
        }
        let stdout_read = OwnedKernelHandle(stdout_read);
        let stdout_write = OwnedKernelHandle(stdout_write);
        // SAFETY: the out pointers are valid; on success both handles are created.
        if unsafe { CreatePipe(&raw mut stderr_read, &raw mut stderr_write, &attributes, 0) } == 0 {
            return Err(PlatformError::from_last_error("CreatePipe"));
        }
        let stderr_read = OwnedKernelHandle(stderr_read);
        let stderr_write = OwnedKernelHandle(stderr_write);
        for read_end in [stdout_read.0, stderr_read.0] {
            // SAFETY: read_end is a valid pipe handle owned above.
            if unsafe { SetHandleInformation(read_end, HANDLE_FLAG_INHERIT, 0) } == 0 {
                return Err(PlatformError::from_last_error("SetHandleInformation"));
            }
        }

        let stdin = if stdin_pipe {
            let mut stdin_read: HANDLE = ptr::null_mut();
            let mut stdin_write: HANDLE = ptr::null_mut();
            // SAFETY: the out pointers are valid; on success both handles are created.
            if unsafe { CreatePipe(&raw mut stdin_read, &raw mut stdin_write, &attributes, 0) } == 0
            {
                return Err(PlatformError::from_last_error("CreatePipe"));
            }
            let stdin_read = OwnedKernelHandle(stdin_read);
            let stdin_write = OwnedKernelHandle(stdin_write);
            // SAFETY: stdin_write is a valid pipe handle owned above.
            if unsafe { SetHandleInformation(stdin_write.0, HANDLE_FLAG_INHERIT, 0) } == 0 {
                return Err(PlatformError::from_last_error("SetHandleInformation"));
            }
            Some((stdin_read, stdin_write))
        } else {
            let nul_path = wide_path(Path::new("NUL"));
            // SAFETY: nul_path is a valid NUL-terminated buffer.
            let nul = unsafe {
                CreateFileW(
                    nul_path.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    &attributes,
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if nul == INVALID_HANDLE_VALUE {
                return Err(PlatformError::from_last_error("CreateFileW"));
            }
            Some((OwnedKernelHandle(nul), OwnedKernelHandle(ptr::null_mut())))
        };
        let Some((stdin_read, stdin_write)) = stdin else {
            return Err(PlatformError::from_last_error("CreatePipe"));
        };

        let child_handles: [HANDLE; 3] = [stdin_read.0, stdout_write.0, stderr_write.0];
        // Always attach the job through PROC_THREAD_ATTRIBUTE_JOB_LIST so the
        // process is already in the job when CreateProcessW returns. With the
        // old CREATE_SUSPENDED -> AssignProcessToJobObject window, a host that
        // exited mid-spawn left a never-resumed orphan process behind.
        let attribute_count = 2;
        let mut attribute_size = 0usize;
        // SAFETY: a null list with a valid size pointer queries the required size.
        unsafe {
            InitializeProcThreadAttributeList(
                ptr::null_mut(),
                attribute_count,
                0,
                &raw mut attribute_size,
            )
        };
        if attribute_size == 0 {
            return Err(PlatformError::from_last_error(
                "InitializeProcThreadAttributeList",
            ));
        }
        let mut attribute_buffer = vec![0u8; attribute_size];
        let attribute_list = attribute_buffer.as_mut_ptr().cast::<c_void>();
        // SAFETY: attribute_buffer is at least attribute_size bytes.
        if unsafe {
            InitializeProcThreadAttributeList(
                attribute_list,
                attribute_count,
                0,
                &raw mut attribute_size,
            )
        } == 0
        {
            return Err(PlatformError::from_last_error(
                "InitializeProcThreadAttributeList",
            ));
        }
        let _attribute_guard = AttributeListGuard(attribute_list);
        // SAFETY: child_handles is live for the duration of the spawn; only these
        // handles are inherited even though bInheritHandles is TRUE.
        if unsafe {
            UpdateProcThreadAttribute(
                attribute_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                child_handles.as_ptr().cast::<c_void>(),
                size_of::<[HANDLE; 3]>(),
                ptr::null_mut(),
                ptr::null(),
            )
        } == 0
        {
            return Err(PlatformError::from_last_error("UpdateProcThreadAttribute"));
        }
        let mut job_attached = false;
        // The attribute list keeps a pointer to this array until the process
        // is created, so it lives for the rest of the function.
        let job_handles = [job.raw_handle()];
        // SAFETY: the attribute list accepts a one-element array of job
        // handles; the array outlives the CreateProcess call below.
        if unsafe {
            UpdateProcThreadAttribute(
                attribute_list,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                job_handles.as_ptr().cast::<c_void>(),
                size_of::<[HANDLE; 1]>(),
                ptr::null_mut(),
                ptr::null(),
            )
        } != 0
        {
            job_attached = true;
        }

        let environment_block = environment.map(environment_block);
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdin_read.0;
        startup.StartupInfo.hStdOutput = stdout_write.0;
        startup.StartupInfo.hStdError = stderr_write.0;
        startup.lpAttributeList = attribute_list;

        let mut flags = CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT;
        if spec.no_window {
            flags |= CREATE_NO_WINDOW;
        }
        if environment_block.is_some() {
            flags |= CREATE_UNICODE_ENVIRONMENT;
        }
        let environment_ptr = environment_block
            .as_ref()
            .map_or(ptr::null(), |block| block.as_ptr().cast::<c_void>());
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: all buffers are live for the call; the process is created suspended.
        let ok = unsafe {
            match restricted_token {
                Some(token) => {
                    let created = CreateProcessAsUserW(
                        token,
                        ptr::null(),
                        command_line.as_mut_ptr(),
                        ptr::null(),
                        ptr::null(),
                        1,
                        flags,
                        environment_ptr,
                        current_dir
                            .as_ref()
                            .map_or(ptr::null(), |directory| directory.as_ptr()),
                        &startup.StartupInfo,
                        &mut info,
                    );
                    if created != 0 {
                        1
                    } else {
                        let first = PlatformError::from_last_error("CreateProcessAsUserW");
                        let created = CreateProcessWithTokenW(
                            token,
                            0,
                            ptr::null(),
                            command_line.as_mut_ptr(),
                            flags,
                            environment_ptr,
                            current_dir
                                .as_ref()
                                .map_or(ptr::null(), |directory| directory.as_ptr()),
                            &startup.StartupInfo,
                            &mut info,
                        );
                        if created != 0 {
                            1
                        } else {
                            let second = PlatformError::from_last_error("CreateProcessWithTokenW");
                            return Err(PlatformError::new(
                                "CreateProcessAsUserW",
                                second.win32_code(),
                                format!("{first}; fallback: {second}"),
                            ));
                        }
                    }
                }
                None => CreateProcessW(
                    ptr::null(),
                    command_line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    flags,
                    environment_ptr,
                    current_dir
                        .as_ref()
                        .map_or(ptr::null(), |directory| directory.as_ptr()),
                    &startup.StartupInfo,
                    &mut info,
                ),
            }
        };
        if ok == 0 {
            return Err(PlatformError::from_last_error("CreateProcessW"));
        }
        let process = OwnedKernelHandle(info.hProcess);
        let thread = OwnedKernelHandle(info.hThread);
        if !job_attached && let Err(error) = job.assign_process_handle(process.0) {
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(process.0, 1) };
            return Err(error);
        }
        // SAFETY: thread is the primary thread of the suspended process.
        let resumed = unsafe { ResumeThread(thread.0) };
        if resumed == u32::MAX {
            let error = PlatformError::from_last_error("ResumeThread");
            // SAFETY: the suspended process handle is valid and still owned here.
            unsafe { TerminateProcess(process.0, 1) };
            return Err(error);
        }
        // Close the parent copies of the child-side handles before waiting for EOF.
        drop(thread);
        drop(stdin_read);
        drop(stdout_write);
        drop(stderr_write);
        Ok(ChildPipes {
            pid: info.dwProcessId,
            stdout: Some(stdout_read.into_file()),
            stderr: Some(stderr_read.into_file()),
            stdin: stdin_pipe.then(|| stdin_write.into_file()),
            process,
        })
    }

    /// Whether a process is still running. Returns false when it cannot be opened.
    pub fn is_process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        // SAFETY: OpenProcess has no preconditions; the handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut exit_code = 0u32;
        // SAFETY: handle is valid and exit_code is a valid out pointer.
        let ok = unsafe { GetExitCodeProcess(handle, &raw mut exit_code) };
        // SAFETY: handle was opened by OpenProcess and is no longer used.
        unsafe { CloseHandle(handle) };
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
mod imp {
    use std::ffi::{OsString, c_void};
    use std::fs::File;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::{CommandSpec, JobLimits};
    use crate::error::PlatformError;

    #[cfg(unix)]
    unsafe extern "C" {
        fn kill(pid: std::ffi::c_int, sig: std::ffi::c_int) -> std::ffi::c_int;
    }

    #[cfg(unix)]
    const SIGKILL: std::ffi::c_int = 9;

    #[cfg(unix)]
    fn kill_process_group(pid: u32) {
        if let Ok(raw_pid) = std::ffi::c_int::try_from(pid)
            && raw_pid > 0
        {
            // Gửi SIGKILL tới cả process group (pgid == pid nhờ process_group(0))
            // rồi tới chính tiến trình gốc để dọn sạch cây tiến trình con.
            // SAFETY: lời gọi POSIX `kill` với pid dương hợp lệ.
            unsafe {
                let _ = kill(-raw_pid, SIGKILL);
                let _ = kill(raw_pid, SIGKILL);
            }
        }
    }

    #[cfg(not(unix))]
    fn kill_process_group(_pid: u32) {}

    pub struct Job {
        kill_on_close: bool,
        pids: Arc<Mutex<Vec<u32>>>,
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if self.kill_on_close {
                let _ = self.terminate(1);
            }
        }
    }

    /// Tiến trình con với pipe stdin/stdout/stderr trên nền POSIX (Linux guest).
    pub struct ChildPipes {
        pub pid: u32,
        child: Child,
        stdout: Option<File>,
        stderr: Option<File>,
        stdin: Option<File>,
    }

    impl ChildPipes {
        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }

        pub fn take_stdin(&mut self) -> Option<File> {
            self.stdin.take()
        }

        pub fn try_wait(&mut self) -> Result<Option<u32>, PlatformError> {
            match self.child.try_wait() {
                Ok(Some(status)) => Ok(Some(exit_status_code(status))),
                Ok(None) => Ok(None),
                Err(error) => Err(PlatformError::new("try_wait", None, error.to_string())),
            }
        }
    }

    fn exit_status_code(status: std::process::ExitStatus) -> u32 {
        if let Some(code) = status.code() {
            return code as u32;
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(signal) = status.signal() {
                return (128 + signal) as u32;
            }
        }
        1
    }

    impl Job {
        pub fn create(limits: JobLimits) -> Result<Self, PlatformError> {
            Ok(Self {
                kill_on_close: limits.kill_on_close,
                pids: Arc::new(Mutex::new(Vec::new())),
            })
        }

        pub fn assign_process_handle(&self, _process: *mut c_void) -> Result<(), PlatformError> {
            Ok(())
        }

        pub fn assign_pid(&self, pid: u32) -> Result<(), PlatformError> {
            if let Ok(mut pids) = self.pids.lock()
                && !pids.contains(&pid)
            {
                pids.push(pid);
            }
            Ok(())
        }

        pub fn terminate(&self, _exit_code: u32) -> Result<(), PlatformError> {
            let pids = self
                .pids
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default();
            for pid in pids {
                kill_process_group(pid);
            }
            Ok(())
        }

        pub fn set_process_memory_limit(&self, _bytes: u64) -> Result<(), PlatformError> {
            // Giới hạn bộ nhớ trên Linux guest do cgroup của phiên đảm nhiệm (ADR-G7-004).
            Ok(())
        }

        pub fn active_processes(&self) -> Result<u32, PlatformError> {
            let pids = self
                .pids
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default();
            let count = pids
                .into_iter()
                .filter(|&pid| is_process_alive(pid))
                .count();
            Ok(count as u32)
        }

        pub fn is_member(&self, pid: u32) -> Result<bool, PlatformError> {
            let member = self
                .pids
                .lock()
                .map(|guard| guard.contains(&pid))
                .unwrap_or(false);
            Ok(member)
        }
    }

    pub struct SpawnedProcess {
        pub pid: u32,
        child: Mutex<Child>,
    }

    impl SpawnedProcess {
        pub fn try_wait(&self) -> Result<Option<u32>, PlatformError> {
            let mut child = self
                .child
                .lock()
                .map_err(|_| PlatformError::new("try_wait", None, "mutex poisoned"))?;
            match child.try_wait() {
                Ok(Some(status)) => Ok(Some(exit_status_code(status))),
                Ok(None) => Ok(None),
                Err(error) => Err(PlatformError::new("try_wait", None, error.to_string())),
            }
        }

        pub fn is_running(&self) -> bool {
            matches!(self.try_wait(), Ok(None))
        }

        pub fn terminate(&self, _exit_code: u32) -> Result<(), PlatformError> {
            kill_process_group(self.pid);
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
            Ok(())
        }

        pub fn wait_timeout(&self, timeout_ms: u32) -> Result<Option<u32>, PlatformError> {
            let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
            loop {
                if let Some(code) = self.try_wait()? {
                    return Ok(Some(code));
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn build_command(spec: &CommandSpec, environment: Option<&[(OsString, OsString)]>) -> Command {
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        if let Some(directory) = &spec.current_dir {
            command.current_dir(directory);
        }
        if let Some(vars) = environment {
            command.env_clear();
            for (key, value) in vars {
                command.env(key, value);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
    }

    pub fn spawn_process_in_job(
        spec: &CommandSpec,
        job: &Job,
    ) -> Result<SpawnedProcess, PlatformError> {
        let mut command = build_command(spec, None);
        let child = command
            .spawn()
            .map_err(|error| PlatformError::new("spawn", None, error.to_string()))?;
        let pid = child.id();
        let _ = job.assign_pid(pid);
        Ok(SpawnedProcess {
            pid,
            child: Mutex::new(child),
        })
    }

    impl SpawnedProcess {
        pub fn open(_pid: u32, _program: &std::path::Path) -> Option<Self> {
            None
        }

        pub fn began(&self) -> Option<u64> {
            None
        }
    }

    pub fn spawn_outside_jobs(
        _spec: &CommandSpec,
        _environment: &[(OsString, OsString)],
    ) -> Result<(SpawnedProcess, bool), PlatformError> {
        Err(PlatformError::unsupported("spawn_outside_jobs"))
    }

    pub fn descendant_pids(_root_pid: u32) -> Result<Vec<u32>, PlatformError> {
        Ok(Vec::new())
    }

    pub fn spawn_in_job(spec: &CommandSpec, job: &Job) -> Result<u32, PlatformError> {
        let mut command = build_command(spec, None);
        let child = command
            .spawn()
            .map_err(|error| PlatformError::new("spawn", None, error.to_string()))?;
        let pid = child.id();
        let _ = job.assign_pid(pid);
        Ok(pid)
    }

    fn spawn_piped_impl(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
        pipe_stdin: bool,
    ) -> Result<ChildPipes, PlatformError> {
        let mut command = build_command(spec, environment);
        command
            .stdin(if pipe_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| PlatformError::new("spawn_piped", None, error.to_string()))?;
        let pid = child.id();
        let _ = job.assign_pid(pid);
        #[cfg(unix)]
        let (stdout, stderr, stdin) = {
            use std::os::unix::io::OwnedFd;
            (
                child.stdout.take().map(|s| File::from(OwnedFd::from(s))),
                child.stderr.take().map(|s| File::from(OwnedFd::from(s))),
                child.stdin.take().map(|s| File::from(OwnedFd::from(s))),
            )
        };
        #[cfg(not(unix))]
        let (stdout, stderr, stdin) = (None, None, None);
        Ok(ChildPipes {
            pid,
            child,
            stdout,
            stderr,
            stdin,
        })
    }

    pub fn spawn_in_job_piped(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        spawn_piped_impl(spec, job, environment, false)
    }

    pub fn spawn_in_job_piped_stdin(
        spec: &CommandSpec,
        job: &Job,
        environment: Option<&[(OsString, OsString)]>,
    ) -> Result<ChildPipes, PlatformError> {
        spawn_piped_impl(spec, job, environment, true)
    }

    pub fn is_process_alive(pid: u32) -> bool {
        #[cfg(unix)]
        {
            if let Ok(raw_pid) = std::ffi::c_int::try_from(pid)
                && raw_pid > 0
            {
                // SAFETY: `kill(pid, 0)` chỉ kiểm tra sự tồn tại của tiến trình.
                let rc = unsafe { kill(raw_pid, 0) };
                if rc == 0 {
                    return true;
                }
                return std::io::Error::last_os_error().raw_os_error() == Some(1);
            }
            false
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::spawn_piped_with_token;
pub use imp::{
    ChildPipes, Job, SpawnedProcess, descendant_pids, is_process_alive, spawn_in_job,
    spawn_in_job_piped, spawn_in_job_piped_stdin, spawn_outside_jobs, spawn_process_in_job,
};
