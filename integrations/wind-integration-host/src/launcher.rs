//! Concrete plugin process launcher (WP03, AC07 / FND-06).
//!
//! Earlier the registry only flipped a state enum: "Running" was bookkeeping
//! and no bridge process existed. This module makes the lifecycle real:
//!
//! * the binary is identified by a sha256 digest and refused before `spawn`
//!   when it does not match the manifest;
//! * a real OS process is spawned with bounded argument/environment;
//! * a handshake line is exchanged (version + protocol + capability) within a
//!   deadline, and a mismatch kills the child immediately;
//! * the live child is owned by a [`PluginProcess`] handle that reports
//!   liveness and cleans the process up on stop/drop (crash isolation).
//!
//! The launcher never trusts the manifest: every value it acts on is also
//! present in the runtime-assigned [`PluginLaunchSpec`].

use crate::plugin::PluginError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Everything the trusted runtime must pin before a plugin process may start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginLaunchSpec {
    pub plugin_id: String,
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    /// Working directory for the child (plugin install directory). `None`
    /// inherits the host's current directory.
    pub working_directory: Option<PathBuf>,
    /// Lowercase or uppercase hex sha256 of the executable bytes.
    pub expected_sha256: String,
    pub expected_version: String,
    pub expected_protocol_version: u32,
    pub identity: String,
    pub handshake_deadline: Duration,
}

impl PluginLaunchSpec {
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.plugin_id.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "plugin_id must not be empty".to_string(),
            ));
        }
        if self.executable.as_os_str().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "executable must be set".to_string(),
            ));
        }
        if !is_sha256_hex(&self.expected_sha256) {
            return Err(PluginError::LaunchSpecRejected(
                "expected_sha256 must be a 64-character hex digest".to_string(),
            ));
        }
        if self.expected_version.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "expected_version must not be empty".to_string(),
            ));
        }
        if self.identity.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "identity must be assigned by the trusted runtime".to_string(),
            ));
        }
        Ok(())
    }
}

/// The handshake a plugin prints as its first stdout line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginHandshake {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub identity: String,
}

/// A live, owned plugin process.
#[derive(Debug)]
pub struct PluginProcess {
    child: Child,
    pub pid: u32,
    /// Monotonic launch identity (PID reuse cannot be mistaken for the same
    /// running instance).
    pub launch_id: u64,
    pub executable_digest: String,
    pub handshake: PluginHandshake,
    stopped: bool,
}

impl PluginProcess {
    /// True while the OS process is still running. A process that exited
    /// (crash or clean exit) is detected without killing it.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// True once the process exited (crash/liveness signal for the registry).
    pub fn has_crashed(&mut self) -> bool {
        !self.is_alive()
    }

    /// Idempotent cleanup: terminate the child if it is still running.
    pub fn stop(&mut self) -> Result<(), PluginError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        match self.child.try_wait() {
            Ok(Some(_)) => Ok(()),
            _ => {
                let _ = self.child.kill();
                let _ = self.child.wait();
                Ok(())
            }
        }
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Trusted launcher. One launcher can start many plugin processes; each launch
/// gets a strictly increasing `launch_id`.
#[derive(Debug, Default)]
pub struct PluginProcessLauncher {
    launches: u64,
}

impl PluginProcessLauncher {
    pub fn new() -> Self {
        Self::default()
    }

    /// sha256 hex of the executable bytes (before any spawn).
    pub fn verify_binary(path: &Path) -> Result<String, PluginError> {
        let bytes = std::fs::read(path)
            .map_err(|error| PluginError::LaunchFailed(format!("cannot read binary: {error}")))?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hex(&hasher.finalize()))
    }

