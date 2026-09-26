//! CLI product contract for `wind` (frozen at P22).
//!
//! Surface: bare `wind` opens the interactive session in the current
//! workspace (`wind chat`), `wind run "..."` is the one-shot entry point,
//! `wind doctor` is the deployment gate and `wind --json ...` is the machine
//! mode. The root command has no positional argument: `wind "task"` stays a
//! usage error until a shorthand is explicitly added after the contract has
//! settled. See `docs/contracts/cli.md`.

#![allow(clippy::result_large_err)]

pub mod commands;
pub mod deps;
pub mod runtime_support;
pub mod workspace;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Exit conventions shared with G02-G04 (`docs/contracts/errors.md` §4; P30
/// freezes the mapping: 0 OK, 2 INVALID, 10 POLICY_DENIED, 11 APPROVAL_PENDING,
/// 12 CANCELLED, 13 VERIFICATION_FAILED, 14 CONFLICT, 20 WORKSPACE_ERROR,
/// 70 INTERNAL).
pub mod exit {
    pub const OK: i32 = 0;
    pub const INVALID: i32 = 2;
    pub const POLICY_DENIED: i32 = 10;
    pub const APPROVAL_PENDING: i32 = 11;
    pub const CANCELLED: i32 = 12;
    pub const VERIFICATION_FAILED: i32 = 13;
    pub const CONFLICT: i32 = 14;
    pub const WORKSPACE_ERROR: i32 = 20;
    pub const INTERNAL: i32 = 70;
}

#[derive(Debug, Parser)]
#[command(
    name = "wind",
    version = concat!(env!("CARGO_PKG_VERSION"), " (protocol 1, schema 1)"),
    about = "WindAgent CLI — interactive coding agent",
    long_about = "WindAgent CLI.\n\nRun `wind` with no arguments to open the interactive agent in the current workspace.\nUse `wind run \"...\"` for a one-shot prompt and `wind doctor` to check the deployment.\nMachine mode: `wind --json <command>`.",
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Verbose debug mode: DEBUG-level logging on stderr and full, redacted
    /// error cause chains (PHASE 13).
    #[arg(long, global = true)]
    pub debug: bool,

    /// Workspace root used for configuration discovery (default: cwd).
    #[arg(long, global = true, value_name = "DIR")]
    pub workspace: Option<PathBuf>,

    /// Configuration profile override.
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,

    /// Defaults to `chat` (interactive) when omitted; there is no positional
    /// root argument by contract (`docs/contracts/cli.md` §1).
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check toolchain, configuration, workspace and schema state (read-only).
    Doctor {
        /// Explain why a provider host or endpoint URL is refused, naming the
        /// way to open the gate (Phase B).
        #[arg(long, value_name = "DOMAIN_OR_URL")]
        why_denied: Option<String>,
    },
    /// First-run setup: configure a provider, model and credential (P25).
    Setup {
        /// Provider name (e.g. openrouter). Default: openrouter.
        #[arg(long, default_value = "openrouter")]
        provider: String,
        /// Default model identifier (e.g. openai/gpt-4o-mini or openrouter/z-ai/glm-5.3-flash).
        #[arg(long)]
        model: Option<String>,
        /// API credential key for the provider.
        #[arg(long)]
        key: Option<String>,
        /// Write shared configuration (the default).
        #[arg(long)]
        global: bool,
        /// Configure only this workspace.
        #[arg(long, conflicts_with = "global")]
        local: bool,
    },
    /// Provider credential management (Windows Credential Manager).
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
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
    /// Session lifecycle, history and durable state (G02).
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Artifact commands (G02).
    Artifact {
        #[command(subcommand)]
        command: ArtifactCommand,
    },
    /// Backup and restore (G02).
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
    /// Chat with the configured model (G03).
    Chat {
        /// Resume an existing session (default: create + start a new one).
        #[arg(long, value_name = "SESSION_ID")]
        session: Option<String>,
    },
    /// Run a coding task, execute tools and verify changes before completing.
    Run {
        /// User prompt text.
        prompt: String,
        /// Resume an existing session (default: create + start a new one).
        #[arg(long, value_name = "SESSION_ID")]
        session: Option<String>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
        /// Demo/fault-injection: cancel the turn after N milliseconds.
        #[arg(long, value_name = "MS")]
        cancel_after_ms: Option<u64>,
        /// Explicit verification command; otherwise inferred from the project.
        #[arg(long, value_name = "COMMAND")]
        verify: Option<String>,
    },
    /// Cancel a non-terminal turn (G03).
    Cancel {
        turn_id: String,
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// List catalog models with capability and pricing metadata (G03).
    Models,
    /// List configured provider instances and credential status (G03).
    Providers {
        #[command(subcommand)]
        command: Option<ProvidersCommand>,
    },
    /// Show durable model usage totals (G03).
    Usage {
        #[arg(long, value_name = "SESSION_ID")]
        session: Option<String>,
    },
    /// Standalone router service administration (ADR-017).
    Router {
        #[command(subcommand)]
        command: commands::router::RouterCommand,
        /// Router service base URL (default: WIND_ROUTER_URL / WIND_ROUTER_ADDR).
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Local router auth token (default: WIND_ROUTER_TOKEN).
        #[arg(long, value_name = "TOKEN")]
        token: Option<String>,
    },
    /// Talk to a running host through the WA03 control plane.
    Control {
        /// Control channel name (the host binds `\\.\pipe\wind-agent-<channel>`).
        #[arg(long, default_value = "default")]
        channel: String,
        #[command(subcommand)]
        command: commands::control::ControlCommand,
    },
    /// List tools enabled in the current profile (G04).
    Tools,
    /// List pending approval requests (G04).
    Approvals,
    /// Approve or deny a pending approval request (G04).
    Approve {
        approval_id: String,
        /// Deny instead of approve.
        #[arg(long)]
        deny: bool,
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Run a coding task through the agent tool loop (G04).
    Task {
        /// Task instruction text.
        prompt: String,
        /// Resume an existing session (default: create + start a new one).
        #[arg(long, value_name = "SESSION_ID")]
        session: Option<String>,
        /// Optional deterministic verification command (e.g. "cargo test").
        #[arg(long, value_name = "COMMAND")]
        verify: Option<String>,
        /// Resume the coding loop after an approval by executing this operation.
        #[arg(long, value_name = "OPERATION_ID")]
        resume_operation: Option<String>,
        /// Turn id required together with --resume-operation.
        #[arg(long, value_name = "TURN_ID")]
        turn: Option<String>,
    },
    /// Architecture dependency checks (maintainer tooling).
    Deps {
        #[command(subcommand)]
        command: DepsCommand,
    },
    /// Durable-runtime maintainer commands (hidden from help).
    #[command(hide = true)]
    Debug {
        #[command(subcommand)]
        command: DebugCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    /// Create a session in the resolved workspace.
    Create {
        /// Session mode: new | existing.
        #[arg(long, default_value = "new")]
        mode: String,
        /// Explicit idempotency key (same key + same payload returns the original result).
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// CREATED -> ACTIVE.
    Start {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// ACTIVE -> PAUSED (durable; restart keeps PAUSED).
    Pause {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// PAUSED -> ACTIVE.
    Resume {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// ACTIVE -> COMPLETED (requires no non-terminal turn).
    Complete {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// ACTIVE/PAUSED -> CANCELLED (terminal).
    Cancel {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// Fork into a new CREATED session with lineage; source is unchanged.
    Fork {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// Stamp archived_at (terminal or paused sessions); history is preserved.
    Archive {
        session_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// Show authoritative session state and durable work.
    Show { session_id: String },
    /// List sessions for the local principal.
    List {
        #[arg(long)]
        all: bool,
    },
    /// Replay durable events after a cursor.
    History {
        session_id: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 1000)]
        limit: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum ArtifactCommand {
    /// Finalize a file as a durable artifact.
    Put {
        #[arg(long, value_name = "SESSION_ID")]
        session: String,
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
        #[arg(long, default_value = "file")]
        kind: String,
        #[arg(long, value_name = "MIME")]
        mime: Option<String>,
        #[arg(long, value_name = "TEXT")]
        provenance: Option<String>,
    },
    /// Verify artifact metadata against the file bytes.
    Inspect { artifact_id: String },
    /// Reconcile incomplete artifacts and report the orphan ledger.
    Scan,
}

#[derive(Debug, Subcommand)]
pub enum BackupCommand {
    /// Create a consistent database + artifact backup.
    Create,
    /// Verify a backup; defaults to the latest under .wind/backups.
    Inspect {
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Restore into a separate runtime root.
    Restore {
        #[arg(long, value_name = "DIR")]
        dir: PathBuf,
        /// Target runtime root (the `.wind` directory to create).
        #[arg(long, value_name = "DIR")]
        target: PathBuf,
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum DebugCommand {
    /// Create a durable turn/task/agent fixture for an ACTIVE session.
    SeedTurn { session_id: String },
    /// Create/load a snapshot and report projection rebuild diagnostics.
    Project {
        session_id: String,
        #[arg(long)]
        create_snapshot: bool,
    },
    /// P31: measure runtime startup latency and report the reused index size.
    Startup,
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
    /// Update a configuration value (e.g. `wind config set model <id>`).
    Set {
        /// Configuration key (supported: `model`).
        key: String,
        /// New value.
        value: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Store a provider credential in Windows Credential Manager.
    Set {
        /// Provider name (e.g. openrouter).
        provider: String,
        /// Credential value; read from stdin (prompt/pipe) when omitted.
        #[arg(long)]
        key: Option<String>,
    },
    /// Show credential status for configured providers (never the value).
    Status,
    /// Remove a provider credential from Windows Credential Manager.
    Remove {
        /// Provider name (e.g. openrouter).
        provider: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProvidersCommand {
    /// Check provider configuration and credential resolution (PHASE 5).
    Check,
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
        /// Architecture debt allowlist (existing violations pass temporarily).
        #[arg(long, value_name = "FILE")]
        debt: Option<PathBuf>,
    },
}

/// Dispatch a parsed CLI invocation and return the process exit code.
pub fn run(cli: Cli) -> i32 {
    // P30: `--debug` installs verbose stderr logging before any command runs so
    // startup diagnostics are captured. It also switches error rendering to
    // full (redacted) cause chains; stdout is never affected.
    runtime_support::configure_debug(cli.debug);

    // P24: resolve the workspace before any command runs. The explicit
    // `--workspace` flag always wins; otherwise discovery starts at the CWD and
    // walks up to the nearest Git root so `wind` works from any subdirectory.
    let workspace_root = workspace::resolve_workspace_root(cli.workspace.clone());

    // P22 contract: bare `wind` is the interactive entry point and delegates
    // to the same code path as `wind chat` (no separate execution engine).
    let coding_interactive = cli.command.is_none();
    let command = cli.command.unwrap_or(Command::Chat { session: None });

    match command {
        Command::Doctor { why_denied } => commands::doctor::run(commands::doctor::DoctorArgs {
            json: cli.json,
            workspace_root,
            profile: cli.profile.clone(),
            why_denied,
        }),
        Command::Setup {
            provider,
            model,
            key,
            global,
            local,
        } => commands::setup::run(commands::setup::SetupArgs {
            json: cli.json,
            workspace_root,
            profile: cli.profile.clone(),
            provider,
            model,
            key,
            global: global || !local,
            debug: cli.debug,
        }),
        Command::Auth { command } => match command {
            AuthCommand::Set { provider, key } => commands::auth::set(
                runtime_support::RuntimeArgs {
                    json: cli.json,
                    workspace_root,
                    profile: cli.profile.clone(),
                    debug: cli.debug,
                },
                provider,
                key,
            ),
            AuthCommand::Status => commands::auth::status(runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            }),
            AuthCommand::Remove { provider } => commands::auth::remove(
                runtime_support::RuntimeArgs {
                    json: cli.json,
                    workspace_root,
                    profile: cli.profile.clone(),
                    debug: cli.debug,
                },
                provider,
            ),
        },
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
            ConfigCommand::Set { key, value } => {
                commands::config::run_set(commands::config::SetArgs {
                    json: cli.json,
                    workspace_root,
                    key,
                    value,
                })
            }
        },
        Command::Schema { command } => match command {
            SchemaCommand::Generate { out } => commands::schema::run_generate(&out, cli.json),
            SchemaCommand::Check { dir } => commands::schema::run_check(&dir, cli.json),
        },
        Command::Session { command } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::session::run(args, split_session_command(command))
        }
        Command::Artifact { command } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::artifact::run(args, split_artifact_command(command))
        }
        Command::Backup { command } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::backup::run(args, split_backup_command(command))
        }
        Command::Chat { session } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::chat(args, session, coding_interactive)
        }
        Command::Run {
            prompt,
            session,
            idempotency_key,
            cancel_after_ms,
            verify,
        } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::run(
                args,
                prompt,
                session,
                idempotency_key,
                cancel_after_ms,
                verify,
            )
        }
        Command::Cancel { turn_id, reason } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::cancel(args, turn_id, reason)
        }
        Command::Models => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::models(args)
        }
        Command::Providers { command } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::providers(args, matches!(command, Some(ProvidersCommand::Check)))
        }
        Command::Usage { session } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::chat::usage(args, session)
        }
        Command::Router {
            command,
            url,
            token,
        } => commands::router::run(cli.json, url, token, command),
        Command::Control { channel, command } => {
            commands::control::run(cli.json, &workspace_root, &channel, command)
        }
        Command::Tools => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::tooling::tools(args)
        }
        Command::Approvals => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::tooling::approvals(args)
        }
        Command::Approve {
            approval_id,
            deny,
            reason,
        } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::tooling::decide(args, approval_id, deny, reason)
        }
        Command::Task {
            prompt,
            session,
            verify,
            resume_operation,
            turn,
        } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::tooling::task(args, prompt, session, verify, resume_operation, turn)
        }
        Command::Deps { command } => match command {
            DepsCommand::Check {
                metadata,
                manifest_dir,
                debt,
            } => commands::deps::run(deps::DepsArgs {
                json: cli.json,
                metadata,
                manifest_dir,
                debt,
            }),
        },
        Command::Debug { command } => {
            let args = runtime_support::RuntimeArgs {
                json: cli.json,
                workspace_root,
                profile: cli.profile.clone(),
                debug: cli.debug,
            };
            commands::debug::run(args, split_debug_command(command))
        }
    }
}

fn split_session_command(command: SessionCommand) -> commands::session::SessionCommand {
    use commands::session::SessionCommand as Inner;
    match command {
        SessionCommand::Create {
            mode,
            idempotency_key,
        } => Inner::Create {
            mode,
            idempotency_key,
        },
        SessionCommand::Start {
            session_id,
            idempotency_key,
        } => Inner::Start {
            session_id,
            idempotency_key,
        },
        SessionCommand::Pause {
            session_id,
            idempotency_key,
        } => Inner::Pause {
            session_id,
            idempotency_key,
        },
        SessionCommand::Resume {
            session_id,
            idempotency_key,
        } => Inner::Resume {
            session_id,
            idempotency_key,
        },
        SessionCommand::Complete {
            session_id,
            idempotency_key,
        } => Inner::Complete {
            session_id,
            idempotency_key,
        },
        SessionCommand::Cancel {
            session_id,
            idempotency_key,
        } => Inner::Cancel {
            session_id,
            idempotency_key,
        },
        SessionCommand::Fork {
            session_id,
            idempotency_key,
        } => Inner::Fork {
            session_id,
            idempotency_key,
        },
        SessionCommand::Archive {
            session_id,
            idempotency_key,
        } => Inner::Archive {
            session_id,
            idempotency_key,
        },
        SessionCommand::Show { session_id } => Inner::Show { session_id },
        SessionCommand::List { all } => Inner::List { all },
        SessionCommand::History {
            session_id,
            after,
            limit,
        } => Inner::History {
            session_id,
            after,
            limit,
        },
    }
}

fn split_artifact_command(command: ArtifactCommand) -> commands::artifact::ArtifactCommand {
    use commands::artifact::ArtifactCommand as Inner;
    match command {
        ArtifactCommand::Put {
            session,
            file,
            kind,
            mime,
            provenance,
        } => Inner::Put {
            session_id: session,
            file,
            kind,
            mime,
            provenance,
        },
        ArtifactCommand::Inspect { artifact_id } => Inner::Inspect { artifact_id },
        ArtifactCommand::Scan => Inner::Scan,
    }
}

fn split_backup_command(command: BackupCommand) -> commands::backup::BackupCommand {
    use commands::backup::BackupCommand as Inner;
    match command {
        BackupCommand::Create => Inner::Create,
        BackupCommand::Inspect { dir } => Inner::Inspect { dir },
        BackupCommand::Restore {
            dir,
            target,
            overwrite,
        } => Inner::Restore {
            dir,
            target,
            overwrite,
        },
    }
}

fn split_debug_command(command: DebugCommand) -> commands::debug::DebugCommand {
    use commands::debug::DebugCommand as Inner;
    match command {
        DebugCommand::SeedTurn { session_id } => Inner::SeedTurn { session_id },
        DebugCommand::Project {
            session_id,
            create_snapshot,
        } => Inner::Project {
            session_id,
            create_snapshot,
        },
        DebugCommand::Startup => Inner::Startup,
    }
}
