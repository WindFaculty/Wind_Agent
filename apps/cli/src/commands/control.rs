//! `wind control ...` — talk to a running host over the control plane
//! (WA03.P3.T4).
//!
//! The CLI is a consumer of the same [`ControlClient`] the desktop shell uses;
//! it never opens storage itself. `--json` emits the machine view.

use crate::exit;
use clap::Subcommand;
use std::path::Path;
use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, PipeOptions, PipeTransport,
};

#[derive(Debug, Subcommand)]
pub enum ControlCommand {
    /// Host health, generation and recovery summary.
    Health,
    /// Create a durable task on the host.
    Create {
        #[arg(long, default_value = "new")]
        mode: String,
        #[arg(long)]
        goal: Option<String>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
    },
    /// List tasks known to the host.
    List {
        #[arg(long)]
        all: bool,
    },
    /// Show one task.
    Status { task_id: String },
    /// CREATED -> ACTIVE.
    Start {
        task_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
    },
    /// ACTIVE -> PAUSED.
    Pause {
        task_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
    },
    /// PAUSED -> ACTIVE.
    Resume {
        task_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
    },
    /// Cancel a task (terminal).
    Cancel {
        task_id: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
    },
    /// Read a consistent snapshot + watermark.
    Snapshot { task_id: String },
    /// Read the event tail after a cursor.
    Tail {
        task_id: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 200)]
        max_events: u64,
    },
    /// Redacted settings view.
    Settings,
    /// Pending approvals / policy view.
    Grants,
    /// Emergency stop: halt mutating dispatch and revoke pending approvals.
    Stop {
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long)]
        reason: Option<String>,
    },
}

pub fn run(json: bool, workspace_root: &Path, channel: &str, command: ControlCommand) -> i32 {
    let transport = match PipeTransport::connect(channel, PipeOptions::default()) {
        Ok(transport) => transport,
        Err(error) => {
            eprintln!("wind control: host is not reachable on channel {channel:?}: {error}");
            return exit::INTERNAL;
        }
    };
    let mut client = ControlClient::new(transport).with_backoff(Backoff::default());
    let workspace = workspace_root.display().to_string();

    let result = match command {
        ControlCommand::Health => client
            .health()
            .map(|health| serde_json::to_value(health).unwrap_or(serde_json::Value::Null)),
        ControlCommand::Create {
            mode,
            goal,
            idempotency_key,
        } => client
            .create_task(&mode, Some(&workspace), goal.as_deref(), &idempotency_key)
            .map(task_value),
        ControlCommand::List { all } => client
            .list_tasks(all)
            .map(|tasks| serde_json::to_value(tasks).unwrap_or(serde_json::Value::Null)),
        ControlCommand::Status { task_id } => client.get_task(&task_id).map(task_value),
        ControlCommand::Start {
            task_id,
            idempotency_key,
        } => client
            .start_task(&task_id, &idempotency_key)
            .map(task_value),
        ControlCommand::Pause {
            task_id,
            idempotency_key,
        } => client
            .pause_task(&task_id, &idempotency_key)
            .map(task_value),
        ControlCommand::Resume {
            task_id,
            idempotency_key,
        } => client
            .resume_task(&task_id, &idempotency_key)
            .map(task_value),
        ControlCommand::Cancel {
            task_id,
            idempotency_key,
        } => client
            .cancel_task(&task_id, &idempotency_key)
            .map(task_value),
        ControlCommand::Snapshot { task_id } => client
            .snapshot(&task_id)
            .map(|snapshot| serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null)),
        ControlCommand::Tail {
            task_id,
            after,
            max_events,
        } => client
            .subscribe(&task_id, after, Some(max_events), None)
            .map(|tail| serde_json::to_value(tail).unwrap_or(serde_json::Value::Null)),
        ControlCommand::Settings => client.settings(),
        ControlCommand::Grants => client.grants(),
        ControlCommand::Stop {
            idempotency_key,
            reason,
        } => client.emergency_stop(reason.as_deref(), &idempotency_key),
    };

    match result {
        Ok(value) => {
            emit(json, &value);
            exit::OK
        }
        Err(error) => report_error(json, &error),
    }
}

fn task_value(task: wind_runtime::control::TaskView) -> serde_json::Value {
    serde_json::to_value(task).unwrap_or(serde_json::Value::Null)
}

fn emit(json: bool, value: &serde_json::Value) {
    if json {
        println!("{value}");
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        );
    }
}

fn report_error(json: bool, error: &ControlClientError) -> i32 {
    let detail = match error {
        ControlClientError::Rejected(runtime_error) => serde_json::json!({
            "code": runtime_error.code.as_str(),
            "message": runtime_error.message_safe,
            "retryable": runtime_error.retryable,
        }),
        other => serde_json::json!({ "code": "CLIENT_ERROR", "message": other.to_string() }),
    };
    if json {
        println!("{detail}");
    } else {
        eprintln!("wind control: {error}");
    }
    match error {
        ControlClientError::HostUnavailable(_) => exit::INTERNAL,
        ControlClientError::Rejected(runtime_error)
            if runtime_error.code == wind_runtime::ErrorCode::Cancelled =>
        {
            exit::CANCELLED
        }
        ControlClientError::Rejected(_) => exit::INVALID,
        _ => exit::INTERNAL,
    }
}
