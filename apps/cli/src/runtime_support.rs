//! Shared helpers for durable-runtime CLI commands: open the runtime facade,
//! render JSON and map receipts/errors to exit codes.

use crate::exit;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use wind_runtime::{
    AppError, CommandReceipt, ErrorCode, LoggingMode, ReceiptDisposition, RuntimeOptions,
    WindRuntime,
};

/// Process-wide `--debug` switch (PHASE 13). Set once at startup by
/// [`configure_debug`]; read by error rendering and runtime opening so the flag
/// does not have to be threaded through every command.
static DEBUG_ENABLED: AtomicBool = AtomicBool::new(false);

pub struct RuntimeArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub debug: bool,
}

/// Exact message rendered by the first-run onboarding (P25, PHASE 4).
pub const NOT_CONFIGURED: &str = "Wind Agent is not configured. Run: wind setup";

/// Enable global debug mode. When `debug` is set, install the verbose
/// (DEBUG-level, stderr) logging stack before any command runs; failure to do
/// so is reported but never fatal.
pub fn configure_debug(debug: bool) {
    DEBUG_ENABLED.store(debug, Ordering::SeqCst);
    if debug {
        if let Err(error) = wind_runtime::init_debug_logging() {
            eprintln!("[debug] could not initialize verbose logging: {error}");
        }
    }
}

/// Whether global debug mode is active for this process.
pub fn debug_enabled() -> bool {
    DEBUG_ENABLED.load(Ordering::SeqCst)
}

/// First-run guard: block `chat`/`run`/`task` until a provider instance and its
/// default credential exist. Returns the exit code to use when not configured.
pub fn ensure_configured(runtime: &WindRuntime, json: bool) -> Option<i32> {
    if runtime.models.is_configured() {
        return None;
    }
    if json {
        print_json(
            true,
            &serde_json::json!({
                "status": "NOT_CONFIGURED",
                "message": NOT_CONFIGURED,
            }),
        );
    } else {
        eprintln!("Wind Agent is not configured.\n\nRun:\n    wind setup");
    }
    Some(exit::INVALID)
}

/// Open the durable runtime. Configuration logging is used when possible; a
/// harness that already installed a subscriber falls back to External. In
/// `--debug` mode the CLI already installed the verbose subscriber, so the
/// runtime must never try to re-initialize it.
pub fn open_runtime(args: &RuntimeArgs) -> Result<WindRuntime, AppError> {
    if !args.debug && !debug_enabled() {
        wind_runtime::init_cli_logging(&args.workspace_root)?;
    }
    let mut options = RuntimeOptions::new(args.workspace_root.clone());
    options.profile = args.profile.clone();
    options.logging_mode = LoggingMode::External;
    // ADR-017 Phase 6: when a router service is configured, the runtime attaches
    // this renderer to `RouterModelPort` and the user sees progress on stderr.
    options.router_progress = Some(std::sync::Arc::new(
        crate::commands::router_progress::CliProgressSink::new(args.json),
    ));
    match WindRuntime::open(options) {
        Ok(runtime) => Ok(runtime),
        Err(AppError::Logging(_)) => {
            let mut options = RuntimeOptions::new(args.workspace_root.clone());
            options.profile = args.profile.clone();
            options.logging_mode = LoggingMode::External;
            options.router_progress = Some(std::sync::Arc::new(
                crate::commands::router_progress::CliProgressSink::new(args.json),
            ));
            WindRuntime::open(options)
        }
        Err(error) => Err(error),
    }
}

