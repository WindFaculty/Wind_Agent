//! Sandbox capability model.
//!
//! Capabilities are only advertised when the kernel mechanisms that enforce
//! them exist on the machine. Raw probes come from `wind-platform`; this
//! module maps them into the enforceable capability set — the composition
//! root is the only place that knows both sides.

use serde::{Deserialize, Serialize};

/// What this host can actually enforce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxCapabilities {
    pub os: String,
    /// Job objects: owned process trees can be terminated as a unit.
    pub process_tree_job_object: bool,
    /// AppContainer: filesystem/network isolation for spawned processes.
    pub appcontainer: bool,
    /// Network egress can be denied to sandboxed processes.
    pub network_isolation: bool,
    /// Filesystem writes can be confined by the OS (not only by path checks).
    pub filesystem_isolation: bool,
}

impl SandboxCapabilities {
    /// Derive the enforceable set from raw host facts. An AppContainer without
    /// the `internetClient` capability cannot reach the network and confines
    /// filesystem writes, so both isolation flags mirror `appcontainer`.
    pub fn from_host(
        os: impl Into<String>,
        process_tree_job_object: bool,
        appcontainer: bool,
    ) -> Self {
        Self {
            os: os.into(),
            process_tree_job_object,
            appcontainer,
            network_isolation: appcontainer,
            filesystem_isolation: appcontainer,
        }
    }
}
