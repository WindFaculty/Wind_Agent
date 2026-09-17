//! `wind router status|health|requests|request|cancel|meta|metrics|prune`
//! (ADR-017 Phase 6/7).
//!
//! Diagnostics for the standalone router service. The CLI is a thin client: it
//! resolves the endpoint from flags or the environment and speaks the REST
//! contract through `wind_runtime::RouterAdmin`. It never opens the durable
//! runtime, and it never prints request payloads, credentials or reasoning.

use crate::exit;
use crate::runtime_support::print_json;
use clap::Subcommand;
use serde_json::json;
use std::collections::BTreeMap;
use wind_runtime::{format_redacted_attempt_report, RequestState, RouterAdmin, RouterClientError};

/// Router service administration subcommands.
#[derive(Debug, Subcommand)]
pub enum RouterCommand {
    /// Check `/health/live` and `/health/ready`.
    Status,
    /// Alias for `status`.
    Health,
    /// List recent logical requests, newest first.
    Requests {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one request's state, attempts and redacted diagnostics.
    Request {
        /// Logical request id (`mreq_…`).
        request_id: String,
    },
    /// Send an idempotent cancel for one request.
    Cancel {
        /// Logical request id (`mreq_…`).
        request_id: String,
    },
    /// Show the service wire API and version (`GET /v1/meta`).
    Meta,
    /// Print the Prometheus metrics text (`GET /metrics`).
    Metrics,
    /// Run the service retention prune over terminal requests.
    Prune,
}

/// Entry point for `wind router …`.
pub fn run(json: bool, url: Option<String>, token: Option<String>, command: RouterCommand) -> i32 {
    let Some((base_url, resolved_token)) = resolve_endpoint(url, token) else {
        eprintln!(
            "[fail] no router service configured; set WIND_ROUTER_URL (or WIND_ROUTER_ADDR) \
             or pass --url"
        );
        return exit::INVALID;
    };
    let admin = match RouterAdmin::new(base_url, resolved_token) {
        Ok(admin) => admin,
        Err(error) => return report_failure(json, &error),
    };
    match command {
        RouterCommand::Status | RouterCommand::Health => status(&admin, json),
        RouterCommand::Requests { limit } => requests(&admin, json, limit),
        RouterCommand::Request { request_id } => request(&admin, json, &request_id),
        RouterCommand::Cancel { request_id } => cancel(&admin, json, &request_id),
        RouterCommand::Meta => meta(&admin, json),
        RouterCommand::Metrics => metrics(&admin, json),
        RouterCommand::Prune => prune(&admin, json),
    }
}

/// Explicit flags win over `WIND_ROUTER_URL`/`WIND_ROUTER_ADDR`/`WIND_ROUTER_TOKEN`.
fn resolve_endpoint(
    url: Option<String>,
    token: Option<String>,
) -> Option<(String, Option<String>)> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let env_endpoint = wind_runtime::resolve_router_endpoint(&env);
    let base_url = url.or_else(|| env_endpoint.as_ref().map(|(url, _)| url.clone()))?;
    let token = token.or_else(|| env_endpoint.and_then(|(_, token)| token));
    Some((base_url, token))
}

fn status(admin: &RouterAdmin, json: bool) -> i32 {
    let live_ok = matches!(admin.health_live(), Ok(true));
    let ready_ok = matches!(admin.health_ready(), Ok(true));
    let healthy = live_ok && ready_ok;
    let meta = admin.meta().ok();
    if json {
        print_json(
            true,
            &json!({
                "base_url": admin.base_url(),
                "liveness": if live_ok { "up" } else { "down" },
                "readiness": if ready_ok { "ready" } else { "not_ready" },
                "status": if healthy { "ok" } else { "unavailable" },
                "api_version": meta.as_ref().map(|meta| meta.api_version),
                "service_version": meta.as_ref().map(|meta| meta.service_version.clone()),
            }),
        );
    } else {
        println!("Router service : {}", admin.base_url());
        println!("  liveness  : {}", if live_ok { "UP" } else { "DOWN" });
        println!(
            "  readiness : {}",
            if ready_ok { "READY" } else { "NOT_READY" }
        );
        if let Some(meta) = &meta {
            println!("  api       : v{}", meta.api_version);
            println!("  version   : {}", meta.service_version);
        }
    }
    if healthy {
        exit::OK
    } else {
        exit::INTERNAL
    }
}

