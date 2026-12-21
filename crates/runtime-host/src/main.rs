use std::{io, path::PathBuf, sync::Arc};
use windagent_protocol::Profile;
use windagent_runtime_host::{
    host::{HostRuntime, serve_stdio},
    memory::HostPaths,
    win32::WindowsCredentialManagerStore,
};

struct CliArgs {
    profile: Profile,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    log_dir: Option<PathBuf>,
    /// Relocates the profile as `<root>/config`, `<root>/data` and
    /// `<root>/logs`. Available in every build; used by the acceptance harness.
    profile_root: Option<PathBuf>,
    /// `--mcp-orch`: run the `windagent-orch` MCP stdio server child mode.
    mcp_orch: bool,
}

const USAGE: &str = "\
windagent-runtime-host --profile dev|production [--config-dir <dir> --data-dir <dir> --log-dir <dir> | --profile-root <dir>]
windagent-runtime-host --mcp-orch

  --profile <name>     dev or production (default: dev)
  --config-dir <dir>   profile config directory
  --data-dir <dir>     profile data directory
  --log-dir <dir>      profile log directory
  --profile-root <dir> relocates the whole profile to <dir>/config,
                       <dir>/data and <dir>/logs; available in every build
  --mcp-orch           run the windagent-orch MCP stdio server (reads
                       WINDAGENT_ORCH_URL and WINDAGENT_ORCH_TOKEN)
  -h, --help           print this help
";

fn parse_args() -> io::Result<CliArgs> {
    let mut profile = Profile::Dev;
    let mut config_dir = None;
    let mut data_dir = None;
    let mut log_dir = None;
    let mut profile_root = None;
    let mut mcp_orch = false;
    let mut profile_flags = false;

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--profile" => {
                profile_flags = true;
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --profile value")
                })?;
                profile = match value.as_str() {
                    "dev" => Profile::Dev,
                    "production" => Profile::Production,
                    other => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("invalid profile: {other}"),
                        ));
                    }
                };
            }
            "--config-dir" => {
                profile_flags = true;
                config_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --config-dir value")
                })?));
            }
            "--data-dir" => {
                profile_flags = true;
                data_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --data-dir value")
                })?));
            }
            "--log-dir" => {
                profile_flags = true;
                log_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --log-dir value")
                })?));
            }
            "--profile-root" => {
                profile_flags = true;
                profile_root = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --profile-root value")
                })?));
            }
            "--mcp-orch" => {
                mcp_orch = true;
            }
            "--help" | "-h" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown flag: {other}"),
                ));
            }
        }
    }
    if mcp_orch && profile_flags {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--mcp-orch cannot be combined with profile flags",
        ));
    }

    Ok(CliArgs {
        profile,
        config_dir,
        data_dir,
        log_dir,
        profile_root,
        mcp_orch,
    })
}

#[tokio::main]
async fn main() -> io::Result<()> {
    // Both `ring` and `aws-lc-rs` appear in the workspace dependency graph via
    // transitive crates; install a single default CryptoProvider so rustls TLS
    // (used by Gemini Live WebSockets) never panics on ambiguous providers.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cli = parse_args()?;
    if cli.mcp_orch {
        return match windagent_runtime_host::mcp::orch_server::run().await {
            Ok(()) => Ok(()),
            Err(error) => {
                eprintln!("windagent-orch: {error}");
                std::process::exit(2);
            }
        };
    }
    let paths = match (cli.config_dir, cli.data_dir, cli.log_dir, cli.profile_root) {
        (Some(config), Some(data), Some(log), None) => {
            HostPaths::new(cli.profile, config, data, log)?
        }
        (None, None, None, Some(root)) => HostPaths::new(
            cli.profile,
            root.join("config"),
            root.join("data"),
            root.join("logs"),
        )?,
        (None, None, None, None) => HostPaths::for_system_profile(cli.profile)?,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--config-dir, --data-dir, and --log-dir must all be provided together, or use --profile-root",
            ));
        }
    };
    let runtime = Arc::new(HostRuntime::with_defaults(
        paths,
        Arc::new(WindowsCredentialManagerStore),
    )?);
    serve_stdio(runtime).await
}
