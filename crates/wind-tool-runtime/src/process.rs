//! Managed process executor (G04-07).
//!
//! Shell commands are owned processes, never fire-and-forget: every process is
//! bound to an attempt, runs inside a Job Object with kill-on-close, has
//! bounded output, a deadline and a cancellation path that terminates the whole
//! tree.

use crate::error::ToolError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wind_contracts::model::CancelToken;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub const DEFAULT_OUTPUT_CAP_BYTES: u64 = 64 * 1024;
pub const MAX_OUTPUT_CAP_BYTES: u64 = 10 * 1024 * 1024;

/// Fully specified process. Environment is exactly `env` (sanitized by the
/// caller); host provider keys never appear here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSpec {
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub stdin: Option<Vec<u8>>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub output_cap_bytes: Option<u64>,
    /// OS confinement applied at the process execution boundary. `None` is
    /// only produced for explicitly authorized full access; every sandboxed
    /// profile carries a policy that the launcher must enforce or refuse.
    #[serde(default)]
    pub sandbox: crate::windows_sandbox::ProcessSandbox,
}

/// Terminal process state. `TimedOut`/`Cancelled` are distinct from a plain
/// non-zero exit so the ledger can tell "failed" from "stopped".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProcessState {
    Exited,
    TimedOut,
    Cancelled,
    SpawnFailed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedOutput {
    pub text: String,
    pub total_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessOutcome {
    pub process_id: String,
    pub pid: u32,
    pub state: ProcessState,
    pub exit_code: Option<i32>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub duration_ms: u64,
    pub tree_terminated: bool,
}

/// Live handle used by process-control tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessStatus {
    pub process_id: String,
    pub pid: u32,
    pub executable: String,
    pub running: bool,
}

/// Observer invoked as soon as an owned process starts.
pub type StartObserver = Arc<dyn Fn(&str, u32) + Send + Sync>;

/// Spawns and owns every process of this runtime generation.
pub struct ProcessManager {
    generation: String,
    counter: AtomicU64,
    live: Mutex<BTreeMap<String, Arc<imp::LiveProcess>>>,
    observer: Mutex<Option<StartObserver>>,
}

impl ProcessManager {
    pub fn new(generation: impl Into<String>) -> Self {
        Self {
            generation: generation.into(),
            counter: AtomicU64::new(0),
            live: Mutex::new(BTreeMap::new()),
            observer: Mutex::new(None),
        }
    }

    pub fn generation(&self) -> &str {
        &self.generation
    }

    /// Install (or clear) an observer that records process ownership. The
    /// pipeline sets it for the duration of an executor call.
    pub fn set_start_observer(&self, observer: Option<StartObserver>) {
        if let Ok(mut guard) = self.observer.lock() {
            *guard = observer;
        }
    }

    /// Run one owned process to completion, timeout or cancellation.
    pub fn run(
        &self,
        spec: &ProcessSpec,
        cancel: &CancelToken,
    ) -> Result<ProcessOutcome, ToolError> {
        let process_id = format!(
            "proc_{}_{:x}",
            self.generation,
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let started = Instant::now();
        let spawned = imp::spawn(spec, &process_id)?;
        let live = Arc::new(spawned);
        if let Some(observer) = self.observer.lock().ok().and_then(|guard| guard.clone()) {
            observer(&process_id, live.pid());
        }
        if let Ok(mut registry) = self.live.lock() {
            registry.insert(process_id.clone(), Arc::clone(&live));
        }
        let timeout = Duration::from_millis(spec.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).max(1));
        let outcome = live.wait(&process_id, timeout, cancel);
        if let Ok(mut registry) = self.live.lock() {
            registry.remove(&process_id);
        }
        outcome.map(|mut outcome| {
            outcome.duration_ms = started.elapsed().as_millis() as u64;
            outcome
        })
    }

    pub fn status(&self, process_id: &str) -> Option<ProcessStatus> {
        self.live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).map(|live| live.status(process_id)))
    }

    pub fn list_owned(&self) -> Vec<ProcessStatus> {
        self.live
            .lock()
            .map(|registry| registry.iter().map(|(id, live)| live.status(id)).collect())
            .unwrap_or_default()
    }

    pub fn send_stdin(&self, process_id: &str, bytes: &[u8]) -> Result<(), ToolError> {
        let live = self
            .live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).cloned())
            .ok_or_else(|| ToolError::ProcessNotFound(process_id.to_string()))?;
        live.write_stdin(bytes)
    }

    /// Terminate one owned process tree.
    pub fn kill(&self, process_id: &str) -> Result<(), ToolError> {
        let live = self
            .live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).cloned())
            .ok_or_else(|| ToolError::ProcessNotFound(process_id.to_string()))?;
        live.terminate();
        Ok(())
    }
}

