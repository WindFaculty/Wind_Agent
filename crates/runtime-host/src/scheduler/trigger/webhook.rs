//! Local loopback GitHub webhook listener (PH20 · TASK-ORCH-020).
//!
//! Only loopback binds are accepted; every delivery must carry a valid
//! `X-Hub-Signature-256` HMAC-SHA256 over the raw body using the trigger's
//! secret from the credential store. Body size and rate limits are enforced
//! before any Run is created.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, response::IntoResponse};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::{OrchTrigger, TriggerId, WebhookConfig, WorkspaceId};

use super::hmac;
use super::run;
use super::store;
use super::template::{self, RawEvent};
use crate::state::HostState;

pub(crate) const WEBHOOK_MAX_BODY_BYTES: usize = 1024 * 1024;
pub(crate) const WEBHOOK_INVALID_RATE_LIMIT_PER_MIN: u64 = 120;

/// Validates the configured webhook bind address: only `127.0.0.1` or `::1`.
pub(crate) fn parse_webhook_bind(bind: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = bind
        .trim()
        .parse()
        .map_err(|_| "webhook_bind phải là IP loopback 127.0.0.1 hoặc ::1".to_string())?;
    if !windagent_policy::net::is_loopback_address(ip) {
        return Err("webhook_bind chỉ được là 127.0.0.1 hoặc ::1".to_string());
    }
    Ok(ip)
}

#[derive(Default)]
struct RateLimiterInner {
    valid: HashMap<String, VecDeque<Instant>>,
    invalid: VecDeque<Instant>,
}

/// In-memory sliding-window rate limiter for webhook deliveries.
#[derive(Default)]
pub(crate) struct WebhookRateLimiter {
    inner: Mutex<RateLimiterInner>,
}

impl WebhookRateLimiter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RateLimiterInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// `true` when another invalid-signature attempt is allowed (does not
    /// record; call [`Self::record_invalid`] on failure).
    pub(crate) fn invalid_allowed(&self, limit: u64) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        prune(&mut inner.invalid, now);
        (inner.invalid.len() as u64) < limit.max(1)
    }

    pub(crate) fn record_invalid(&self) {
        let mut inner = self.lock();
        inner.invalid.push_back(Instant::now());
    }

    /// Records and checks one authenticated delivery for `trigger_id`.
    pub(crate) fn allow_valid(&self, trigger_id: &str, limit: u64) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let bucket = inner.valid.entry(trigger_id.to_string()).or_default();
        prune(bucket, now);
        if (bucket.len() as u64) >= limit.max(1) {
            return false;
        }
        bucket.push_back(now);
        true
    }
}

fn prune(bucket: &mut VecDeque<Instant>, now: Instant) {
    while bucket
        .front()
        .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
    {
        bucket.pop_front();
    }
}

/// Running webhook listener handle.
pub(crate) struct WebhookServer {
    cancel: CancellationToken,
    task: JoinHandle<()>,
    pub(crate) addr: SocketAddr,
}

impl WebhookServer {
    pub(crate) async fn stop(self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.task).await;
    }
}

#[derive(Clone)]
struct WebhookState {
    host: Arc<HostState>,
    limiter: Arc<WebhookRateLimiter>,
}

/// Starts the loopback webhook listener on `bind:port`.
pub(crate) async fn start_webhook_server(
    host: Arc<HostState>,
    bind: IpAddr,
    port: u16,
    limiter: Arc<WebhookRateLimiter>,
    parent: &CancellationToken,
) -> Result<WebhookServer, String> {
    if !windagent_policy::net::is_loopback_address(bind) {
        return Err("webhook bind must be loopback".to_string());
    }
    let listener = TcpListener::bind(SocketAddr::new(bind, port))
        .await
        .map_err(|error| format!("cannot bind webhook listener {bind}:{port}: {error}"))?;
    let addr = listener
        .local_addr()
        .map_err(|error| format!("webhook local_addr: {error}"))?;
    let cancel = parent.child_token();
    let shutdown = cancel.clone();
    let app = Router::new()
        .route("/webhook/{trigger_id}", post(webhook_handler))
        .layer(DefaultBodyLimit::max(WEBHOOK_MAX_BODY_BYTES))
        .with_state(WebhookState { host, limiter });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await;
    });
    Ok(WebhookServer { cancel, task, addr })
}

