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
}

fn parse_args() -> io::Result<CliArgs> {
    let mut profile = Profile::Dev;
    let mut config_dir = None;
    let mut data_dir = None;
    let mut log_dir = None;

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--profile" => {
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
                config_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --config-dir value")
                })?));
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --data-dir value")
                })?));
            }
            "--log-dir" => {
                log_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing --log-dir value")
                })?));
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown flag: {other}"),
                ));
            }
        }
    }

    Ok(CliArgs {
        profile,
        config_dir,
        data_dir,
        log_dir,
    })
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let cli = parse_args()?;
    let paths = match (cli.config_dir, cli.data_dir, cli.log_dir) {
        (Some(config), Some(data), Some(log)) => HostPaths::new(cli.profile, config, data, log)?,
        (None, None, None) => HostPaths::for_system_profile(cli.profile)?,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--config-dir, --data-dir, and --log-dir must all be provided together",
            ));
        }
    };
    let runtime = Arc::new(HostRuntime::with_defaults(
        paths,
        Arc::new(WindowsCredentialManagerStore),
    )?);
    serve_stdio(runtime).await
}