pub fn print_json(_json_output: bool, value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

pub fn exit_for_receipt(receipt: &CommandReceipt) -> i32 {
    match receipt.disposition {
        ReceiptDisposition::Accepted | ReceiptDisposition::Duplicate => exit::OK,
        ReceiptDisposition::Conflict => exit::CONFLICT,
        ReceiptDisposition::Rejected => match receipt.error.as_ref().map(|error| error.code) {
            Some(code) => exit_for_code(code),
            None => exit::INVALID,
        },
    }
}

pub fn exit_for_error(error: &AppError) -> i32 {
    match error {
        AppError::Config(_) | AppError::Secrets(_) => exit::INVALID,
        AppError::Rejected(runtime) => exit_for_code(runtime.code),
        AppError::Storage(storage) => {
            if storage.code() == ErrorCode::NotFound {
                exit::INVALID
            } else {
                exit::INTERNAL
            }
        }
        AppError::Workspace(wind_runtime::WorkspaceError::Conflict(_)) => exit::CONFLICT,
        AppError::Workspace(_) => exit::WORKSPACE_ERROR,
        AppError::Session(_) | AppError::Artifact(_) => exit::INTERNAL,
        _ => exit::INTERNAL,
    }
}

/// Human, actionable rendering of an application error (PHASE 12).
///
/// Default mode gives a concise message with a next step where the failure is
/// recoverable (configuration, credentials, provider reachability). `--debug`
/// appends the full `source()` chain for diagnosis. Secret material is never
/// included: error messages are already redacted before they reach this layer.
pub fn render_error(error: &AppError) -> String {
    let mut text = actionable_message(error);
    if debug_enabled() {
        let mut source = std::error::Error::source(error);
        while let Some(cause) = source {
            text.push_str(&format!("\n  caused by: {cause}"));
            source = cause.source();
        }
    }
    text
}

/// Actionable first line(s) for a failure. The underlying error is always kept
/// so machine-mode fields and existing diagnostics stay intact.
fn actionable_message(error: &AppError) -> String {
    match error {
        AppError::Config(_) => format!(
            "{error}\n\nCheck the configuration, then retry:\n    wind config check\n    wind setup"
        ),
        AppError::Secrets(_) => format!(
            "{error}\n\nRun:\n    wind auth set <provider>"
        ),
        AppError::Rejected(runtime) => match runtime.code {
            ErrorCode::ProviderAuthentication => {
                "Provider authentication failed.\n\nRun:\n    wind auth set <provider>".to_string()
            }
            ErrorCode::ProviderTimeout | ErrorCode::ProviderConnection => format!(
                "The provider could not be reached.\n\nCheck your network and provider settings, then retry.\n({error})"
            ),
            ErrorCode::ProviderRateLimited => format!(
                "The provider rate-limited the request.\n\nWait a moment and retry.\n({error})"
            ),
            _ => error.to_string(),
        },
        _ => error.to_string(),
    }
}

/// Render and return the exit code for a failure. This is the single place that
/// decides how an error reaches the user, so `--debug` behavior is consistent
/// across every command.
pub fn report_error(json: bool, error: &AppError) -> i32 {
    let message = render_error(error);
    if json {
        print_json(
            true,
            &serde_json::json!({"status": "error", "error": message}),
        );
    } else {
        eprintln!("[fail] {message}");
    }
    exit_for_error(error)
}

fn exit_for_code(code: ErrorCode) -> i32 {
    match code {
        ErrorCode::InvalidCommand | ErrorCode::NotFound | ErrorCode::CapabilityUnsupported => {
            exit::INVALID
        }
        ErrorCode::InvalidTransition
        | ErrorCode::TurnAlreadyActive
        | ErrorCode::SessionTerminal
        | ErrorCode::TaskAlreadyClaimed
        | ErrorCode::VersionConflict
        | ErrorCode::IdempotencyPayloadMismatch
        | ErrorCode::PreconditionMismatch => exit::CONFLICT,
        ErrorCode::PolicyDenied | ErrorCode::ApprovalDenied => exit::POLICY_DENIED,
        // `docs/contracts/cli.md` §exit: an expired approval is pending again,
        // so automation re-requests it instead of treating it as a denial.
        ErrorCode::ApprovalExpired => exit::APPROVAL_PENDING,
        ErrorCode::PathOutsideWorkspace => exit::WORKSPACE_ERROR,
        ErrorCode::Cancelled => exit::CANCELLED,
        ErrorCode::ProviderAuthentication => exit::INVALID,
        _ => exit::INTERNAL,
    }
}