fn json_response(status: StatusCode, value: Value) -> (StatusCode, Json<Value>) {
    (status, Json(value))
}

fn error_response(status: StatusCode, error: &str) -> (StatusCode, Json<Value>) {
    json_response(status, json!({ "ok": false, "error": error }))
}

fn content_type_is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
}

async fn webhook_handler(
    State(state): State<WebhookState>,
    Path(trigger_raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> axum::response::Response {
    if !template::valid_trigger_id(&trigger_raw) {
        return error_response(StatusCode::NOT_FOUND, "unknown trigger").into_response();
    }
    let trigger_id = TriggerId::from(trigger_raw);
    let settings = state.host.settings_snapshot();
    if !settings.effective_triggers_enabled() {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "triggers disabled")
            .into_response();
    }
    let invalid_limit = WEBHOOK_INVALID_RATE_LIMIT_PER_MIN;
    if !state.limiter.invalid_allowed(invalid_limit) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            Json(json!({ "ok": false, "error": "rate limited" })),
        )
            .into_response();
    }
    let trigger = match state
        .host
        .scheduler
        .store()
        .with_conn(|conn| store::get_trigger(conn, &trigger_id))
    {
        Ok(Some(trigger)) => trigger,
        Ok(None) => {
            return error_response(StatusCode::NOT_FOUND, "unknown trigger").into_response();
        }
        Err(_) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "store error")
                .into_response();
        }
    };
    let Some(webhook_config) = trigger.webhook.clone() else {
        return error_response(StatusCode::NOT_FOUND, "unknown trigger").into_response();
    };
    if trigger.kind != windagent_protocol::v3::TriggerKind::Webhook || !trigger.enabled {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "trigger disabled").into_response();
    }
    if !content_type_is_json(&headers) {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "content-type must be application/json",
        )
        .into_response();
    }
    let Some(signature) = headers
        .get("x-hub-signature-256")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
    else {
        state.limiter.record_invalid();
        return error_response(StatusCode::UNAUTHORIZED, "invalid signature").into_response();
    };
    let secret = match run::read_trigger_secret(&state.host, &trigger_id) {
        Ok(Some(secret)) => secret,
        Ok(None) => {
            state.host.log.log(
                "trigger_webhook_secret_missing",
                json!({ "trigger_id": trigger_id.as_str() }),
            );
            return error_response(StatusCode::SERVICE_UNAVAILABLE, "webhook secret missing")
                .into_response();
        }
        Err(_) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "secret store error")
                .into_response();
        }
    };
    if !hmac::verify_github_signature(&secret, &body, &signature) {
        state.limiter.record_invalid();
        state.host.log.log(
            "trigger_webhook_auth_failed",
            json!({ "trigger_id": trigger_id.as_str() }),
        );
        return error_response(StatusCode::UNAUTHORIZED, "invalid signature").into_response();
    }
    let limit = settings
        .effective_trigger_settings()
        .webhook_rate_limit_per_min
        .get();
    if !state.limiter.allow_valid(trigger_id.as_str(), limit) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            Json(json!({ "ok": false, "error": "rate limited" })),
        )
            .into_response();
    }
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return error_response(StatusCode::BAD_REQUEST, "invalid JSON body").into_response();
        }
    };
    let workspace_id: Option<WorkspaceId> = state
        .host
        .scheduler
        .store()
        .with_conn(|conn| store::get_trigger_workspace(conn, &trigger_id))
        .ok()
        .flatten();
    let Some(workspace_id) = workspace_id else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "trigger workspace missing",
        )
        .into_response();
    };
    let event_header = headers
        .get("x-github-event")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let raw = match parse_webhook_event(
        &trigger,
        &webhook_config,
        &workspace_id,
        event_header,
        &payload,
    ) {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            return json_response(StatusCode::ACCEPTED, json!({ "ok": true, "ignored": true }))
                .into_response();
        }
        Err(message) => {
            return error_response(StatusCode::BAD_REQUEST, &message).into_response();
        }
    };
    match run::claim_event(&state.host, &trigger, &raw) {
        Ok(run::ClaimOutcome::Duplicate) => {
            return json_response(
                StatusCode::ACCEPTED,
                json!({ "ok": true, "duplicate": true }),
            )
            .into_response();
        }
        Ok(run::ClaimOutcome::Denied) => {
            return json_response(
                StatusCode::ACCEPTED,
                json!({ "ok": true, "ignored": "actor_not_allowed" }),
            )
            .into_response();
        }
        Ok(run::ClaimOutcome::RateLimited) => {
            return json_response(
                StatusCode::ACCEPTED,
                json!({ "ok": true, "ignored": "rate_limited" }),
            )
            .into_response();
        }
        Ok(run::ClaimOutcome::Claimed) => {}
        Err(_) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "claim failed")
                .into_response();
        }
    }
    let details = if raw.event_type == "check_failed" {
        match &raw.ci_run_id {
            Some(run_id) => run::fetch_ci_log(&state.host, &workspace_id, run_id).await,
            None => raw.details.clone(),
        }
    } else {
        raw.details.clone()
    };
    match run::create_run_for_claimed(&state.host, &trigger, &raw.event_id, &raw, details).await {
        Ok(run_id) => json_response(
            StatusCode::ACCEPTED,
            json!({ "ok": true, "run_id": run_id.as_str() }),
        )
        .into_response(),
        Err(_) => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "run creation failed").into_response()
        }
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn nested_string(value: &Value, outer: &str, inner: &str) -> Option<String> {
    value
        .get(outer)
        .and_then(|nested| string_field(nested, inner))
}

