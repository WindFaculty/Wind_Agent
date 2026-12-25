use std::{io, path::PathBuf};
use windagent_runtime_host::{
    base::paths::HostPaths, profile_lock, profile_lock::ProfileLock, state::HostState, stdio,
};
use windagent_types::Profile;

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
    /// `--dev-api <port>`: API v4 on a loopback WebSocket.
    #[cfg(debug_assertions)]
    dev_api: Option<u16>,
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

#[cfg(debug_assertions)]
const DEV_USAGE: &str = "\
  --dev-api <port>     debug builds: serve API v4 on a loopback WebSocket until
                       stdin closes; 0 picks a free port
";
#[cfg(not(debug_assertions))]
const DEV_USAGE: &str = "";

fn parse_args() -> io::Result<CliArgs> {
    let mut profile = Profile::Dev;
    let mut config_dir = None;
    let mut data_dir = None;
    let mut log_dir = None;
    let mut profile_root = None;
    let mut mcp_orch = false;
    #[cfg(debug_assertions)]
    let mut dev_api = None;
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
            #[cfg(debug_assertions)]
            "--dev-api" => {
                profile_flags = true;
                let port = args.next().and_then(|port| port.parse().ok());
                dev_api = Some(port.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid --dev-api port")
                })?);
            }
            "--mcp-orch" => {
                mcp_orch = true;
            }
            "--help" | "-h" => {
                print!("{USAGE}{DEV_USAGE}");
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
        #[cfg(debug_assertions)]
        dev_api,
    })
}

fn main() -> io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let ended = runtime.block_on(run());
    // A read of stdin cannot be cancelled, so waiting for it would keep a
    // stopped host alive until the client closes the pipe.
    runtime.shutdown_background();
    ended
}

async fn run() -> io::Result<()> {
    // Both `ring` and `aws-lc-rs` appear in the workspace dependency graph via
    // transitive crates; install a single default CryptoProvider so rustls TLS
    // (used by Gemini Live WebSockets) never panics on ambiguous providers.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cli = parse_args()?;
    if cli.mcp_orch {
        return match windagent_runtime_host::orchestration::mcp_server::run().await {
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
    let beside = std::env::current_exe()?.parent().map(PathBuf::from);
    let paths = paths.with_programs(beside);
    // Before anything reads the profile: opening the stores already takes
    // unfinished work for work that a crash left behind.
    let _lock = match ProfileLock::acquire(&paths.data_dir, profile_lock::WAIT).await {
        Ok(lock) => lock,
        Err(error) => {
            if error.kind() == io::ErrorKind::ResourceBusy {
                stdio::refuse(windagent_runtime_host::v4::profile_in_use()).await?;
            }
            return Err(error);
        }
    };
    let state = HostState::new(paths)?;
    // Synchronous readers of the catalogue need the first snapshot before a
    // client asks.
    if let Err(error) = state.gateway.ready().await {
        state.log.log(
            "gateway_initial_snapshot_failed",
            serde_json::json!({ "error": error.message }),
        );
    }
    #[cfg(debug_assertions)]
    if let Some(port) = cli.dev_api {
        return windagent_runtime_host::v4::dev::serve(state, port).await;
    }
    stdio::serve(state).await
}
