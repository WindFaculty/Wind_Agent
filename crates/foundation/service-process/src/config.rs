//! What a host says about a service, and what both sides must agree on.

use std::path::PathBuf;
use std::time::Duration;

use windagent_platform::supervisor::ManagedEnv;

/// When the process runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// From `Service::keep_running` until `Service::stop`.
    Always,
    /// From the first call until nothing has used it for `idle`.
    OnDemand { idle: Duration },
    /// Like [`Self::Always`], but the process lives on when the host ends and
    /// the next host finds it by the file `door`. `inherit` names variables of
    /// the host it gets besides [`ServiceConfig::env`].
    Detached {
        door: PathBuf,
        inherit: &'static [&'static str],
    },
}

#[derive(Clone, Debug)]
pub struct ServiceConfig {
    /// Short and stable, such as `code`.
    pub name: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Added to the few variables every child gets.
    pub env: ManagedEnv,
    pub start: Start,
}

/// The build both sides must share. A service of another build is started again
/// rather than talked to.
#[must_use]
pub fn build_id() -> &'static str {
    match option_env!("WINDAGENT_BUILD_COMMIT") {
        Some(commit) => commit,
        None => concat!("dev-", env!("CARGO_PKG_VERSION")),
    }
}

pub(crate) type Connected = (
    windagent_ipc::Connection,
    tokio::sync::mpsc::UnboundedReceiver<windagent_ipc::Incoming>,
);

pub(crate) fn described(reason: &str, stderr: &str) -> String {
    match stderr.lines().rev().find(|line| !line.trim().is_empty()) {
        Some(last) => format!("{reason}: {}", last.trim()),
        None => reason.to_string(),
    }
}
