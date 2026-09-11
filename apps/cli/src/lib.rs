//! CLI contract for `wind` (G01-07).
//!
//! Only foundation commands exist at G01: `--version`, `doctor`, `config`,
//! `schema` and the maintainer-only `deps` check. Chat/run/exec/agents are
//! intentionally absent until their owners (G02-G04) land.

#![allow(clippy::result_large_err)]

pub mod commands;
pub mod deps;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Exit conventions shared with G02-G04 (`docs/contracts/errors.md` §4).
pub mod exit {
    pub const OK: i32 = 0;
    pub const INVALID: i32 = 2;
    pub const POLICY_DENIED: i32 = 10;
    pub const APPROVAL_PENDING: i32 = 11;
    pub const CANCELLED: i32 = 12;
    pub const VERIFICATION_FAILED: i32 = 13;
    pub const CONFLICT: i32 = 14;
    pub const INTERNAL: i32 = 70;
}

#[derive(Debug, Parser)]
#[command(
    name = "wind",
    version = concat!(env!("CARGO_PKG_VERSION"), " (protocol 1, schema 1)"),
    about = "WindAgent CLI — foundation commands (G01)",
    long_about = None,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Workspace root used for configuration discovery (default: cwd).
    #[arg(long, global = true, value_name = "DIR")]
    pub workspace: Option<PathBuf>,

    /// Configuration profile override.
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check toolchain, configuration, workspace and schema state (read-only).
    Doctor,
    /// Configuration commands.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Contract schema commands (canonical generation).
    Schema {
        #[command(subcommand)]
        command: SchemaCommand,
    },
    /// Architecture dependency checks (maintainer tooling).
    Deps {
        #[command(subcommand)]
        command: DepsCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Validate configuration (resolved workspace config or a single file).
    Check {
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Show the resolved effective configuration (redacted).
    Show {
        #[arg(long)]
        effective: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SchemaCommand {
    /// Regenerate every committed schema artifact.
    Generate {
        #[arg(long, default_value = "schemas", value_name = "DIR")]
        out: PathBuf,
    },
    /// Fail when committed schemas drift from canonical generation.
    Check {
        #[arg(long, default_value = "schemas", value_name = "DIR")]
        dir: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum DepsCommand {
    /// Check forbidden dependency direction and cycles.
    Check {
        /// Read `cargo metadata` JSON from a file instead of invoking cargo.
        #[arg(long, value_name = "FILE")]
        metadata: Option<PathBuf>,
        /// Directory where cargo metadata is invoked from (default: cwd).
        #[arg(long, value_name = "DIR")]
        manifest_dir: Option<PathBuf>,
    },
}

/// Dispatch a parsed CLI invocation and return the process exit code.
pub fn run(cli: Cli) -> i32 {
    let workspace_root = cli
        .workspace
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    match cli.command {
        Command::Doctor => commands::doctor::run(commands::doctor::DoctorArgs {
            json: cli.json,
            workspace_root,
            profile: cli.profile.clone(),
        }),
        Command::Config { command } => match command {
            ConfigCommand::Check { file } => {
                commands::config::run_check(commands::config::CheckArgs {
                    json: cli.json,
                    workspace_root,
                    profile: cli.profile.clone(),
                    file,
                })
            }
            ConfigCommand::Show { effective } => {
                commands::config::run_show(commands::config::ShowArgs {
                    json: cli.json,
                    workspace_root,
                    profile: cli.profile.clone(),
                    effective,
                })
            }
        },
        Command::Schema { command } => match command {
            SchemaCommand::Generate { out } => commands::schema::run_generate(&out, cli.json),
            SchemaCommand::Check { dir } => commands::schema::run_check(&dir, cli.json),
        },
        Command::Deps { command } => match command {
            DepsCommand::Check {
                metadata,
                manifest_dir,
            } => commands::deps::run(deps::DepsArgs {
                json: cli.json,
                metadata,
                manifest_dir,
            }),
        },
    }
}
