//! Starts a service outside the jobs of the host, or finds the one that is
//! still there from before.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windagent_ipc::IpcError;
use windagent_platform::job::{CommandSpec, SpawnedProcess, spawn_outside_jobs};
use windagent_platform::supervisor::{PlatformEnvCredentialResolver, resolve_env_from};

use crate::config::{Connected, ServiceConfig, build_id, described};
use crate::door::{self, Door};

const LOOK_EVERY: Duration = Duration::from_millis(20);
/// How long a service of another build may take to end.
const LEAVE_LIMIT: Duration = Duration::from_secs(5);

/// Ends the process unless the start succeeds.
pub(crate) struct Starting {
    process: Option<SpawnedProcess>,
    /// Set for a process found at work: a host that stops leaves it alone.
    leave: Option<CancellationToken>,
}

impl Starting {
    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(|process| process.pid)
    }

    pub(crate) fn done(mut self) -> Option<Arc<SpawnedProcess>> {
        self.process.take().map(Arc::new)
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let leave = self.leave.as_ref().is_some_and(|stop| stop.is_cancelled());
        if let Some(process) = self.process.take()
            && !leave
        {
            let _ = process.terminate(1);
        }
    }
}

/// Connects to the running service, or starts the program and connects to it.
pub(crate) async fn reach(
    config: &ServiceConfig,
    door: &Path,
    inherit: &[&str],
    stopped: &CancellationToken,
) -> Result<(Connected, Starting), String> {
    if let Some((connected, process)) = find(config, door).await {
        let starting = Starting {
            process: Some(process),
            leave: Some(stopped.clone()),
        };
        return Ok((connected, starting));
    }
    door::clear_log(door);
    let starting = Starting {
        process: Some(launch(config, door, inherit)?),
        leave: None,
    };
    loop {
        if let Some(open) = Door::read(door).filter(|open| Some(open.pid) == starting.pid()) {
            let connected = connect(&open).await.map_err(|error| error.to_string())?;
            return Ok((connected, starting));
        }
        if let Some(process) = &starting.process
            && !process.is_running()
        {
            return Err(reason(process, door));
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// The service that is still running. One of another build, or one that does
/// not let this host in, is ended.
async fn find(config: &ServiceConfig, door: &Path) -> Option<(Connected, SpawnedProcess)> {
    let open = Door::read(door)?;
    let process = SpawnedProcess::open(open.pid, &config.program)?;
    if open.began != process.began() {
        return None;
    }
    match connect(&open).await {
        Ok(connected) => return Some((connected, process)),
        // It leaves by itself when it sees the build of this host.
        Err(IpcError::BuildMismatch { .. }) => ended_within(&process, LEAVE_LIMIT).await,
        Err(_) => ended_within(&process, LEAVE_LIMIT / 5).await,
    }
    if process.is_running() {
        let _ = process.terminate(1);
        ended_within(&process, LEAVE_LIMIT).await;
    }
    None
}

async fn ended_within(process: &SpawnedProcess, limit: Duration) {
    let _ = tokio::time::timeout(limit, ended(process)).await;
}

/// Resolves when the process has ended.
pub(crate) async fn ended(process: &SpawnedProcess) {
    while process.is_running() {
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// Why the process ended.
pub(crate) fn reason(process: &SpawnedProcess, door: &Path) -> String {
    let code = match process.try_wait() {
        Ok(Some(code)) => format!("it ended with code {}", code as i32),
        _ => "it ended".into(),
    };
    described(&code, &door::read_log(door))
}

fn launch(config: &ServiceConfig, door: &Path, inherit: &[&str]) -> Result<SpawnedProcess, String> {
    let mut environment = resolve_env_from(
        std::env::vars_os(),
        &config.env,
        &PlatformEnvCredentialResolver,
    )
    .map_err(|error| error.to_string())?;
    environment.extend(
        inherit
            .iter()
            .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?))),
    );
    let spec = CommandSpec::new(&config.program)
        .args(config.args.iter().cloned())
        .args(["--door".to_string(), door.to_string_lossy().into_owned()]);
    let (process, outside) =
        spawn_outside_jobs(&spec, &environment).map_err(|error| error.to_string())?;
    if !outside {
        door::write_log(door, "started inside the job of its host: it ends with it");
    }
    Ok(process)
}

#[cfg(windows)]
async fn connect(open: &Door) -> Result<Connected, IpcError> {
    /// Another client holds every free instance for a moment.
    const ERROR_PIPE_BUSY: i32 = 231;
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let result = windagent_ipc::PipeClient::connect_bootstrap(&open.pipe, build_id());
        match tokio::time::timeout_at(until.into(), result).await {
            Ok(Err(IpcError::Io(error)))
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < until =>
            {
                tokio::time::sleep(LOOK_EVERY).await;
            }
            Ok(result) => return result,
            Err(_) => return Err(IpcError::Closed),
        }
    }
}

#[cfg(not(windows))]
async fn connect(_open: &Door) -> Result<Connected, IpcError> {
    Err(IpcError::Unsupported("named pipes need Windows".into()))
}
