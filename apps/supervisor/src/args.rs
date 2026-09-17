//! Command-line arguments for `wind-supervisor`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::SupervisorOptions;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorArgs {
    pub channel: String,
    pub workspace: PathBuf,
    pub host_executable: Option<PathBuf>,
    pub max_restarts: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub offline: bool,
    pub max_connections: Option<u64>,
}

impl Default for SupervisorArgs {
    fn default() -> Self {
        Self {
            channel: "default".to_string(),
            workspace: PathBuf::from("."),
            host_executable: None,
            max_restarts: 3,
            base_backoff_ms: 200,
            max_backoff_ms: 5_000,
            offline: false,
            max_connections: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgError {
    #[error("--{0} requires a value")]
    MissingValue(&'static str),
    #[error("unknown argument: {0}")]
    Unknown(String),
    #[error("invalid value for --{0}: {1}")]
    Invalid(&'static str, String),
}

impl SupervisorArgs {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, ArgError> {
        let mut parsed = SupervisorArgs::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--channel" => {
                    parsed.channel = iter.next().ok_or(ArgError::MissingValue("channel"))?;
                }
                "--workspace" => {
                    parsed.workspace =
                        PathBuf::from(iter.next().ok_or(ArgError::MissingValue("workspace"))?);
                }
                "--host" => {
                    parsed.host_executable = Some(PathBuf::from(
                        iter.next().ok_or(ArgError::MissingValue("host"))?,
                    ));
                }
                "--max-restarts" => {
                    parsed.max_restarts = parse_u32(&mut iter, "max-restarts")?;
                }
                "--base-backoff-ms" => {
                    parsed.base_backoff_ms = parse_u64(&mut iter, "base-backoff-ms")?;
                }
                "--max-backoff-ms" => {
                    parsed.max_backoff_ms = parse_u64(&mut iter, "max-backoff-ms")?;
                }
                "--max-connections" => {
                    parsed.max_connections = Some(parse_u64(&mut iter, "max-connections")?);
                }
                "--offline" => parsed.offline = true,
                other => return Err(ArgError::Unknown(other.to_string())),
            }
        }
        Ok(parsed)
    }

    /// Resolve the host executable: explicit `--host`, else the sibling of the
    /// running supervisor.
    pub fn resolve_host_executable(&self) -> Result<PathBuf, ArgError> {
        if let Some(path) = &self.host_executable {
            return Ok(path.clone());
        }
        let current = std::env::current_exe()
            .map_err(|error| ArgError::Invalid("host", error.to_string()))?;
        Ok(sibling_host_path(&current))
    }

    pub fn into_options(self) -> Result<SupervisorOptions, ArgError> {
        let host_executable = self.resolve_host_executable()?;
        Ok(SupervisorOptions {
            channel: self.channel,
            workspace_root: self.workspace,
            host_executable,
            max_restarts: self.max_restarts,
            base_backoff: Duration::from_millis(self.base_backoff_ms),
            max_backoff: Duration::from_millis(self.max_backoff_ms),
            offline: self.offline,
            max_connections: self.max_connections,
        })
    }
}

fn parse_u32(iter: &mut impl Iterator<Item = String>, name: &'static str) -> Result<u32, ArgError> {
    let raw = iter.next().ok_or(ArgError::MissingValue(name))?;
    raw.parse::<u32>()
        .map_err(|error| ArgError::Invalid(name, error.to_string()))
}

fn parse_u64(iter: &mut impl Iterator<Item = String>, name: &'static str) -> Result<u64, ArgError> {
    let raw = iter.next().ok_or(ArgError::MissingValue(name))?;
    raw.parse::<u64>()
        .map_err(|error| ArgError::Invalid(name, error.to_string()))
}

/// `wind-host.exe` next to the supervisor (`wind-host` elsewhere).
pub fn sibling_host_path(supervisor: &Path) -> PathBuf {
    let directory = supervisor.parent().unwrap_or_else(|| Path::new("."));
    #[cfg(windows)]
    {
        directory.join("wind-host.exe")
    }
    #[cfg(not(windows))]
    {
        directory.join("wind-host")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_flags_with_defaults() {
        let parsed = SupervisorArgs::parse(args(&["--channel", "c", "--workspace", "ws"])).unwrap();
        assert_eq!(parsed.channel, "c");
        assert_eq!(parsed.max_restarts, 3);
        assert_eq!(parsed.base_backoff_ms, 200);
    }

    #[test]
    fn rejects_unknown_and_missing_values() {
        assert!(matches!(
            SupervisorArgs::parse(args(&["--bogus"])),
            Err(ArgError::Unknown(_))
        ));
        assert!(matches!(
            SupervisorArgs::parse(args(&["--max-restarts", "abc"])),
            Err(ArgError::Invalid("max-restarts", _))
        ));
        assert!(matches!(
            SupervisorArgs::parse(args(&["--max-restarts"])),
            Err(ArgError::MissingValue("max-restarts"))
        ));
    }

    #[test]
    fn sibling_host_path_is_next_to_the_supervisor() {
        let path = sibling_host_path(Path::new("C:/bin/wind-supervisor.exe"));
        assert_eq!(path.file_stem().unwrap(), "wind-host");
    }
}
