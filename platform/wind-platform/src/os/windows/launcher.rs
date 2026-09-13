//! Win32 launcher mechanics: suspends and resumes the child, assigns it to a
//! kill-on-close Job Object before it can spawn children, owns the std pipes
//! and applies the AppContainer security capabilities at the process boundary.

use crate::error::PlatformError;
use crate::os::windows::sandbox::{plain_path, prepare, sid, AttributeList};
use crate::process::{
    CapturedOutput, ProcessOutcome, ProcessSandbox, ProcessSpec, ProcessState, ProcessStatus,
    DEFAULT_OUTPUT_CAP_BYTES, MAX_OUTPUT_CAP_BYTES,
};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wind_kernel::CancellationToken;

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

    pub fn write_stdin(&self, bytes: &[u8]) -> Result<(), PlatformError> {
        let mut guard = self
            .stdin
            .lock()
            .map_err(|_| PlatformError::Invariant("stdin lock poisoned".to_string()))?;
        let Some(handle) = guard.as_mut() else {
            return Err(PlatformError::ProcessClosed(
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
                return Err(PlatformError::ProcessClosed(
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
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, PlatformError> {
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

fn create_pipe() -> Result<Pipe, PlatformError> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    let ok = unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) };
    if ok == 0 {
        return Err(PlatformError::ProcessSpawn("CreatePipe failed".to_string()));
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
fn resolve_executable(spec: &ProcessSpec) -> Result<std::path::PathBuf, PlatformError> {
    use std::path::{Path, PathBuf};
    let name = spec.executable.as_str();
    let path_like = name.contains('\\') || name.contains('/') || name.contains(':');
    if path_like {
        let canonical = std::fs::canonicalize(Path::new(name)).map_err(|error| {
            PlatformError::ProcessSpawn(format!(
                "cannot resolve executable {name:?} for AppContainer: {error}"
            ))
        })?;
        return Ok(plain_path(&canonical));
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
        .map(|candidate| plain_path(&candidate))
        .ok_or_else(|| {
            PlatformError::ProcessSpawn(format!(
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

pub fn spawn(spec: &ProcessSpec, _process_id: &str) -> Result<LiveProcess, PlatformError> {
    if spec.executable.trim().is_empty() {
        return Err(PlatformError::InvalidArguments(
            "executable must not be empty".to_string(),
        ));
    }
    if !spec.cwd.is_dir() {
        return Err(PlatformError::InvalidArguments(format!(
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
        return Err(PlatformError::ProcessSpawn(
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
            return Err(PlatformError::ProcessSpawn(
                "SetInformationJobObject failed".to_string(),
            ));
        }
    }

    // Sandbox preparation must succeed before anything is spawned; any
    // failure here aborts the launch (fail closed).
    let mut environment_overrides = spec.env.clone();
    let mut attribute_list: Option<AttributeList> = None;
    if let ProcessSandbox::AppContainer(policy) = &spec.sandbox {
        let temp = prepare(policy)?;
        environment_overrides.insert("TEMP".to_string(), temp.display().to_string());
        environment_overrides.insert("TMP".to_string(), temp.display().to_string());
        let sid = sid()?;
        attribute_list = Some(AttributeList::create(sid)?);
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
    let sandboxed = matches!(spec.sandbox, ProcessSandbox::AppContainer(_));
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
        None if path_like => Some(plain_path(std::path::Path::new(&spec.executable))),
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
    let cwd_plain = plain_path(&spec.cwd);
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
        return Err(PlatformError::ProcessSpawn(format!(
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
        return Err(PlatformError::ProcessSpawn(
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

fn build_environment_block(env: &std::collections::BTreeMap<String, String>) -> Vec<u16> {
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