fn id_string(value: &Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

fn failed_conclusion(conclusion: &str) -> bool {
    matches!(
        conclusion.to_ascii_lowercase().as_str(),
        "failure" | "cancelled" | "timed_out" | "startup_failure"
    )
}

fn mention_matches(text: &str, login: Option<&str>) -> bool {
    let lower = text.to_ascii_lowercase();
    match login {
        Some(login) => {
            let needle = format!("@{}", login.to_ascii_lowercase());
            let mut from = 0usize;
            while let Some(index) = lower[from..].find(&needle) {
                let start = from + index;
                let after = start + needle.len();
                let boundary_ok = lower[after..]
                    .chars()
                    .next()
                    .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_');
                if boundary_ok {
                    return true;
                }
                from = start + 1;
            }
            false
        }
        None => {
            let bytes = lower.as_bytes();
            bytes.iter().enumerate().any(|(index, byte)| {
                *byte == b'@'
                    && bytes
                        .get(index + 1)
                        .is_some_and(|next| next.is_ascii_alphanumeric())
            })
        }
    }
}

/// Maps a GitHub webhook payload to a normalized event. Returns `Ok(None)`
/// for unsupported/filtered events.
#[allow(clippy::too_many_arguments)]
fn body_mention_event(
    repo: &str,
    kind: &str,
    label: &str,
    number: &str,
    actor: String,
    title_text: &str,
    url: String,
    updated_at: String,
    text: String,
) -> RawEvent {
    let actor_display = if actor.is_empty() {
        "unknown".to_string()
    } else {
        actor.clone()
    };
    RawEvent {
        event_id: format!("mention:{repo}:{kind}:{number}:{updated_at}"),
        event_type: "mention".to_string(),
        actor,
        repo: repo.to_string(),
        title: format!("Mention by {actor_display} on {label} #{number}"),
        url: url.clone(),
        summary: format!("{label} #{number} {title_text} body mentions you ({url})"),
        details: text,
        dedup_key: None,
        ci_run_id: None,
    }
}

pub(crate) fn parse_webhook_event(
    trigger: &OrchTrigger,
    config: &WebhookConfig,
    workspace_id: &WorkspaceId,
    event_header: &str,
    payload: &Value,
) -> Result<Option<RawEvent>, String> {
    let action = string_field(payload, "action").unwrap_or_default();
    let event_key = if action.is_empty() {
        event_header.to_string()
    } else {
        format!("{event_header}.{action}")
    };
    if !config.event_filter.is_empty() && !config.event_filter.iter().any(|key| key == &event_key) {
        return Ok(None);
    }
    let repo = nested_string(payload, "repository", "full_name")
        .or_else(|| string_field(payload, "repo"))
        .unwrap_or_default();
    if !template::valid_repo_slug(&repo) {
        return Err("payload missing valid repository.full_name".to_string());
    }
    let sender = nested_string(payload, "sender", "login").unwrap_or_default();
    let result = match event_header {
        "pull_request" if action == "opened" => {
            let pr = payload.get("pull_request").cloned().unwrap_or(Value::Null);
            let number = id_string(&pr, "number").or_else(|| id_string(payload, "number"));
            let sha = nested_string(&pr, "head", "sha");
            let (Some(number), Some(sha)) = (number, sha) else {
                return Err("pull_request payload missing number/head.sha".to_string());
            };
            let actor = if sender.is_empty() {
                nested_string(&pr, "user", "login").unwrap_or_default()
            } else {
                sender.clone()
            };
            let title = string_field(&pr, "title").unwrap_or_default();
            let url = string_field(&pr, "html_url").unwrap_or_default();
            let body = string_field(&pr, "body").unwrap_or_default();
            if mention_matches(&body, config.mention_login.as_deref()) {
                let author = nested_string(&pr, "user", "login").unwrap_or_else(|| sender.clone());
                let updated_at = string_field(&pr, "updated_at").unwrap_or_default();
                return Ok(Some(body_mention_event(
                    &repo, "pr", "PR", &number, author, &title, url, updated_at, body,
                )));
            }
            Some(RawEvent {
                event_id: format!("pr_opened:{repo}:{number}:{sha}"),
                event_type: "pr_opened".to_string(),
                actor,
                repo: repo.clone(),
                title: format!("PR #{number} {title}"),
                url: url.clone(),
                summary: format!("PR #{number} {title} ({url})"),
                details: body,
                dedup_key: None,
                ci_run_id: None,
            })
        }
        "issues" if action == "opened" || action == "edited" => {
            let issue = payload.get("issue").cloned().unwrap_or(Value::Null);
            let text = string_field(&issue, "body").unwrap_or_default();
            if !mention_matches(&text, config.mention_login.as_deref()) {
                return Ok(None);
            }
            let Some(number) = id_string(&issue, "number") else {
                return Err("issues payload missing number".to_string());
            };
            let author = nested_string(&issue, "user", "login").unwrap_or_else(|| sender.clone());
            let url = string_field(&issue, "html_url").unwrap_or_default();
            let title_text = string_field(&issue, "title").unwrap_or_default();
            let updated_at = string_field(&issue, "updated_at").unwrap_or_default();
            Some(body_mention_event(
                &repo,
                "issue",
                "Issue",
                &number,
                author,
                &title_text,
                url,
                updated_at,
                text,
            ))
        }
        "pull_request" if action == "edited" => {
            let pr = payload.get("pull_request").cloned().unwrap_or(Value::Null);
            let text = string_field(&pr, "body").unwrap_or_default();
            if !mention_matches(&text, config.mention_login.as_deref()) {
                return Ok(None);
            }
            let number = id_string(&pr, "number").or_else(|| id_string(payload, "number"));
            let Some(number) = number else {
                return Err("pull_request payload missing number".to_string());
            };
            let author = nested_string(&pr, "user", "login").unwrap_or_else(|| sender.clone());
            let url = string_field(&pr, "html_url").unwrap_or_default();
            let title_text = string_field(&pr, "title").unwrap_or_default();
            let updated_at = string_field(&pr, "updated_at").unwrap_or_default();
            Some(body_mention_event(
                &repo,
                "pr",
                "PR",
                &number,
                author,
                &title_text,
                url,
                updated_at,
                text,
            ))
        }
        "workflow_run" if action == "completed" => {
            let run = payload.get("workflow_run").cloned().unwrap_or(Value::Null);
            let conclusion = string_field(&run, "conclusion").unwrap_or_default();
            if !failed_conclusion(&conclusion) {
                return Ok(None);
            }
            let Some(run_id) = id_string(&run, "id") else {
                return Err("workflow_run payload missing id".to_string());
            };
            if !template::valid_run_id(&run_id) {
                return Err("workflow_run id is not numeric".to_string());
            }
            let actor = if sender.is_empty() {
                nested_string(&run, "actor", "login").unwrap_or_default()
            } else {
                sender
            };
            let name = string_field(&run, "name")
                .or_else(|| string_field(&run, "display_title"))
                .unwrap_or_else(|| format!("run {run_id}"));
            let branch = string_field(&run, "head_branch").unwrap_or_default();
            let url = string_field(&run, "html_url").unwrap_or_default();
            Some(RawEvent {
                event_id: format!("check_failed:{repo}:{run_id}"),
                event_type: "check_failed".to_string(),
                actor,
                repo: repo.clone(),
                title: format!("CI run {run_id}: {name}"),
                url: url.clone(),
                summary: format!(
                    "Workflow run {run_id} ({name}) branch {branch} conclusion {conclusion} url {url}"
                ),
                details: String::new(),
                dedup_key: Some(run::ci_fix_dedup_key(workspace_id, &run_id)),
                ci_run_id: Some(run_id),
            })
        }
        "check_run" if action == "completed" => {
            let check = payload.get("check_run").cloned().unwrap_or(Value::Null);
            let conclusion = string_field(&check, "conclusion").unwrap_or_default();
            if !failed_conclusion(&conclusion) {
                return Ok(None);
            }
            let Some(check_id) = id_string(&check, "id") else {
                return Err("check_run payload missing id".to_string());
            };
            let actor = if sender.is_empty() {
                nested_string(&check, "app", "slug").unwrap_or_default()
            } else {
                sender
            };
            let name = string_field(&check, "name").unwrap_or_else(|| format!("check {check_id}"));
            let url = string_field(&check, "html_url").unwrap_or_default();
            let output = check.get("output").cloned().unwrap_or(Value::Null);
            let details = [
                string_field(&output, "title"),
                string_field(&output, "summary"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
            Some(RawEvent {
                event_id: format!("check_failed:{repo}:check_run:{check_id}:{conclusion}"),
                event_type: "check_failed".to_string(),
                actor,
                repo: repo.clone(),
                title: format!("Check run {check_id}: {name}"),
                url: url.clone(),
                summary: format!("Check run {check_id} ({name}) conclusion {conclusion} url {url}"),
                details,
                dedup_key: None,
                ci_run_id: None,
            })
        }
        "issue_comment" | "pull_request_review_comment" if action == "created" => {
            let comment = payload.get("comment").cloned().unwrap_or(Value::Null);
            let text = string_field(&comment, "body").unwrap_or_default();
            if !mention_matches(&text, config.mention_login.as_deref()) {
                return Ok(None);
            }
            let Some(comment_id) = id_string(&comment, "id") else {
                return Err("comment payload missing id".to_string());
            };
            let actor = if sender.is_empty() {
                nested_string(&comment, "user", "login").unwrap_or_default()
            } else {
                sender
            };
            let url = string_field(&comment, "html_url").unwrap_or_default();
            let updated_at = string_field(&comment, "updated_at").unwrap_or_default();
            let title = format!("Mention by {actor}");
            Some(RawEvent {
                event_id: format!("mention:{repo}:comment:{comment_id}:{updated_at}"),
                event_type: "mention".to_string(),
                actor,
                repo: repo.clone(),
                title,
                url: url.clone(),
                summary: format!("Comment {comment_id} mentions you ({url})"),
                details: text,
                dedup_key: None,
                ci_run_id: None,
            })
        }
        _ => None,
    };
    let _ = trigger;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::{OrchTrigger, SafeU64, TriggerId, TriggerKind, TriggerTemplate};

    fn sample_trigger() -> OrchTrigger {
        OrchTrigger {
            id: TriggerId::from("wh"),
            name: "Webhook".to_string(),
            enabled: true,
            kind: TriggerKind::Webhook,
            workspace_id: WorkspaceId::from("ws_1"),
            github_poll: None,
            webhook: Some(WebhookConfig::default()),
            template: TriggerTemplate::default(),
            allowed_actors: vec!["alice".to_string()],
            has_secret: false,
            created_ms: SafeU64::new(0),
            updated_ms: SafeU64::new(0),
        }
    }

    #[test]
    fn webhook_bind_accepts_only_loopback_literals() {
        assert!(parse_webhook_bind("127.0.0.1").is_ok());
        assert!(parse_webhook_bind("::1").is_ok());
        for bad in ["0.0.0.0", "::", "192.168.1.5", "8.8.8.8", "localhost", ""] {
            assert!(parse_webhook_bind(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rate_limiter_limits_valid_and_invalid_buckets() {
        let limiter = WebhookRateLimiter::new();
        assert!(limiter.allow_valid("t1", 2));
        assert!(limiter.allow_valid("t1", 2));
        assert!(!limiter.allow_valid("t1", 2));
        assert!(limiter.allow_valid("t2", 2));
        assert!(limiter.invalid_allowed(2));
        limiter.record_invalid();
        assert!(limiter.invalid_allowed(2));
        limiter.record_invalid();
        assert!(!limiter.invalid_allowed(2));
    }

    #[test]
    fn webhook_payloads_map_to_normalized_events() {
        let trigger = sample_trigger();
        let config = WebhookConfig::default();
        let workspace = WorkspaceId::from("ws_1");
        let payload = json!({
            "action": "completed",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "Alice" },
            "workflow_run": {
                "id": 12345, "name": "CI", "head_branch": "main",
                "conclusion": "failure", "html_url": "https://example/12345"
            }
        });
        let event = parse_webhook_event(&trigger, &config, &workspace, "workflow_run", &payload)
            .unwrap()
            .expect("event");
        assert_eq!(event.event_id, "check_failed:owner/repo:12345");
        assert_eq!(event.event_type, "check_failed");
        assert_eq!(event.actor, "Alice");
        assert_eq!(event.ci_run_id.as_deref(), Some("12345"));
        assert_eq!(event.dedup_key.as_deref(), Some("ci_fix:ws_1:12345"));

        let pr = json!({
            "action": "opened",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "bob" },
            "pull_request": {
                "number": 7, "title": "Feature", "html_url": "https://example/pr/7",
                "head": { "sha": "abc" }, "body": "desc"
            }
        });
        let event = parse_webhook_event(&trigger, &config, &workspace, "pull_request", &pr)
            .unwrap()
            .expect("pr event");
        assert_eq!(event.event_id, "pr_opened:owner/repo:7:abc");

        let comment = json!({
            "action": "created",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "carol" },
            "comment": {
                "id": 9, "body": "ping @alice", "html_url": "https://example/c/9",
                "updated_at": "2026-01-01T00:00:00Z"
            }
        });
        let filtered = WebhookConfig {
            event_filter: vec!["pull_request.opened".to_string()],
            mention_login: Some("alice".to_string()),
        };
        assert!(
            parse_webhook_event(&trigger, &filtered, &workspace, "issue_comment", &comment)
                .unwrap()
                .is_none()
        );
        let mention_config = WebhookConfig {
            event_filter: Vec::new(),
            mention_login: Some("alice".to_string()),
        };
        let event = parse_webhook_event(
            &trigger,
            &mention_config,
            &workspace,
            "issue_comment",
            &comment,
        )
        .unwrap()
        .expect("mention event");
        assert_eq!(
            event.event_id,
            "mention:owner/repo:comment:9:2026-01-01T00:00:00Z"
        );
        assert_eq!(event.actor, "carol");
    }

    #[test]
    fn webhook_body_mentions_issue_and_pr_opened_edited() {
        let trigger = sample_trigger();
        let config = WebhookConfig {
            event_filter: Vec::new(),
            mention_login: Some("alice".to_string()),
        };
        let workspace = WorkspaceId::from("ws_1");
        let issue = json!({
            "action": "opened",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "maintainer" },
            "issue": {
                "number": 31, "title": "Bug", "html_url": "https://example/i/31",
                "body": "please @alice check", "user": { "login": "bob" },
                "updated_at": "2026-01-03T00:00:00Z"
            }
        });
        let event = parse_webhook_event(&trigger, &config, &workspace, "issues", &issue)
            .unwrap()
            .expect("issue mention");
        assert_eq!(
            event.event_id,
            "mention:owner/repo:issue:31:2026-01-03T00:00:00Z"
        );
        assert_eq!(event.event_type, "mention");
        // Actor is the issue author, not the sender/editor.
        assert_eq!(event.actor, "bob");
        assert_eq!(event.details, "please @alice check");

        let edited = json!({
            "action": "edited",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "maintainer" },
            "issue": {
                "number": 31, "title": "Bug", "html_url": "https://example/i/31",
                "body": "please @alice check again", "user": { "login": "bob" },
                "updated_at": "2026-01-03T00:05:00Z"
            }
        });
        let event = parse_webhook_event(&trigger, &config, &workspace, "issues", &edited)
            .unwrap()
            .expect("issue edit mention");
        assert_eq!(
            event.event_id,
            "mention:owner/repo:issue:31:2026-01-03T00:05:00Z"
        );
        assert_eq!(event.actor, "bob");

        let no_mention = json!({
            "action": "edited",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "bob" },
            "issue": {
                "number": 32, "title": "No", "body": "nothing", "user": { "login": "bob" },
                "updated_at": "2026-01-03T00:00:00Z"
            }
        });
        assert!(
            parse_webhook_event(&trigger, &config, &workspace, "issues", &no_mention)
                .unwrap()
                .is_none()
        );

        let pr_edited = json!({
            "action": "edited",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "maintainer" },
            "pull_request": {
                "number": 41, "title": "Feature", "html_url": "https://example/p/41",
                "body": "cc @alice", "user": { "login": "carol" },
                "updated_at": "2026-01-03T00:10:00Z"
            }
        });
        let event = parse_webhook_event(&trigger, &config, &workspace, "pull_request", &pr_edited)
            .unwrap()
            .expect("pr edit mention");
        assert_eq!(
            event.event_id,
            "mention:owner/repo:pr:41:2026-01-03T00:10:00Z"
        );
        assert_eq!(event.actor, "carol");

        let pr_opened_mention = json!({
            "action": "opened",
            "repository": { "full_name": "owner/repo" },
            "sender": { "login": "carol" },
            "pull_request": {
                "number": 42, "title": "Feature", "html_url": "https://example/p/42",
                "head": { "sha": "abc" }, "body": "ping @alice", "user": { "login": "carol" },
                "updated_at": "2026-01-03T00:11:00Z"
            }
        });
        let event = parse_webhook_event(
            &trigger,
            &config,
            &workspace,
            "pull_request",
            &pr_opened_mention,
        )
        .unwrap()
        .expect("pr opened mention");
        assert_eq!(
            event.event_id,
            "mention:owner/repo:pr:42:2026-01-03T00:11:00Z"
        );

        let filtered = WebhookConfig {
            event_filter: vec!["issues.opened".to_string()],
            mention_login: Some("alice".to_string()),
        };
        assert!(
            parse_webhook_event(&trigger, &filtered, &workspace, "issues", &edited)
                .unwrap()
                .is_none()
        );
        assert!(
            parse_webhook_event(&trigger, &filtered, &workspace, "issues", &issue)
                .unwrap()
                .is_some()
        );
    }
}
