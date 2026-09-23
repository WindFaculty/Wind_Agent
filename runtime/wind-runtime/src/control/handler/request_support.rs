use super::*;

/// The credential namespace a `credential_*` method addresses. The name is
/// used verbatim as the OS-store entry name, so it must satisfy the secret
/// reference character set before anything is written.
pub(super) fn credential_provider(request: &ControlRequest) -> Result<String, RuntimeError> {
    let provider = request
        .payload
        .get("provider")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "credential method requires a non-empty provider",
            )
        })?;
    let valid = provider.len() <= 128
        && provider
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid {
        return Err(error(
            request,
            ErrorCode::InvalidCommand,
            "provider must be at most 128 characters of [A-Za-z0-9._-]",
        ));
    }
    Ok(provider.to_string())
}

/// The OS-store name a configured reference points at: `secret://name` or a
/// bare name (the default scheme). `env://` references have no OS entry.
pub(super) fn credential_reference_name(reference: &str) -> String {
    if reference.starts_with("env://") {
        return String::new();
    }
    reference
        .strip_prefix("secret://")
        .unwrap_or(reference)
        .to_string()
}

/// Whether `task_create` was explicitly asked to run the coding loop now: a
/// `verify` plan or an `execute: true` flag. Without one, `task_create` only
/// records the task in `CREATED`.
pub(super) fn explicit_execution(request: &ControlRequest) -> bool {
    request.payload.get("verify").is_some()
        || request
            .payload
            .get("execute")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
}

pub(super) fn verify_plan(
    request: &ControlRequest,
) -> Result<Option<(String, Vec<String>)>, RuntimeError> {
    let Some(verify) = request.payload.get("verify") else {
        return Ok(None);
    };
    let command = verify
        .get("command")
        .and_then(|value| value.as_str())
        .filter(|command| !command.trim().is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "verify.command must be a non-empty string",
            )
        })?;
    let args = verify
        .get("args")
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Some((command.to_string(), args)))
}

pub(super) fn to_value<T: serde::Serialize>(
    request: &ControlRequest,
    value: &T,
) -> Result<Value, RuntimeError> {
    serde_json::to_value(value).map_err(|serde| {
        error(
            request,
            ErrorCode::Internal,
            format!("encode failure: {serde}"),
        )
    })
}

pub(super) fn session_id_from_receipt(
    request: &ControlRequest,
    receipt: &CommandReceipt,
) -> Result<SessionId, RuntimeError> {
    if let Some(rejection) = &receipt.error {
        return Err(rejection.clone());
    }
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::Internal,
                "session.create receipt is missing session_id",
            )
        })?;
    SessionId::new(raw).map_err(|id| {
        error(
            request,
            ErrorCode::Internal,
            format!("session.create returned an invalid id: {id}"),
        )
    })
}

pub(super) fn map_app(request: &ControlRequest, app: AppError) -> RuntimeError {
    let correlation = request.request_id.as_str();
    match app {
        AppError::Rejected(error) => error,
        AppError::Storage(storage) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Workspace(wind_workspace::WorkspaceError::Storage(storage)) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Session(wind_session::SessionError::Storage(storage)) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Session(wind_session::SessionError::Domain(domain)) => {
            domain.to_runtime(correlation)
        }
        other => RuntimeError::new(
            ErrorCode::Internal,
            format!("runtime failure: {other}"),
            correlation,
        ),
    }
}

pub(super) fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Durable idempotency store path: `<workspace>/.wind/control/idempotency.json`.
pub(super) fn idempotency_path(workspace_root: &Path) -> PathBuf {
    workspace_root
        .join(".wind")
        .join("control")
        .join("idempotency.json")
}

pub(super) fn load_idempotency(path: &Path) -> BTreeMap<String, IdempotencyRecord> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub(super) fn persist_idempotency(path: &Path, cache: &BTreeMap<String, IdempotencyRecord>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(encoded) = serde_json::to_vec(cache) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, encoded).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}
