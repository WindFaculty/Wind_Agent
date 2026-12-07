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
}

/// A process to start inside a job. Windows-only concept, but the spec is
/// platform-neutral so callers can build it on any host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub current_dir: Option<PathBuf>,
    /// Start without a console window (the M1 sandbox default).
    pub no_window: bool,
}

impl CommandSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            current_dir: None,
            no_window: true,
        }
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
        ffi::{OsStr, c_void},
        mem::size_of,
        os::windows::ffi::OsStrExt,
        path::Path,
        ptr,
    };

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, STILL_ACTIVE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_GLOBALATOMS,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
                JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, GetExitCodeProcess,
                OpenProcess, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SET_QUOTA, PROCESS_TERMINATE, ResumeThread, STARTUPINFOW, TerminateProcess,
            },
        },
    };

    use super::{CommandSpec, JobLimits};
    use crate::error::PlatformError;

    /// A Job Object handle. Kernel job handles are safe to share between threads.
    pub struct Job {
        handle: HANDLE,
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
            let job = Self { handle };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            if limits.kill_on_close {
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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

    /// Start `spec` suspended inside `job` and resume it only after assignment.
    ///
    /// `CreateProcessW` is used directly because `std::process::Command` does not
    /// expose the primary thread handle needed to resume a suspended process.
    // shortcut: no stdio piping or custom environment; extend when tool execution moves onto this helper.
    pub fn spawn_in_job(spec: &CommandSpec, job: &Job) -> Result<u32, PlatformError> {
        let mut command_line = Vec::new();
        quote_arg(spec.program.as_os_str(), &mut command_line);
        for arg in &spec.args {
            command_line.push(u16::from(b' '));
            quote_arg(OsStr::new(arg), &mut command_line);
        }
        command_line.push(0);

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
    use std::ffi::c_void;

    use super::{CommandSpec, JobLimits};
    use crate::error::PlatformError;

    pub struct Job;

    impl Job {
        pub fn create(_limits: JobLimits) -> Result<Self, PlatformError> {
            Ok(Self)
        }

        pub fn assign_process_handle(&self, _process: *mut c_void) -> Result<(), PlatformError> {
            Ok(())
        }

        pub fn assign_pid(&self, _pid: u32) -> Result<(), PlatformError> {
            Ok(())
        }

        pub fn terminate(&self, _exit_code: u32) -> Result<(), PlatformError> {
            Ok(())
        }

        pub fn active_processes(&self) -> Result<u32, PlatformError> {
            Ok(0)
        }
    }

    pub fn spawn_in_job(spec: &CommandSpec, _job: &Job) -> Result<u32, PlatformError> {
        let mut command = std::process::Command::new(&spec.program);
        command.args(&spec.args);
        if let Some(directory) = &spec.current_dir {
            command.current_dir(directory);
        }
        let child = command
            .spawn()
            .map_err(|error| PlatformError::new("spawn", None, error.to_string()))?;
        Ok(child.id())
    }

    pub fn is_process_alive(_pid: u32) -> bool {
        false
    }
}

pub use imp::{Job, is_process_alive, spawn_in_job};