fn meta(admin: &RouterAdmin, json: bool) -> i32 {
    match admin.meta() {
        Ok(meta) => {
            if json {
                print_json(true, &serde_json::to_value(&meta).unwrap_or(json!({})));
            } else {
                println!("API version    : {}", meta.api_version);
                println!("Service version: {}", meta.service_version);
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn metrics(admin: &RouterAdmin, json: bool) -> i32 {
    match admin.metrics() {
        Ok(text) => {
            if json {
                print_json(true, &json!({ "metrics": text }));
            } else {
                print!("{text}");
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn prune(admin: &RouterAdmin, json: bool) -> i32 {
    match admin.prune() {
        Ok(deleted) => {
            if json {
                print_json(true, &json!({ "deleted_requests": deleted }));
            } else {
                println!("[prune] deleted {deleted} terminal request(s)");
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn requests(admin: &RouterAdmin, json: bool, limit: usize) -> i32 {
    match admin.list(limit) {
        Ok(list) => {
            if json {
                print_json(true, &serde_json::to_value(&list).unwrap_or(json!([])));
            } else if list.is_empty() {
                println!("No logical requests.");
            } else {
                println!("Recent logical requests ({}):", list.len());
                for entry in &list {
                    println!(
                        "  {}  state={} attempts={} committed={} last_seq={}",
                        entry.request_id,
                        state_label(entry.state),
                        entry.attempts_count,
                        entry.committed,
                        entry.last_seq,
                    );
                }
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn request(admin: &RouterAdmin, json: bool, request_id: &str) -> i32 {
    match admin.status(request_id) {
        Ok(status) => {
            if json {
                print_json(true, &serde_json::to_value(&status).unwrap_or(json!({})));
            } else {
                println!("Request    : {}", status.request_id);
                println!("State      : {}", state_label(status.state));
                println!("Attempts   : {}", status.attempts_count);
                println!("Committed  : {}", status.committed);
                println!("Last seq   : {}", status.last_seq);
                if let Some(next) = &status.next_eligible_at_utc {
                    println!("Next retry : {next}");
                }
                let report = format_redacted_attempt_report(&status);
                if !report.is_empty() {
                    println!();
                    print!("{report}");
                }
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn cancel(admin: &RouterAdmin, json: bool, request_id: &str) -> i32 {
    match admin.cancel(request_id) {
        Ok(status) => {
            if json {
                print_json(true, &serde_json::to_value(&status).unwrap_or(json!({})));
            } else {
                println!(
                    "[cancel] request {} state={}",
                    status.request_id,
                    state_label(status.state)
                );
            }
            exit::OK
        }
        Err(error) => report_failure(json, &error),
    }
}

fn state_label(state: RequestState) -> &'static str {
    match state {
        RequestState::Queued => "queued",
        RequestState::Running => "running",
        RequestState::WaitingRetry => "waiting_retry",
        RequestState::RecoveryRequired => "recovery_required",
        RequestState::Succeeded => "succeeded",
        RequestState::Failed => "failed",
        RequestState::Cancelled => "cancelled",
        RequestState::Expired => "expired",
    }
}

fn report_failure(json: bool, error: &RouterClientError) -> i32 {
    if json {
        print_json(
            true,
            &json!({"status": "error", "error": error.to_string()}),
        );
    } else {
        eprintln!("[fail] {error}");
    }
    match error {
        RouterClientError::NotFound => exit::INVALID,
        RouterClientError::Conflict | RouterClientError::RetentionDisabled => exit::CONFLICT,
        RouterClientError::InvalidUrl(_)
        | RouterClientError::Decode(_)
        | RouterClientError::ApiMismatch { .. } => exit::INVALID,
        _ => exit::INTERNAL,
    }
}