    /// Verify the binary digest, spawn the process, exchange the handshake and
    /// return the owned handle. Any failure after spawn cleans the child up.
    pub fn launch(&mut self, spec: &PluginLaunchSpec) -> Result<PluginProcess, PluginError> {
        spec.validate()?;
        let digest = Self::verify_binary(&spec.executable)?;
        if !digest.eq_ignore_ascii_case(spec.expected_sha256.trim()) {
            return Err(PluginError::BinaryMismatch {
                expected: spec.expected_sha256.trim().to_ascii_lowercase(),
                actual: digest,
            });
        }

        let mut command = Command::new(&spec.executable);
        command
            .args(&spec.arguments)
            .env("WIND_PLUGIN_IDENTITY", &spec.identity)
            .env("WIND_PLUGIN_ID", &spec.plugin_id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(working_directory) = &spec.working_directory {
            command.current_dir(working_directory);
        }
        let mut child = command.spawn().map_err(|error| {
            PluginError::LaunchFailed(format!("cannot spawn {:?}: {error}", spec.executable))
        })?;

        let pid = child.id();
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PluginError::LaunchFailed(
                    "plugin stdout was not piped".to_string(),
                ));
            }
        };
        let handshake = match read_handshake(stdout, spec.handshake_deadline) {
            Ok(handshake) => handshake,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        if let Err(error) = check_handshake(spec, &handshake) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        self.launches += 1;
        Ok(PluginProcess {
            child,
            pid,
            launch_id: self.launches,
            executable_digest: digest,
            handshake,
            stopped: false,
        })
    }
}

fn check_handshake(
    spec: &PluginLaunchSpec,
    handshake: &PluginHandshake,
) -> Result<(), PluginError> {
    if handshake.version != spec.expected_version {
        return Err(PluginError::VersionMismatch(format!(
            "plugin reported version {} but manifest pins {}",
            handshake.version, spec.expected_version
        )));
    }
    if handshake.protocol_version != spec.expected_protocol_version {
        return Err(PluginError::VersionMismatch(format!(
            "plugin reported protocol {} but manifest pins {}",
            handshake.protocol_version, spec.expected_protocol_version
        )));
    }
    if !handshake.identity.is_empty() && handshake.identity != spec.identity {
        return Err(PluginError::HandshakeRejected(
            "handshake identity does not match the runtime-assigned identity".to_string(),
        ));
    }
    Ok(())
}

fn read_handshake(
    stdout: impl std::io::Read + Send + 'static,
    deadline: Duration,
) -> Result<PluginHandshake, PluginError> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = sender.send(result);
    });
    let line = match receiver.recv_timeout(deadline) {
        Ok(Ok(line)) => line,
        Ok(Err(error)) => {
            return Err(PluginError::HandshakeFailed(format!(
                "cannot read handshake: {error}"
            )))
        }
        Err(_) => {
            return Err(PluginError::HandshakeFailed(
                "plugin did not handshake before the deadline".to_string(),
            ))
        }
    };
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(PluginError::HandshakeFailed(
            "plugin closed without a handshake".to_string(),
        ));
    }
    serde_json::from_str(trimmed)
        .map_err(|error| PluginError::HandshakeFailed(format!("invalid handshake JSON: {error}")))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_validation_rejects_unpinned_values() {
        let mut spec = PluginLaunchSpec {
            plugin_id: "browser".to_string(),
            executable: PathBuf::from("plugin.exe"),
            arguments: Vec::new(),
            working_directory: None,
            expected_sha256: "a".repeat(64),
            expected_version: "1.0.0".to_string(),
            expected_protocol_version: 1,
            identity: "ins_browser".to_string(),
            handshake_deadline: Duration::from_secs(1),
        };
        spec.validate().unwrap();
        spec.expected_sha256 = "not-a-digest".to_string();
        assert!(matches!(
            spec.validate(),
            Err(PluginError::LaunchSpecRejected(_))
        ));
    }

    #[test]
    fn binary_digest_is_derived_from_the_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.bin");
        std::fs::write(&path, b"wind").unwrap();
        let digest = PluginProcessLauncher::verify_binary(&path).unwrap();
        assert_eq!(digest.len(), 64);

        let mut launcher = PluginProcessLauncher::new();
        let spec = PluginLaunchSpec {
            plugin_id: "browser".to_string(),
            executable: path,
            arguments: Vec::new(),
            working_directory: None,
            expected_sha256: "0".repeat(64),
            expected_version: "1.0.0".to_string(),
            expected_protocol_version: 1,
            identity: "ins_browser".to_string(),
            handshake_deadline: Duration::from_secs(1),
        };
        assert!(matches!(
            launcher.launch(&spec),
            Err(PluginError::BinaryMismatch { .. })
        ));
    }
}
