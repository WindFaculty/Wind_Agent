//! Command-line arguments for `wind-host` (no `clap`: the host is deliberately
//! dependency-light and its surface is tiny).

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostArgs {
    pub channel: String,
    pub workspace: PathBuf,
    /// Stop after this many served connections (`None` = run until killed).
    pub max_connections: Option<u64>,
    /// Bounded ceiling on control clients served concurrently (WP03/AC03).
    pub max_concurrent_clients: Option<usize>,
    /// Ignore the ambient environment (provider/config discovery) — used by the
    /// supervisor and tests on machines with unrelated global configuration.
    pub offline: bool,
    /// Explicit host generation; otherwise derived from the start time.
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgError {
    #[error("missing required --{0}")]
    Missing(&'static str),
    #[error("--{0} requires a value")]
    MissingValue(&'static str),
    #[error("unknown argument: {0}")]
    Unknown(String),
    #[error("invalid value for --{0}: {1}")]
    Invalid(&'static str, String),
}

impl HostArgs {
    /// Parse `--flag value` and `--bool` arguments.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, ArgError> {
        let mut channel = None;
        let mut workspace = None;
        let mut max_connections = None;
        let mut max_concurrent_clients = None;
        let mut offline = false;
        let mut generation = None;

        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--channel" => {
                    channel = Some(iter.next().ok_or(ArgError::MissingValue("channel"))?);
                }
                "--workspace" => {
                    workspace = Some(PathBuf::from(
                        iter.next().ok_or(ArgError::MissingValue("workspace"))?,
                    ));
                }
                "--max-connections" => {
                    let raw = iter
                        .next()
                        .ok_or(ArgError::MissingValue("max-connections"))?;
                    max_connections = Some(raw.parse::<u64>().map_err(|error| {
                        ArgError::Invalid("max-connections", error.to_string())
                    })?);
                }
                "--max-clients" => {
                    let raw = iter.next().ok_or(ArgError::MissingValue("max-clients"))?;
                    let parsed = raw
                        .parse::<usize>()
                        .map_err(|error| ArgError::Invalid("max-clients", error.to_string()))?;
                    if parsed == 0 {
                        return Err(ArgError::Invalid(
                            "max-clients",
                            "must be at least 1".to_string(),
                        ));
                    }
                    max_concurrent_clients = Some(parsed);
                }
                "--generation" => {
                    let raw = iter.next().ok_or(ArgError::MissingValue("generation"))?;
                    generation = Some(
                        raw.parse::<u64>()
                            .map_err(|error| ArgError::Invalid("generation", error.to_string()))?,
                    );
                }
                "--offline" => offline = true,
                other => return Err(ArgError::Unknown(other.to_string())),
            }
        }

        Ok(Self {
            channel: channel.ok_or(ArgError::Missing("channel"))?,
            workspace: workspace.ok_or(ArgError::Missing("workspace"))?,
            max_connections,
            max_concurrent_clients,
            offline,
            generation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_required_and_optional_flags() {
        let parsed = HostArgs::parse(args(&[
            "--channel",
            "default",
            "--workspace",
            "C:/ws",
            "--max-connections",
            "3",
            "--offline",
        ]))
        .unwrap();
        assert_eq!(parsed.channel, "default");
        assert_eq!(parsed.workspace, PathBuf::from("C:/ws"));
        assert_eq!(parsed.max_connections, Some(3));
        assert!(parsed.offline);
    }

    #[test]
    fn missing_required_and_unknown_are_rejected() {
        assert_eq!(
            HostArgs::parse(args(&["--workspace", "C:/ws"])),
            Err(ArgError::Missing("channel"))
        );
        assert!(matches!(
            HostArgs::parse(args(&["--channel", "x", "--workspace", "y", "--nope"])),
            Err(ArgError::Unknown(_))
        ));
        assert!(matches!(
            HostArgs::parse(args(&["--channel"])),
            Err(ArgError::MissingValue("channel"))
        ));
    }

    #[test]
    fn parses_bounded_concurrency_and_rejects_zero() {
        let parsed = HostArgs::parse(args(&[
            "--channel",
            "default",
            "--workspace",
            "C:/ws",
            "--max-clients",
            "12",
        ]))
        .unwrap();
        assert_eq!(parsed.max_concurrent_clients, Some(12));
        assert!(matches!(
            HostArgs::parse(args(&[
                "--channel",
                "default",
                "--workspace",
                "C:/ws",
                "--max-clients",
                "0",
            ])),
            Err(ArgError::Invalid("max-clients", _))
        ));
    }
}
