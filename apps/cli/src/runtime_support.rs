//! Shared helpers for durable-runtime CLI commands: open the runtime facade,
//! render JSON and map receipts/errors to exit codes.

use crate::exit;
use serde_json::Value;
use std::path::PathBuf;
use wind_runtime::{
    AppError, CommandReceipt, ErrorCode, LoggingMode, ReceiptDisposition, RuntimeOptions,
    WindRuntime,
};

pub struct RuntimeArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
}

/// Exact message rendered by the first-run onboarding (P25, PHASE 4).
pub const NOT_CONFIGURED: &str = "Wind Agent is not configured. Run: wind setup";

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
/// harness that already installed a subscriber falls back to External.
pub fn open_runtime(args: &RuntimeArgs) -> Result<WindRuntime, AppError> {
    let mut options = RuntimeOptions::new(args.workspace_root.clone());
    options.profile = args.profile.clone();
    options.logging_mode = LoggingMode::FromConfig;
    match WindRuntime::open(options) {
        Ok(runtime) => Ok(runtime),
        Err(AppError::Logging(_)) => {
            let mut options = RuntimeOptions::new(args.workspace_root.clone());
            options.profile = args.profile.clone();
            options.logging_mode = LoggingMode::External;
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
        AppError::Workspace(_) | AppError::Session(_) | AppError::Artifact(_) => exit::INTERNAL,
        _ => exit::INTERNAL,
    }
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
        ErrorCode::Cancelled => exit::CANCELLED,
        _ => exit::INTERNAL,
    }
}