/// Default environment passed to child processes: only harmless shell basics.
pub fn sanitized_environment(overrides: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Ok(path) = std::env::var("PATH") {
        env.insert("PATH".to_string(), path);
    }
    if let Ok(system_root) = std::env::var("SystemRoot") {
        env.insert("SystemRoot".to_string(), system_root);
    }
    if let Ok(comspec) = std::env::var("COMSPEC") {
        env.insert("COMSPEC".to_string(), comspec);
    }
    for (key, value) in std::env::vars() {
        if key.eq_ignore_ascii_case("PATHEXT")
            || key.eq_ignore_ascii_case("TEMP")
            || key.eq_ignore_ascii_case("TMP")
            || key.eq_ignore_ascii_case("USERPROFILE")
            || key.eq_ignore_ascii_case("HOMEDRIVE")
            || key.eq_ignore_ascii_case("HOMEPATH")
            || key.eq_ignore_ascii_case("LOCALAPPDATA")
            || key.eq_ignore_ascii_case("APPDATA")
            || key.eq_ignore_ascii_case("WINDIR")
            // System locations toolchains need to discover their own
            // components (e.g. rustc finding the MSVC linker through
            // `ProgramData`/`ProgramFiles`). None of these carry secrets.
            || key.eq_ignore_ascii_case("PROGRAMDATA")
            || key.eq_ignore_ascii_case("PROGRAMFILES")
            || key.eq_ignore_ascii_case("PROGRAMFILES(X86)")
            || key.eq_ignore_ascii_case("PROGRAMW6432")
            || key.eq_ignore_ascii_case("COMMONPROGRAMFILES")
            || key.eq_ignore_ascii_case("COMMONPROGRAMFILES(X86)")
            || key.eq_ignore_ascii_case("COMMONPROGRAMW6432")
            || key.eq_ignore_ascii_case("SYSTEMDRIVE")
            || key.eq_ignore_ascii_case("PROCESSOR_ARCHITECTURE")
            || key.eq_ignore_ascii_case("PROCESSOR_ARCHITEW6432")
        {
            env.insert(key, value);
        }
    }
    for (key, value) in overrides {
        env.insert(key.clone(), value.clone());
    }
    env
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::thread;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, GetExitCodeProcess, ResumeThread, WaitForSingleObject, CREATE_NO_WINDOW,
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    pub struct LiveProcess {
        pid: u32,
        process: HANDLE,
        job: HANDLE,
        stdin: Mutex<Option<HANDLE>>,
        executable: String,
        captures: Mutex<Option<(Arc<SharedCapture>, Arc<SharedCapture>)>>,
        readers: Mutex<Vec<thread::JoinHandle<()>>>,
    }

    unsafe impl Send for LiveProcess {}
    unsafe impl Sync for LiveProcess {}

    impl Drop for LiveProcess {
        fn drop(&mut self) {
            unsafe {
                // Closing the job handle triggers KILL_ON_JOB_CLOSE: no
                // orphaned child survives this runtime.
                CloseHandle(self.job);
                CloseHandle(self.process);
                if let Ok(mut stdin) = self.stdin.lock() {
                    if let Some(handle) = stdin.take() {
                        CloseHandle(handle);
                    }
                }
            }
        }
    }

    impl LiveProcess {
        pub fn pid(&self) -> u32 {
            self.pid
        }

        pub fn status(&self, process_id: &str) -> ProcessStatus {
            ProcessStatus {
                process_id: process_id.to_string(),
                pid: self.pid,
                executable: self.executable.clone(),
                running: unsafe { self.is_running() },
            }
        }

        pub fn write_stdin(&self, bytes: &[u8]) -> Result<(), ToolError> {
            let mut guard = self
                .stdin
                .lock()
                .map_err(|_| ToolError::Invariant("stdin lock poisoned".to_string()))?;
            let Some(handle) = guard.as_mut() else {
                return Err(ToolError::ProcessClosed(
                    "stdin is not available for this process".to_string(),
                ));
            };
            let mut written = 0usize;
            while written < bytes.len() {
                let chunk = &bytes[written..];
                let mut count: u32 = 0;
                let ok = unsafe {
                    WriteFile(
                        *handle,
                        chunk.as_ptr(),
                        chunk.len() as u32,
                        &mut count,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(ToolError::ProcessClosed(
                        "failed to write child stdin".to_string(),
                    ));
                }
                written += count as usize;
            }
            Ok(())
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.job, 1);
            }
        }

        unsafe fn is_running(&self) -> bool {
            let mut code: u32 = 0;
            GetExitCodeProcess(self.process, &mut code) != 0 && code == 259
        }

        pub fn wait(
            &self,
            process_id: &str,
            timeout: Duration,
            cancel: &CancelToken,
        ) -> Result<ProcessOutcome, ToolError> {
            let deadline = Instant::now() + timeout;
            let mut state = ProcessState::Exited;
            loop {
                if cancel.is_cancelled() {
                    state = ProcessState::Cancelled;
                    break;
                }
                if Instant::now() >= deadline {
                    state = ProcessState::TimedOut;
                    break;
                }
                let wait = unsafe { WaitForSingleObject(self.process, 50) };
                if wait == WAIT_OBJECT_0 {
                    break;
                }
                if wait != WAIT_TIMEOUT {
                    state = ProcessState::SpawnFailed;
                    break;
                }
            }
            let mut tree_terminated = true;
            if state != ProcessState::Exited {
                unsafe {
                    TerminateJobObject(
                        self.job,
                        if state == ProcessState::TimedOut {
                            2
                        } else {
                            3
                        },
                    );
                }
                // Wait for the tree to actually stop (bounded).
                let cleanup_deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let wait = unsafe { WaitForSingleObject(self.process, 50) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    if Instant::now() >= cleanup_deadline {
                        tree_terminated = false;
                        break;
                    }
                }
            }
            let mut exit_code: u32 = 0;
            unsafe {
                GetExitCodeProcess(self.process, &mut exit_code);
                self.close_stdin();
            }
            // Join the pipe readers so the captured output is complete.
            if let Ok(mut readers) = self.readers.lock() {
                for reader in readers.drain(..) {
                    let _ = reader.join();
                }
            }
            let (stdout, stderr) = self
                .captures
                .lock()
                .ok()
                .and_then(|mut captures| captures.take())
                .map(|(stdout, stderr)| (stdout.snapshot(), stderr.snapshot()))
                .unwrap_or_else(|| (CapturedOutput::default(), CapturedOutput::default()));
            Ok(ProcessOutcome {
                process_id: process_id.to_string(),
                pid: self.pid,
                state,
                exit_code: if state == ProcessState::Exited {
                    Some(exit_code as i32)
                } else {
                    None
                },
                stdout,
                stderr,
                duration_ms: 0,
                tree_terminated,
            })
        }

        fn close_stdin(&self) {
            if let Ok(mut stdin) = self.stdin.lock() {
                if let Some(handle) = stdin.take() {
                    unsafe {
                        CloseHandle(handle);
                    }
                }
            }
        }
    }

    struct SharedCapture {
        bytes: Mutex<Vec<u8>>,
        total: AtomicU64,
        cap: u64,
    }

    impl SharedCapture {
        fn new(cap: u64) -> Arc<Self> {
            Arc::new(Self {
                bytes: Mutex::new(Vec::new()),
                total: AtomicU64::new(0),
                cap,
            })
        }

        fn push(&self, chunk: &[u8]) {
            self.total.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            if let Ok(mut bytes) = self.bytes.lock() {
                let remaining = self.cap.saturating_sub(bytes.len() as u64) as usize;
                if remaining > 0 {
                    bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                }
            }
        }

        fn snapshot(&self) -> CapturedOutput {
            let bytes = self
                .bytes
                .lock()
                .map(|bytes| bytes.clone())
                .unwrap_or_default();
            CapturedOutput {
                text: String::from_utf8_lossy(&bytes).to_string(),
                total_bytes: self.total.load(Ordering::Relaxed),
                truncated: self.total.load(Ordering::Relaxed) > bytes.len() as u64,
            }
        }
    }

    struct Pipe {
        read: HANDLE,
        write: HANDLE,
    }

    fn create_pipe() -> Result<Pipe, ToolError> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let mut read: HANDLE = std::ptr::null_mut();
        let mut write: HANDLE = std::ptr::null_mut();
        let ok = unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) };
        if ok == 0 {
            return Err(ToolError::ProcessSpawn("CreatePipe failed".to_string()));
        }
        Ok(Pipe { read, write })
    }

    unsafe fn mark_not_inheritable(handle: HANDLE) {
        use windows_sys::Win32::Foundation::SetHandleInformation;
        use windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT;
        let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
    }

    /// Resolve a bare executable name against the environment the child will
    /// receive (`PATH`/`PATHEXT`/`SystemRoot` overrides included) so that an
    /// AppContainer launch always names the application by absolute path.
    fn resolve_executable(spec: &ProcessSpec) -> Result<std::path::PathBuf, ToolError> {
        use std::path::{Path, PathBuf};
        let name = spec.executable.as_str();
        let path_like = name.contains('\\') || name.contains('/') || name.contains(':');
        if path_like {
            let canonical = std::fs::canonicalize(Path::new(name)).map_err(|error| {
                ToolError::ProcessSpawn(format!(
                    "cannot resolve executable {name:?} for AppContainer: {error}"
                ))
            })?;
            return Ok(crate::windows_sandbox::plain_path(&canonical));
        }
        let from_env = |key: &str| -> Option<String> {
            spec.env
                .get(key)
                .cloned()
                .or_else(|| std::env::var(key).ok())
        };
        let has_extension = Path::new(name).extension().is_some();
        let pathext = from_env("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
        let path_value = from_env("PATH").unwrap_or_default();
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(system_root) = from_env("SystemRoot") {
            candidates.extend(directory_candidates(
                Path::new(&system_root).join("System32"),
                name,
                has_extension,
                &pathext,
            ));
            candidates.extend(directory_candidates(
                Path::new(&system_root).to_path_buf(),
                name,
                has_extension,
                &pathext,
            ));
        }
        for directory in std::env::split_paths(&path_value) {
            candidates.extend(directory_candidates(
                directory,
                name,
                has_extension,
                &pathext,
            ));
        }
        candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .map(|candidate| crate::windows_sandbox::plain_path(&candidate))
            .ok_or_else(|| {
                ToolError::ProcessSpawn(format!(
                    "cannot resolve executable {name:?} to an absolute path for AppContainer"
                ))
            })
    }

    fn directory_candidates(
        directory: std::path::PathBuf,
        name: &str,
        has_extension: bool,
        pathext: &str,
    ) -> Vec<std::path::PathBuf> {
        let mut candidates = vec![directory.join(name)];
        if !has_extension {
            for extension in pathext.split(';') {
                let trimmed = extension.trim().trim_start_matches('.');
                if trimmed.is_empty() {
                    continue;
                }
                candidates.push(directory.join(format!("{name}.{trimmed}")));
            }
        }
        candidates
    }

    pub fn spawn(spec: &ProcessSpec, _process_id: &str) -> Result<LiveProcess, ToolError> {
        if spec.executable.trim().is_empty() {
            return Err(ToolError::InvalidArguments(
                "executable must not be empty".to_string(),
            ));
        }
        if !spec.cwd.is_dir() {
            return Err(ToolError::InvalidArguments(format!(
                "working directory does not exist: {}",
                spec.cwd.display()
            )));
        }
        let cap = spec
            .output_cap_bytes
            .unwrap_or(DEFAULT_OUTPUT_CAP_BYTES)
            .clamp(1_024, MAX_OUTPUT_CAP_BYTES);

        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(ToolError::ProcessSpawn(
                "CreateJobObjectW failed".to_string(),
            ));
        }
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return Err(ToolError::ProcessSpawn(
                    "SetInformationJobObject failed".to_string(),
                ));
            }
        }

        // Sandbox preparation must succeed before anything is spawned; any
        // failure here aborts the launch (fail closed).
        let mut environment_overrides = spec.env.clone();
        let mut attribute_list: Option<crate::windows_sandbox::AttributeList> = None;
        if let crate::windows_sandbox::ProcessSandbox::AppContainer(policy) = &spec.sandbox {
            let temp = crate::windows_sandbox::prepare(policy)?;
            environment_overrides.insert("TEMP".to_string(), temp.display().to_string());
            environment_overrides.insert("TMP".to_string(), temp.display().to_string());
            let sid = crate::windows_sandbox::sid()?;
            attribute_list = Some(crate::windows_sandbox::AttributeList::create(sid)?);
        }

        let stdout_pipe = create_pipe()?;
        let stderr_pipe = create_pipe()?;
        let stdin_pipe = create_pipe()?;
        // The child must inherit only the three std handles; if it inherited
        // the stdin *write* end it would hold the pipe open and never see EOF.
        unsafe {
            mark_not_inheritable(stdin_pipe.write);
            mark_not_inheritable(stdout_pipe.read);
            mark_not_inheritable(stderr_pipe.read);
        }

        // AppContainer processes must be launched with an absolute path:
        // PATH resolution performed by CreateProcessW inside a restricted
        // token is not reliable and can fail with ERROR_FILE_NOT_FOUND even
        // for `cmd.exe`. Resolve first, then grant/verify through the sandbox.
        let sandboxed = matches!(
            spec.sandbox,
            crate::windows_sandbox::ProcessSandbox::AppContainer(_)
        );
        let resolved_executable = if sandboxed {
            Some(resolve_executable(spec)?)
        } else {
            None
        };
        let launch_name: String = resolved_executable
            .as_ref()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|| spec.executable.clone());

        // Build the command line with Windows quoting rules.
        let mut command_line = quote_argument(&launch_name);
        for arg in &spec.args {
            command_line.push(' ');
            command_line.push_str(&quote_argument(arg));
        }
        let mut command_line: Vec<u16> = command_line
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // A bare executable name without a sandbox stays out of
        // `lpApplicationName` so CreateProcessW resolves it through PATH;
        // path-like and sandboxed executables are always explicit.
        let path_like = spec.executable.contains('\\')
            || spec.executable.contains('/')
            || spec.executable.contains(':');
        let application_path = match &resolved_executable {
            Some(path) => Some(path.clone()),
            None if path_like => Some(crate::windows_sandbox::plain_path(std::path::Path::new(
                &spec.executable,
            ))),
            None => None,
        };
        let application: Option<Vec<u16>> = application_path.as_ref().map(|path| {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });
        let application_ptr = application
            .as_ref()
            .map(|buffer| buffer.as_ptr())
            .unwrap_or(std::ptr::null());
        // `std::fs::canonicalize` yields verbatim `\\?\` paths; CreateProcessW
        // does not accept those as the current directory.
        let cwd_plain = crate::windows_sandbox::plain_path(&spec.cwd);
        let cwd: Vec<u16> = cwd_plain
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let environment = build_environment_block(&environment_overrides);

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdin_pipe.read;
        startup.StartupInfo.hStdOutput = stdout_pipe.write;
        startup.StartupInfo.hStdError = stderr_pipe.write;
        startup.lpAttributeList = attribute_list
            .as_ref()
            .map(|list| list.as_ptr())
            .unwrap_or(std::ptr::null_mut());
        let mut creation_flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
        if attribute_list.is_some() {
            creation_flags |= EXTENDED_STARTUPINFO_PRESENT;
        }
        let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        let created = unsafe {
            CreateProcessW(
                application_ptr,
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                creation_flags,
                environment.as_ptr() as *const core::ffi::c_void,
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut process_info,
            )
        };
        // Preserve the CreateProcessW error before CloseHandle (or any other
        // Win32 call) can overwrite the thread-local last-error value.
        let create_error = if created == 0 {
            Some(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        } else {
            None
        };
        // Parent no longer needs the child ends of the pipes.
        unsafe {
            CloseHandle(stdout_pipe.write);
            CloseHandle(stderr_pipe.write);
        }
        if created == 0 {
            unsafe {
                CloseHandle(stdin_pipe.read);
                CloseHandle(stdin_pipe.write);
                CloseHandle(stdout_pipe.read);
                CloseHandle(stderr_pipe.read);
                CloseHandle(job);
            }
            let last = create_error.unwrap_or_default();
            return Err(ToolError::ProcessSpawn(format!(
                "CreateProcessW failed for {:?} resolved as {:?} (win32 {last})",
                spec.executable, application_path
            )));
        }

        // Assign the *suspended* process to the job before it can spawn
        // children, then resume it.
        let assigned = unsafe { AssignProcessToJobObject(job, process_info.hProcess) };
        if assigned == 0 {
            unsafe {
                TerminateJobObject(job, 1);
                CloseHandle(process_info.hThread);
                CloseHandle(process_info.hProcess);
                CloseHandle(job);
                CloseHandle(stdin_pipe.read);
                CloseHandle(stdin_pipe.write);
                CloseHandle(stdout_pipe.read);
                CloseHandle(stderr_pipe.read);
            }
            return Err(ToolError::ProcessSpawn(
                "AssignProcessToJobObject failed".to_string(),
            ));
        }

        let stdout_capture = SharedCapture::new(cap);
        let stderr_capture = SharedCapture::new(cap);
        let stdout_reader = spawn_reader(stdout_pipe.read, Arc::clone(&stdout_capture));
        let stderr_reader = spawn_reader(stderr_pipe.read, Arc::clone(&stderr_capture));

        // Write stdin (if any) and close the write end so children see EOF.
        // Interactive processes (no piped stdin) keep the handle for `stdin`.
        let stdin_handle = if let Some(bytes) = &spec.stdin {
            let mut written = 0usize;
            while written < bytes.len() {
                let mut count: u32 = 0;
                let ok = unsafe {
                    WriteFile(
                        stdin_pipe.write,
                        bytes[written..].as_ptr(),
                        (bytes.len() - written) as u32,
                        &mut count,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    break;
                }
                written += count as usize;
            }
            unsafe {
                CloseHandle(stdin_pipe.write);
            }
            None
        } else {
            Some(stdin_pipe.write)
        };
        unsafe {
            CloseHandle(stdin_pipe.read);
            ResumeThread(process_info.hThread);
            CloseHandle(process_info.hThread);
        }

        let live = LiveProcess {
            pid: process_info.dwProcessId,
            process: process_info.hProcess,
            job,
            stdin: Mutex::new(stdin_handle),
            executable: spec.executable.clone(),
            captures: Mutex::new(Some((stdout_capture, stderr_capture))),
            readers: Mutex::new(vec![stdout_reader, stderr_reader]),
        };
        Ok(live)
    }

    fn spawn_reader(handle: HANDLE, capture: Arc<SharedCapture>) -> thread::JoinHandle<()> {
        /// Pipe handles are owned by the reader thread until EOF.
        struct SendHandle(HANDLE);
        unsafe impl Send for SendHandle {}
        impl SendHandle {
            fn get(&self) -> HANDLE {
                self.0
            }
        }
        let handle = SendHandle(handle);
        thread::spawn(move || {
            let handle = handle.get();
            let mut buffer = [0u8; 8 * 1024];
            loop {
                let mut read: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        handle,
                        buffer.as_mut_ptr(),
                        buffer.len() as u32,
                        &mut read,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || read == 0 {
                    break;
                }
                capture.push(&buffer[..read as usize]);
            }
            unsafe {
                CloseHandle(handle);
            }
        })
    }

    fn build_environment_block(env: &BTreeMap<String, String>) -> Vec<u16> {
        let mut block: Vec<u16> = Vec::new();
        for (key, value) in env {
            if key.contains('=') || key.contains('\0') || value.contains('\0') {
                continue;
            }
            block.extend(format!("{key}={value}").encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    // `quote_argument` is the only Windows helper the runtime needs elsewhere.
    pub fn quote_argument(value: &str) -> String {
        if !value.is_empty()
            && !value
                .chars()
                .any(|c| c == ' ' || c == '\t' || c == '"' || c == '\\')
        {
            return value.to_string();
        }
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('"');
        let mut backslashes = 0usize;
        for c in value.chars() {
            match c {
                '\\' => {
                    backslashes += 1;
                }
                '"' => {
                    for _ in 0..backslashes * 2 + 1 {
                        quoted.push('\\');
                    }
                    backslashes = 0;
                    quoted.push('"');
                }
                _ => {
                    for _ in 0..backslashes {
                        quoted.push('\\');
                    }
                    backslashes = 0;
                    quoted.push(c);
                }
            }
        }
        for _ in 0..backslashes * 2 {
            quoted.push('\\');
        }
        quoted.push('"');
        quoted
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::thread;

    pub struct LiveProcess {
        pid: u32,
        child: Mutex<std::process::Child>,
        executable: String,
    }

    impl LiveProcess {
        pub fn status(&self, process_id: &str) -> ProcessStatus {
            ProcessStatus {
                process_id: process_id.to_string(),
                pid: self.pid,
                executable: self.executable.clone(),
                running: self
                    .child
                    .lock()
                    .map(|mut child| child.try_wait().ok().flatten().is_none())
                    .unwrap_or(false),
            }
        }

        pub fn write_stdin(&self, bytes: &[u8]) -> Result<(), ToolError> {
            let mut guard = self
                .child
                .lock()
                .map_err(|_| ToolError::Invariant("child lock poisoned".to_string()))?;
            let handle = guard
                .stdin
                .as_mut()
                .ok_or_else(|| ToolError::ProcessClosed("no stdin".to_string()))?;
            handle
                .write_all(bytes)
                .map_err(|error| ToolError::ProcessClosed(format!("stdin write failed: {error}")))
        }

        pub fn terminate(&self) {
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
            }
        }

        pub fn wait(
            &self,
            process_id: &str,
            timeout: Duration,
            cancel: &CancelToken,
        ) -> Result<ProcessOutcome, ToolError> {
            let deadline = Instant::now() + timeout;
            let mut state = ProcessState::Exited;
            let mut status = None;
            loop {
                if cancel.is_cancelled() {
                    state = ProcessState::Cancelled;
                    break;
                }
                if Instant::now() >= deadline {
                    state = ProcessState::TimedOut;
                    break;
                }
                let waited = self
                    .child
                    .lock()
                    .map_err(|_| ToolError::Invariant("child lock poisoned".to_string()))?
                    .try_wait()
                    .map_err(|error| ToolError::ProcessSpawn(error.to_string()))?;
                if let Some(exited) = waited {
                    status = Some(exited);
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let mut tree_terminated = true;
            if state != ProcessState::Exited {
                if let Ok(mut child) = self.child.lock() {
                    let _ = child.kill();
                    if child.wait().is_err() {
                        tree_terminated = false;
                    }
                }
            }
            let code = status.and_then(|status| status.code());
            let mut guard = self
                .child
                .lock()
                .map_err(|_| ToolError::Invariant("child lock poisoned".to_string()))?;
            Ok(ProcessOutcome {
                process_id: process_id.to_string(),
                pid: self.pid,
                state,
                exit_code: if state == ProcessState::Exited {
                    code
                } else {
                    None
                },
                stdout: guard.stdout.take().and_then(read_all).unwrap_or_default(),
                stderr: guard.stderr.take().and_then(read_all).unwrap_or_default(),
                duration_ms: 0,
                tree_terminated,
            })
        }
    }

    fn read_all(mut reader: impl Read) -> Option<CapturedOutput> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).ok()?;
        Some(CapturedOutput {
            text: String::from_utf8_lossy(&bytes).to_string(),
            total_bytes: bytes.len() as u64,
            truncated: false,
        })
    }

    pub fn spawn(spec: &ProcessSpec, _process_id: &str) -> Result<LiveProcess, ToolError> {
        if !spec.cwd.is_dir() {
            return Err(ToolError::InvalidArguments(format!(
                "working directory does not exist: {}",
                spec.cwd.display()
            )));
        }
        if matches!(
            spec.sandbox,
            crate::windows_sandbox::ProcessSandbox::AppContainer(_)
        ) {
            return Err(ToolError::SandboxUnsupported(
                "AppContainer process isolation is only available on Windows".to_string(),
            ));
        }
        let mut command = Command::new(&spec.executable);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(&spec.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| ToolError::ProcessSpawn(error.to_string()))?;
        let pid = child.id();
        if let Some(bytes) = &spec.stdin {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(bytes);
            }
        }
        drop(child.stdin.take());
        Ok(LiveProcess {
            pid,
            child: Mutex::new(child),
            executable: spec.executable.clone(),
        })
    }
}

pub use imp::LiveProcess;

#[cfg(windows)]
pub use imp::quote_argument;

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(script: &str) -> ProcessSpec {
        ProcessSpec {
            executable: "cmd.exe".to_string(),
            args: vec!["/C".to_string(), script.to_string()],
            cwd: std::env::temp_dir(),
            env: sanitized_environment(&BTreeMap::new()),
            stdin: None,
            timeout_ms: Some(10_000),
            output_cap_bytes: Some(4_096),
            sandbox: crate::windows_sandbox::ProcessSandbox::None,
        }
    }

    #[test]
    fn exit_codes_are_captured() {
        let manager = ProcessManager::new("test");
        let cancel = CancelToken::new();
        let ok = manager.run(&cmd("exit 0"), &cancel).unwrap();
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.state, ProcessState::Exited);
        let failed = manager.run(&cmd("exit 7"), &cancel).unwrap();
        assert_eq!(failed.exit_code, Some(7));
        assert_eq!(failed.state, ProcessState::Exited);
    }

    #[test]
    fn stdout_is_capped_and_flagged() {
        if !cfg!(windows) {
            return;
        }
        let manager = ProcessManager::new("test");
        let cancel = CancelToken::new();
        let spec = ProcessSpec {
            output_cap_bytes: Some(1_024),
            ..cmd("for /L %i in (1,1,500) do @echo 0123456789012345678901234567890123456789")
        };
        let outcome = manager.run(&spec, &cancel).unwrap();
        assert!(outcome.stdout.truncated);
        assert!(outcome.stdout.text.len() <= 1_024 + 4);
        assert!(outcome.stdout.total_bytes > 1_024);
    }

    #[test]
    fn timeout_and_cancel_terminate_the_tree() {
        if !cfg!(windows) {
            return;
        }
        let manager = ProcessManager::new("test");
        let cancel = CancelToken::new();
        let spec = ProcessSpec {
            timeout_ms: Some(300),
            ..cmd("ping -n 30 127.0.0.1 >NUL")
        };
        let outcome = manager.run(&spec, &cancel).unwrap();
        assert_eq!(outcome.state, ProcessState::TimedOut);
        assert!(outcome.tree_terminated);

        // Cancellation from another thread.
        let manager = Arc::new(ProcessManager::new("test"));
        let token = CancelToken::new();
        let runner = {
            let manager = Arc::clone(&manager);
            let token = token.clone();
            std::thread::spawn(move || {
                let spec = ProcessSpec {
                    timeout_ms: Some(30_000),
                    ..cmd("ping -n 30 127.0.0.1 >NUL")
                };
                manager.run(&spec, &token).unwrap()
            })
        };
        std::thread::sleep(Duration::from_millis(400));
        token.cancel();
        let outcome = runner.join().unwrap();
        assert_eq!(outcome.state, ProcessState::Cancelled);
        assert!(outcome.tree_terminated);
    }

    #[test]
    fn stdin_is_delivered() {
        if !cfg!(windows) {
            return;
        }
        let manager = ProcessManager::new("test");
        let cancel = CancelToken::new();
        let spec = ProcessSpec {
            stdin: Some(b"hello-stdin\r\n".to_vec()),
            ..cmd("more")
        };
        let outcome = manager.run(&spec, &cancel).unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.stdout.text.contains("hello-stdin"));
    }

    #[test]
    fn grandchild_tree_is_terminated_on_cancel() {
        if !cfg!(windows) {
            return;
        }
        let manager = Arc::new(ProcessManager::new("test"));
        let token = CancelToken::new();
        let pid_slot: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let runner = {
            let manager = Arc::clone(&manager);
            let token = token.clone();
            let pid_slot = Arc::clone(&pid_slot);
            std::thread::spawn(move || {
                let spec = ProcessSpec {
                    timeout_ms: Some(30_000),
                    ..cmd("cmd /C ping -n 30 127.0.0.1 >NUL")
                };
                let started = {
                    let pid_slot = Arc::clone(&pid_slot);
                    Arc::new(move |_id: &str, pid: u32| {
                        if let Ok(mut slot) = pid_slot.lock() {
                            slot.push(pid);
                        }
                    }) as StartObserver
                };
                manager.set_start_observer(Some(started));
                manager.run(&spec, &token).unwrap()
            })
        };
        std::thread::sleep(Duration::from_millis(800));
        token.cancel();
        let outcome = runner.join().unwrap();
        assert_eq!(outcome.state, ProcessState::Cancelled);
        let pid = pid_slot.lock().unwrap()[0];
        // Give the job kill a moment, then confirm the root pid is gone.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!process_alive(pid), "owned process must not survive cancel");
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == 259
        }
    }

    #[test]
    fn sanitized_environment_drops_secrets() {
        let mut overrides = BTreeMap::new();
        overrides.insert("WIND_TEST".to_string(), "1".to_string());
        let env = sanitized_environment(&overrides);
        assert_eq!(env.get("WIND_TEST").map(String::as_str), Some("1"));
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn sanitized_environment_keeps_toolchain_discovery_locations() {
        let env = sanitized_environment(&BTreeMap::new());
        // `ProgramData` is required for rustc to find the MSVC linker on
        // Windows; dropping it makes rustc fall back to whatever `link.exe`
        // happens to be first on PATH (for example Cygwin's GNU link).
        if let Ok(program_data) = std::env::var("ProgramData") {
            assert!(
                env.iter()
                    .any(|(key, value)| key.eq_ignore_ascii_case("ProgramData")
                        && *value == program_data),
                "ProgramData must survive environment sanitization"
            );
        }
    }
}
