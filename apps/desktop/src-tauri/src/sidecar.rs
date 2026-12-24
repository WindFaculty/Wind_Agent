//! The host process: where its binary lives, how it is spawned inside a Job
//! Object, and how it is stopped within a deadline.

use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::{
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};
#[cfg(windows)]
use windagent_platform::job::{Job, JobLimits};

/// Name of the runtime host next to the desktop executable.
pub(crate) const RUNTIME_HOST_BINARY: &str = "windagent-runtime-host.exe";

/// The runtime host shipped beside this executable.
pub(crate) fn host_executable() -> io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("Desktop executable has no parent directory"))?;
    Ok(directory.join(RUNTIME_HOST_BINARY))
}

/// A spawned host process with its Job Object and stdio pipes.
pub(crate) struct SidecarProcess {
    pub process: ProcessControl,
    pub input: ChildStdin,
    pub output: ChildStdout,
}

/// The child process plus the Job Object that owns its process tree.
pub(crate) struct ProcessControl {
    pub child: Child,
    #[cfg(windows)]
    pub job: Option<Job>,
}

impl ProcessControl {
    /// Waits up to `within` for the process to exit on its own, then closes its
    /// Job Object and kills the process, waiting at most a second more.
    pub(crate) async fn wait_or_terminate(&mut self, within: Duration) {
        if !within.is_zero() && matches!(timeout(within, self.child.wait()).await, Ok(Ok(_))) {
            return;
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate(1);
        }
        let _ = self.child.start_kill();
        let _ = timeout(Duration::from_secs(1), self.child.wait()).await;
    }
}

pub(crate) fn spawn_sidecar(
    executable: &Path,
    launch_args: &[String],
) -> io::Result<SidecarProcess> {
    let mut command = Command::new(executable);
    command
        .args(launch_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    #[cfg(windows)]
    let job = Job::create(JobLimits {
        kill_on_close: true,
        // The machine service outlives the host.
        allow_breakaway: true,
        ..JobLimits::default()
    })
    .ok();

    let mut child = command.spawn()?;

    #[cfg(windows)]
    if let (Some(j), Some(handle)) = (&job, child.raw_handle()) {
        let _ = j.assign_process_handle(handle);
    }

    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("host has no pipes"));
    };
    Ok(SidecarProcess {
        process: ProcessControl {
            child,
            #[cfg(windows)]
            job,
        },
        input,
        output,
    })
}
