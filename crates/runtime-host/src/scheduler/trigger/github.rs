//! GitHub polling via the host-owned `gh` CLI (PH20 · TASK-ORCH-020).
//!
//! One poll pass fetches the configured endpoints with `gh api -i` and
//! `If-None-Match`, stores per-endpoint ETag/cursor, turns new events into
//! Runs through [`super::run`], and applies backoff/auth handling.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use windagent_schedule_api::{
    GithubPollConfig, GithubPollEvent, OrchTrigger, OrchTriggerPollResult,
};
use windagent_store::eventlog::now_ms;
use windagent_types::TriggerId;

use super::run;
use super::template::{self, RawEvent};
use crate::base::Base;
use crate::scheduler::Schedules;
use crate::work::triggers::{self, TriggerStateRow};
use windagent_scm::exec;

const GH_ACCEPT: &str = "application/vnd.github+json";
const AUTH_REQUIRED_BACKOFF_MS: i64 = 5 * 60 * 1000;
const MAX_BACKOFF_MS: i64 = 30 * 60 * 1000;
const RATE_LIMIT_CAP_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GhHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Parses the output of `gh api -i` (status line, headers, blank line, body).
pub(crate) fn parse_gh_http_response(output: &str) -> Result<GhHttpResponse, String> {
    let normalized = output.replace("\r\n", "\n");
    let trimmed_start = normalized.trim_start();
    let Some(first_line_end) = normalized.find('\n') else {
        return Err("gh api output has no HTTP status line".to_string());
    };
    let first_line = normalized[..first_line_end].trim_end_matches('\r');
    if !first_line.starts_with("HTTP/") {
        if trimmed_start.starts_with('{') || trimmed_start.starts_with('[') {
            return Ok(GhHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: trimmed_start.to_string(),
            });
        }
        return Err("gh api output has no HTTP status line".to_string());
    }
    let status = first_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {first_line}"))?;
    let rest = &normalized[first_line_end + 1..];
    let (head, body) = match rest.find("\n\n") {
        Some(index) => (&rest[..index], &rest[index + 2..]),
        None => (rest, ""),
    };
    let mut headers = BTreeMap::new();
    for line in head.lines() {
        let line = line.trim_end_matches('\r');
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Ok(GhHttpResponse {
        status,
        headers,
        body: body.to_string(),
    })
}

async fn run_gh_api(
    root: &Path,
    args: &[String],
    timeout_s: u64,
) -> Result<GhHttpResponse, String> {
    let output = exec::run_program(root, "gh", args, timeout_s).await?;
    match parse_gh_http_response(&output.output) {
        Ok(http) => Ok(http),
        Err(parse_error) => {
            if output.ok {
                Err(parse_error)
            } else {
                Err(output.output)
            }
        }
    }
}

fn is_auth_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged into any github hosts",
        "gh auth login",
        "to get started with github cli",
        "http 401",
        "bad credentials",
        "requires authentication",
        "authentication failed",
        "401 unauthorized",
        "resource not accessible by integration",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_rate_limit(http: &GhHttpResponse) -> bool {
    let status = http.status;
    if status == 429 {
        return true;
    }
    if status == 403 {
        let remaining_zero = http
            .headers
            .get("x-ratelimit-remaining")
            .is_some_and(|value| value.trim() == "0");
        let retry_after = http.headers.contains_key("retry-after");
        let body_limit = http
            .body
            .to_ascii_lowercase()
            .contains("rate limit exceeded");
        return remaining_zero || retry_after || body_limit;
    }
    false
}

fn rate_limit_backoff_ms(http: &GhHttpResponse, now: i64, interval_ms: i64) -> i64 {
    let retry_after = http
        .headers
        .get("retry-after")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|secs| {
            now.saturating_add(i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX))
        });
    let reset = http
        .headers
        .get("x-ratelimit-reset")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|secs| i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX));
    let target = retry_after
        .or(reset)
        .unwrap_or(now.saturating_add(interval_ms));
    target
        .max(now.saturating_add(interval_ms))
        .min(now.saturating_add(RATE_LIMIT_CAP_MS))
}

fn gh_api_args(endpoint: &str, etag: Option<&str>, fields: &[(String, String)]) -> Vec<String> {
    let mut args = vec![
        "api".to_string(),
        "-i".to_string(),
        "--method".to_string(),
        "GET".to_string(),
        "-H".to_string(),
        format!("Accept: {GH_ACCEPT}"),
    ];
    if let Some(etag) = etag.filter(|etag| !etag.is_empty()) {
        args.push("-H".to_string());
        args.push(format!("If-None-Match: {etag}"));
    }
    for (key, value) in fields {
        args.push("-f".to_string());
        args.push(format!("{key}={value}"));
    }
    args.push(endpoint.to_string());
    args
}

fn workspace_root(
    state: &crate::sessions::Sessions,
    trigger_workspace: &windagent_types::WorkspaceId,
) -> std::path::PathBuf {
    state
        .record(trigger_workspace)
        .map(|record| std::path::PathBuf::from(record.root))
        .unwrap_or_else(|| state.profile_root.root().to_path_buf())
}

fn parse_etag_map(raw: &str) -> BTreeMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn parse_cursor_map(raw: &str) -> BTreeMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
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

fn max_timestamp(items: &[Value]) -> Option<String> {
    let mut best: Option<String> = None;
    for item in items {
        for key in ["updated_at", "created_at"] {
            if let Some(value) = string_field(item, key)
                && best
                    .as_deref()
                    .is_none_or(|current| value.as_str() > current)
            {
                best = Some(value);
            }
        }
    }
    best
}

fn parse_pulls(
    body: &str,
    repo: &str,
    branch: Option<&str>,
) -> Result<(Vec<RawEvent>, Option<String>), String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("gh api pulls JSON: {error}"))?;
    let Some(items) = value.as_array() else {
        return Err("gh api pulls không trả về mảng JSON".to_string());
    };
    let mut events = Vec::new();
    for item in items {
        if let Some(branch) = branch {
            let base = item
                .get("base")
                .and_then(|base| string_field(base, "ref"))
                .or_else(|| string_field(item, "base_branch"));
            if base.as_deref().is_some_and(|base| base != branch) {
                continue;
            }
        }
        let Some(number) = id_string(item, "number") else {
            continue;
        };
        let Some(sha) =
            nested_string(item, "head", "sha").or_else(|| string_field(item, "head_sha"))
        else {
            continue;
        };
        let actor = nested_string(item, "user", "login").unwrap_or_default();
        let title = string_field(item, "title").unwrap_or_default();
        let url = string_field(item, "html_url").unwrap_or_default();
        let summary = format!("PR #{number} {title} ({url})");
        let details = string_field(item, "body").unwrap_or_default();
        events.push(RawEvent {
            event_id: format!("pr_opened:{repo}:{number}:{sha}"),
            event_type: "pr_opened".to_string(),
            actor,
            repo: repo.to_string(),
            title: format!("PR #{number} {title}"),
            url,
            summary,
            details,
            dedup_key: None,
            ci_run_id: None,
        });
    }
    Ok((events, max_timestamp(items)))
}

fn parse_actions_runs(
    body: &str,
    repo: &str,
    workspace_id: &windagent_types::WorkspaceId,
    branch: Option<&str>,
) -> Result<(Vec<RawEvent>, Option<String>), String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("gh api runs JSON: {error}"))?;
    let items = value
        .get("workflow_runs")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .ok_or_else(|| "gh api runs không trả về workflow_runs".to_string())?;
    let mut events = Vec::new();
    for item in items {
        let conclusion = string_field(item, "conclusion")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            conclusion.as_str(),
            "failure" | "cancelled" | "timed_out" | "startup_failure"
        ) {
            continue;
        }
        let Some(run_id) = id_string(item, "id").or_else(|| id_string(item, "databaseId")) else {
            continue;
        };
        if !template::valid_run_id(&run_id) {
            continue;
        }
        let head_branch = string_field(item, "head_branch").unwrap_or_default();
        if let Some(branch) = branch
            && head_branch != branch
        {
            continue;
        }
        let actor = nested_string(item, "actor", "login")
            .or_else(|| nested_string(item, "triggering_actor", "login"))
            .unwrap_or_default();
        let name = string_field(item, "name")
            .or_else(|| string_field(item, "display_title"))
            .or_else(|| string_field(item, "workflow_name"))
            .unwrap_or_else(|| format!("run {run_id}"));
        let url = string_field(item, "html_url").unwrap_or_default();
        let title = format!("CI run {run_id}: {name}");
        let summary = format!(
            "Workflow run {run_id} ({name}) branch {head_branch} conclusion {conclusion} url {url}"
        );
        events.push(RawEvent {
            event_id: format!("check_failed:{repo}:{run_id}"),
            event_type: "check_failed".to_string(),
            actor,
            repo: repo.to_string(),
            title,
            url,
            summary,
            details: String::new(),
            dedup_key: Some(run::ci_fix_dedup_key(workspace_id, &run_id)),
            ci_run_id: Some(run_id),
        });
    }
    Ok((events, max_timestamp(items)))
}

fn contains_mention(text: &str, login: Option<&str>) -> bool {
    let lower = text.to_ascii_lowercase();
    match login {
        Some(login) => {
            let needle = format!("@{}", login.to_ascii_lowercase());
            let mut search_from = 0usize;
            while let Some(index) = lower[search_from..].find(&needle) {
                let start = search_from + index;
                let after = start + needle.len();
                let boundary_ok = lower[after..]
                    .chars()
                    .next()
                    .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_');
                if boundary_ok {
                    return true;
                }
                search_from = start + 1;
            }
            false
        }
        None => {
            let bytes = lower.as_bytes();
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index] == b'@' {
                    let next = bytes.get(index + 1).copied();
                    if next.is_some_and(|b| b.is_ascii_alphanumeric()) {
                        return true;
                    }
                }
                index += 1;
            }
            false
        }
    }
}

fn parse_comments(
    body: &str,
    repo: &str,
    login: Option<&str>,
) -> Result<(Vec<RawEvent>, Option<String>), String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("gh api comments JSON: {error}"))?;
    let Some(items) = value.as_array() else {
        return Err("gh api comments không trả về mảng JSON".to_string());
    };
    let mut events = Vec::new();
    for item in items {
        let text = string_field(item, "body").unwrap_or_default();
        if !contains_mention(&text, login) {
            continue;
        }
        let Some(comment_id) = id_string(item, "id") else {
            continue;
        };
        let actor = nested_string(item, "user", "login").unwrap_or_default();
        let url = string_field(item, "html_url").unwrap_or_default();
        let updated_at = string_field(item, "updated_at").unwrap_or_default();
        let issue_url = string_field(item, "issue_url").unwrap_or_default();
        let actor_display = if actor.is_empty() {
            "unknown".to_string()
        } else {
            actor.clone()
        };
        let target = if issue_url.is_empty() {
            url.clone()
        } else {
            issue_url
        };
        let title = format!("Mention by {actor_display} on {target}");
        events.push(RawEvent {
            event_id: format!("mention:{repo}:comment:{comment_id}:{updated_at}"),
            event_type: "mention".to_string(),
            actor,
            repo: repo.to_string(),
            title,
            url,
            summary: format!("Comment {} mentions you", comment_id),
            details: text,
            dedup_key: None,
            ci_run_id: None,
        });
    }
    Ok((events, max_timestamp(items)))
}

/// Parses `/repos/{repo}/issues` items (issues and pull requests share this
/// endpoint) and emits a mention event for issue/PR bodies that mention the
/// login. `event_id` includes `updated_at`, so polling the same revision is
/// deduplicated while a body edit (new `updated_at`) is a new event.
fn parse_issue_bodies(
    body: &str,
    repo: &str,
    login: Option<&str>,
) -> Result<(Vec<RawEvent>, Option<String>), String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("gh api issues JSON: {error}"))?;
    let Some(items) = value.as_array() else {
        return Err("gh api issues không trả về mảng JSON".to_string());
    };
    let mut events = Vec::new();
    for item in items {
        let text = string_field(item, "body").unwrap_or_default();
        if !contains_mention(&text, login) {
            continue;
        }
        let Some(number) = id_string(item, "number") else {
            continue;
        };
        let updated_at = string_field(item, "updated_at").unwrap_or_default();
        let actor = nested_string(item, "user", "login").unwrap_or_default();
        let url = string_field(item, "html_url").unwrap_or_default();
        let title_text = string_field(item, "title").unwrap_or_default();
        let is_pr = item
            .get("pull_request")
            .is_some_and(|value| !value.is_null());
        let (kind, label) = if is_pr {
            ("pr", "PR")
        } else {
            ("issue", "Issue")
        };
        let actor_display = if actor.is_empty() {
            "unknown".to_string()
        } else {
            actor.clone()
        };
        events.push(RawEvent {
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
        });
    }
    Ok((events, max_timestamp(items)))
}

async fn fetch_account_login(
    state: &Base,
    config: &GithubPollConfig,
    state_row: &TriggerStateRow,
    root: &Path,
    timeout_s: u64,
) -> Result<String, String> {
    if let Some(login) = &config.mention_login {
        return Ok(login.clone());
    }
    if let Some(login) = &state_row.account_login {
        return Ok(login.clone());
    }
    let output = exec::run_program(
        root,
        "gh",
        &[
            "api".to_string(),
            "user".to_string(),
            "--jq".to_string(),
            ".login".to_string(),
        ],
        timeout_s,
    )
    .await?;
    if !output.ok {
        return Err(output.output);
    }
    let login = output.output.trim().to_ascii_lowercase();
    if !template::valid_login(&login) {
        return Err(format!("gh api user trả login không hợp lệ: {login:?}"));
    }
    let _ = state;
    Ok(login)
}

/// `(kind, endpoint, query fields, event produced by the endpoint)`.
type PollEndpoint = (
    String,
    String,
    Vec<(String, String)>,
    Option<GithubPollEvent>,
);

struct EndpointOutcome {
    any_success: bool,
    any_polled: bool,
    any_not_modified: bool,
    events: u32,
    runs_created: u32,
    auth_required: bool,
    rate_limited: bool,
    failures: i64,
    last_error: Option<String>,
    backoff_ms: Option<i64>,
    backoff_logged: bool,
    failure_logged: bool,
}

/// Polls one `github_poll` trigger now (manual) or when due (loop). Returns
/// the RPC-shaped result and persists the poll state.
pub(crate) async fn poll_trigger(
    state: &Arc<Schedules>,
    trigger_id: &TriggerId,
    manual: bool,
) -> OrchTriggerPollResult {
    let store_ref = &state.work;
    let trigger = match store_ref.with_conn(|conn| triggers::get_trigger(conn, trigger_id)) {
        Ok(Some(trigger)) => trigger,
        Ok(None) => {
            return poll_error("not_found", format!("trigger {trigger_id} not found"));
        }
        Err(error) => return poll_error("error", format!("internal: {error}")),
    };
    let settings = state.settings_snapshot();
    if !settings.effective_triggers_enabled() || !trigger.enabled {
        return OrchTriggerPollResult {
            status: "disabled".to_string(),
            events: 0,
            runs_created: 0,
            error: Some("triggers disabled".to_string()),
        };
    }
    let Some(config) = trigger.github_poll.clone() else {
        return poll_error("error", "trigger is not github_poll".to_string());
    };
    let Some(workspace_id) = store_ref
        .with_conn(|conn| triggers::get_trigger_workspace(conn, trigger_id))
        .ok()
        .flatten()
    else {
        return poll_error("error", "trigger workspace missing".to_string());
    };
    let now = now_ms().max(0);
    let mut state_row =
        match store_ref.with_conn(|conn| triggers::load_state_or_default(conn, trigger_id, now)) {
            Ok(row) => row,
            Err(error) => return poll_error("error", format!("internal: {error}")),
        };
    if !manual {
        let due = state_row
            .next_poll_at_ms
            .unwrap_or(now)
            .max(state_row.backoff_until_ms.unwrap_or(now));
        if now < due {
            return OrchTriggerPollResult {
                status: "not_due".to_string(),
                events: 0,
                runs_created: 0,
                error: None,
            };
        }
    }
    let interval_secs = if config.poll_interval_secs.get() > 0 {
        config.poll_interval_secs.get()
    } else {
        settings
            .effective_trigger_settings()
            .default_poll_interval_secs
            .get()
    }
    .clamp(1, 3600);
    let interval_ms = i64::try_from(interval_secs.saturating_mul(1000)).unwrap_or(1_000);
    let timeout_s = crate::ports::scm::git_timeout_s(state);
    let root = workspace_root(state, &workspace_id);
    let mut etags = parse_etag_map(&state_row.etag_json);
    let mut cursors = parse_cursor_map(&state_row.cursor_json);
    let old_auth = state_row.auth_required;
    let old_failures = state_row.consecutive_failures;
    let old_error = state_row.last_error.clone();
    let old_backoff = state_row.backoff_until_ms;

    let mut outcome = EndpointOutcome {
        any_success: false,
        any_polled: false,
        any_not_modified: false,
        events: 0,
        runs_created: 0,
        auth_required: false,
        rate_limited: false,
        failures: 0,
        last_error: None,
        backoff_ms: None,
        backoff_logged: false,
        failure_logged: false,
    };

    let mut endpoints: Vec<PollEndpoint> = Vec::new();
    let repo = config.repo.clone();
    if config.events.contains(&GithubPollEvent::PrOpened) {
        let mut fields = vec![
            ("state".to_string(), "open".to_string()),
            ("sort".to_string(), "created".to_string()),
            ("direction".to_string(), "desc".to_string()),
            ("per_page".to_string(), "30".to_string()),
        ];
        if let Some(branch) = &config.branch {
            fields.push(("base".to_string(), branch.clone()));
        }
        endpoints.push((
            "pulls".to_string(),
            format!("repos/{repo}/pulls"),
            fields,
            Some(GithubPollEvent::PrOpened),
        ));
    }
    if config.events.contains(&GithubPollEvent::CheckFailed) {
        let mut fields = vec![
            ("status".to_string(), "completed".to_string()),
            ("per_page".to_string(), "30".to_string()),
        ];
        if let Some(branch) = &config.branch {
            fields.push(("branch".to_string(), branch.clone()));
        }
        endpoints.push((
            "runs".to_string(),
            format!("repos/{repo}/actions/runs"),
            fields,
            Some(GithubPollEvent::CheckFailed),
        ));
    }
    if config.events.contains(&GithubPollEvent::Mention) {
        let mut fields = vec![
            ("sort".to_string(), "updated".to_string()),
            ("direction".to_string(), "desc".to_string()),
            ("per_page".to_string(), "50".to_string()),
        ];
        if let Some(since) = cursors.get("issue_comments") {
            fields.push(("since".to_string(), since.clone()));
        }
        endpoints.push((
            "issue_comments".to_string(),
            format!("repos/{repo}/issues/comments"),
            fields,
            Some(GithubPollEvent::Mention),
        ));
        let mut fields = vec![
            ("sort".to_string(), "updated".to_string()),
            ("direction".to_string(), "desc".to_string()),
            ("per_page".to_string(), "50".to_string()),
        ];
        if let Some(since) = cursors.get("pull_comments") {
            fields.push(("since".to_string(), since.clone()));
        }
        endpoints.push((
            "pull_comments".to_string(),
            format!("repos/{repo}/pulls/comments"),
            fields,
            Some(GithubPollEvent::Mention),
        ));
        let mut fields = vec![
            ("state".to_string(), "all".to_string()),
            ("sort".to_string(), "updated".to_string()),
            ("direction".to_string(), "desc".to_string()),
            ("per_page".to_string(), "50".to_string()),
        ];
        if let Some(since) = cursors.get("issues_bodies") {
            fields.push(("since".to_string(), since.clone()));
        }
        endpoints.push((
            "issues_bodies".to_string(),
            format!("repos/{repo}/issues"),
            fields,
            Some(GithubPollEvent::Mention),
        ));
    }

    let mut mention_login: Option<String> = None;
    for (key, endpoint, fields, event_kind) in endpoints {
        if outcome.auth_required || outcome.rate_limited || outcome.failures > 0 {
            break;
        }
        if event_kind == Some(GithubPollEvent::Mention) && mention_login.is_none() {
            match fetch_account_login(state, &config, &state_row, &root, timeout_s).await {
                Ok(login) => {
                    mention_login = Some(login.clone());
                    state_row.account_login = Some(login);
                }
                Err(error_text) => {
                    handle_failure(state, &trigger, &mut outcome, &error_text, interval_ms, now);
                    break;
                }
            }
        }
        let args = gh_api_args(&endpoint, etags.get(&key).map(String::as_str), &fields);
        let http = match run_gh_api(&root, &args, timeout_s).await {
            Ok(http) => http,
            Err(error_text) => {
                handle_failure(state, &trigger, &mut outcome, &error_text, interval_ms, now);
                break;
            }
        };
        if http.status == 304 {
            outcome.any_not_modified = true;
            outcome.any_success = true;
            continue;
        }
        if http.status == 401 || is_auth_error(&http.body) {
            outcome.auth_required = true;
            outcome.last_error = Some("gh chưa đăng nhập — chạy gh auth login".to_string());
            outcome.backoff_ms = Some(now.saturating_add(AUTH_REQUIRED_BACKOFF_MS));
            break;
        }
        if is_rate_limit(&http) {
            outcome.rate_limited = true;
            let backoff = rate_limit_backoff_ms(&http, now, interval_ms);
            outcome.backoff_ms = Some(backoff);
            outcome.last_error = Some("GitHub rate limit — tạm hoãn thăm dò".to_string());
            outcome.backoff_logged = old_backoff.is_none_or(|old| old <= now);
            break;
        }
        if http.status != 200 {
            let message = format!(
                "gh api HTTP {}: {}",
                http.status,
                template::sanitize_line(&http.body, 300)
            );
            handle_failure(state, &trigger, &mut outcome, &message, interval_ms, now);
            break;
        }
        if let Some(etag) = http.headers.get("etag").filter(|value| !value.is_empty()) {
            etags.insert(key.clone(), etag.clone());
        }
        outcome.any_polled = true;
        let parsed = match key.as_str() {
            "pulls" => parse_pulls(&http.body, &repo, config.branch.as_deref()),
            "runs" => {
                parse_actions_runs(&http.body, &repo, &workspace_id, config.branch.as_deref())
            }
            "issue_comments" | "pull_comments" => {
                parse_comments(&http.body, &repo, mention_login.as_deref())
            }
            "issues_bodies" => parse_issue_bodies(&http.body, &repo, mention_login.as_deref()),
            _ => Ok((Vec::new(), None)),
        };
        let (events, cursor) = match parsed {
            Ok(parsed) => parsed,
            Err(error_text) => {
                handle_failure(state, &trigger, &mut outcome, &error_text, interval_ms, now);
                break;
            }
        };
        if let Some(cursor) = cursor {
            cursors.insert(key.clone(), cursor);
        }
        for raw in events {
            match run::claim_event(state, &trigger, &raw) {
                Ok(run::ClaimOutcome::Duplicate) => {}
                Ok(run::ClaimOutcome::Denied) | Ok(run::ClaimOutcome::RateLimited) => {
                    outcome.events = outcome.events.saturating_add(1);
                }
                Ok(run::ClaimOutcome::Claimed) => {
                    outcome.events = outcome.events.saturating_add(1);
                    let details = if raw.event_type == "check_failed" {
                        match &raw.ci_run_id {
                            Some(run_id) => run::fetch_ci_log(state, &workspace_id, run_id).await,
                            None => raw.details.clone(),
                        }
                    } else {
                        raw.details.clone()
                    };
                    if run::create_run_for_claimed(state, &trigger, &raw.event_id, &raw, details)
                        .await
                        .is_ok()
                    {
                        outcome.runs_created = outcome.runs_created.saturating_add(1);
                    }
                }
                Err(error) => {
                    state.log.log(
                        "trigger_event_claim_failed",
                        serde_json::json!({
                            "trigger_id": trigger.id.as_str(),
                            "event_id": raw.event_id,
                            "error": error,
                        }),
                    );
                }
            }
        }
        outcome.any_success = true;
    }

    // Log state transitions (never per-tick spam).
    if outcome.auth_required && !old_auth {
        state.log.log(
            "trigger_gh_auth_required",
            serde_json::json!({ "trigger_id": trigger.id.as_str() }),
        );
    }
    if outcome.rate_limited && outcome.backoff_logged {
        state.log.log(
            "trigger_poll_backoff",
            serde_json::json!({
                "trigger_id": trigger.id.as_str(),
                "backoff_until_ms": outcome.backoff_ms,
            }),
        );
    }
    if outcome.failures > 0
        && (old_failures == 0 || old_error != outcome.last_error)
        && !outcome.failure_logged
    {
        state.log.log(
            "trigger_poll_failed",
            serde_json::json!({
                "trigger_id": trigger.id.as_str(),
                "error": outcome.last_error,
            }),
        );
    }
    if outcome.any_success
        && !outcome.auth_required
        && outcome.last_error.is_none()
        && (old_auth || old_failures > 0)
    {
        state.log.log(
            "trigger_poll_recovered",
            serde_json::json!({ "trigger_id": trigger.id.as_str() }),
        );
    }

    let next_poll = now.saturating_add(interval_ms);
    state_row.etag_json = serde_json::to_string(&etags).unwrap_or_else(|_| "{}".to_string());
    state_row.cursor_json = serde_json::to_string(&cursors).unwrap_or_else(|_| "{}".to_string());
    state_row.last_poll_at_ms = Some(now);
    state_row.next_poll_at_ms = Some(next_poll);
    state_row.backoff_until_ms = outcome.backoff_ms;
    state_row.consecutive_failures = outcome.failures;
    state_row.last_error = outcome.last_error.clone();
    state_row.auth_required = outcome.auth_required;
    state_row.updated_ms = now;
    if let Err(error) = store_ref.with_conn(|conn| triggers::save_state(conn, &state_row)) {
        state.log.log(
            "trigger_state_save_failed",
            serde_json::json!({
                "trigger_id": trigger.id.as_str(),
                "error": error.to_string(),
            }),
        );
    }

    let status = if outcome.auth_required || outcome.last_error.is_some() {
        "error"
    } else if outcome.any_polled {
        "polled"
    } else if outcome.any_not_modified {
        "not_modified"
    } else {
        "polled"
    };
    OrchTriggerPollResult {
        status: status.to_string(),
        events: outcome.events,
        runs_created: outcome.runs_created,
        error: outcome.last_error,
    }
}

fn poll_error(status: &str, error: String) -> OrchTriggerPollResult {
    OrchTriggerPollResult {
        status: status.to_string(),
        events: 0,
        runs_created: 0,
        error: Some(error),
    }
}

fn handle_failure(
    state: &Base,
    trigger: &OrchTrigger,
    outcome: &mut EndpointOutcome,
    error_text: &str,
    interval_ms: i64,
    now: i64,
) {
    if is_auth_error(error_text) {
        outcome.auth_required = true;
        outcome.last_error = Some("gh chưa đăng nhập — chạy gh auth login".to_string());
        outcome.backoff_ms = Some(now.saturating_add(AUTH_REQUIRED_BACKOFF_MS));
        return;
    }
    let lower = error_text.to_ascii_lowercase();
    if lower.contains("rate limit exceeded")
        || lower.contains("http 429")
        || lower.contains("http 403")
    {
        outcome.rate_limited = true;
        outcome.last_error = Some("GitHub rate limit — tạm hoãn thăm dò".to_string());
        outcome.backoff_ms = Some(
            now.saturating_add(interval_ms.saturating_mul(2))
                .min(now.saturating_add(RATE_LIMIT_CAP_MS)),
        );
        return;
    }
    outcome.failures = outcome.failures.saturating_add(1);
    let multiplier = 1i64
        .checked_shl(u32::try_from(outcome.failures - 1).unwrap_or(0).min(16))
        .unwrap_or(i64::MAX);
    let backoff = interval_ms.saturating_mul(multiplier).min(MAX_BACKOFF_MS);
    outcome.backoff_ms = Some(now.saturating_add(backoff));
    outcome.last_error = Some(template::sanitize_line(error_text, 300));
    let _ = (state, trigger);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_http_parser_reads_status_headers_and_body() {
        let raw =
            "HTTP/2.0 200 OK\r\nETag: \"e1\"\r\nX-RateLimit-Remaining: 59\r\n\r\n[{\"id\":1}]";
        let response = parse_gh_http_response(raw).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(
            response.headers.get("etag").map(String::as_str),
            Some("\"e1\"")
        );
        assert_eq!(
            response
                .headers
                .get("x-ratelimit-remaining")
                .map(String::as_str),
            Some("59")
        );
        assert_eq!(response.body, "[{\"id\":1}]");

        let not_modified =
            parse_gh_http_response("HTTP/1.1 304 Not Modified\nETag: \"e1\"\n\n").unwrap();
        assert_eq!(not_modified.status, 304);
        assert_eq!(not_modified.body, "");
    }

    #[test]
    fn event_parsers_map_failures_pulls_and_mentions() {
        let workspace = windagent_types::WorkspaceId::from("ws_1");
        let body = r#"{"workflow_runs":[
            {"id":12345,"name":"CI","head_branch":"main","conclusion":"failure","html_url":"https://example/12345","actor":{"login":"Alice"},"updated_at":"2026-01-01T00:00:00Z"},
            {"id":12346,"name":"CI","head_branch":"main","conclusion":"success","actor":{"login":"alice"}}
        ]}"#;
        let (events, cursor) =
            parse_actions_runs(body, "owner/repo", &workspace, Some("main")).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, "check_failed:owner/repo:12345");
        assert_eq!(events[0].actor, "Alice");
        assert_eq!(events[0].dedup_key.as_deref(), Some("ci_fix:ws_1:12345"));
        assert_eq!(events[0].ci_run_id.as_deref(), Some("12345"));
        assert_eq!(cursor.as_deref(), Some("2026-01-01T00:00:00Z"));

        let pulls = r#"[{"number":7,"title":"Feature","html_url":"https://example/pr/7","head":{"sha":"abc"},"user":{"login":"bob"},"base":{"ref":"main"},"body":"desc","created_at":"2026-01-02T00:00:00Z"}]"#;
        let (events, _) = parse_pulls(pulls, "owner/repo", Some("main")).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, "pr_opened:owner/repo:7:abc");
        assert_eq!(events[0].actor, "bob");

        let comments = r#"[{"id":9,"body":"hey @alice please look","user":{"login":"carol"},"html_url":"https://example/c/9","issue_url":"https://example/i/1","updated_at":"2026-01-03T00:00:00Z"},
            {"id":10,"body":"no mention","user":{"login":"carol"}}]"#;
        let (events, cursor) = parse_comments(comments, "owner/repo", Some("alice")).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].event_id,
            "mention:owner/repo:comment:9:2026-01-03T00:00:00Z"
        );
        assert_eq!(events[0].actor, "carol");
        assert_eq!(cursor.as_deref(), Some("2026-01-03T00:00:00Z"));
        assert!(contains_mention("ping @alice.", Some("alice")));
        assert!(!contains_mention("ping @alicex", Some("alice")));
    }

    #[test]
    fn issue_and_pr_body_mentions_dedup_by_id_and_updated_at() {
        let body = r#"[
            {"number":11,"title":"Bug","html_url":"https://example/i/11","body":"hey @alice look","user":{"login":"bob"},"updated_at":"2026-01-02T00:00:00Z","state":"open"},
            {"number":12,"title":"No mention","html_url":"https://example/i/12","body":"nothing here","user":{"login":"bob"},"updated_at":"2026-01-02T00:00:01Z"},
            {"number":21,"title":"PR","html_url":"https://example/p/21","body":"cc @alice","user":{"login":"carol"},"updated_at":"2026-01-02T00:00:02Z","pull_request":{}}
        ]"#;
        let (events, cursor) = parse_issue_bodies(body, "owner/repo", Some("alice")).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].event_id,
            "mention:owner/repo:issue:11:2026-01-02T00:00:00Z"
        );
        assert_eq!(events[0].event_type, "mention");
        assert_eq!(events[0].actor, "bob");
        assert_eq!(events[0].details, "hey @alice look");
        assert_eq!(
            events[1].event_id,
            "mention:owner/repo:pr:21:2026-01-02T00:00:02Z"
        );
        assert_eq!(events[1].actor, "carol");
        assert_eq!(cursor.as_deref(), Some("2026-01-02T00:00:02Z"));

        // Edited body: updated_at changes -> new event id; same revision -> same id.
        let edited = r#"[{"number":11,"title":"Bug","html_url":"https://example/i/11","body":"hey @alice look","user":{"login":"bob"},"updated_at":"2026-01-02T00:05:00Z"}]"#;
        let (same, _) = parse_issue_bodies(body, "owner/repo", Some("alice")).unwrap();
        let (changed, _) = parse_issue_bodies(edited, "owner/repo", Some("alice")).unwrap();
        assert_eq!(same[0].event_id, events[0].event_id);
        assert_ne!(changed[0].event_id, events[0].event_id);
        // Body edited to remove the mention -> no event.
        let removed = r#"[{"number":11,"title":"Bug","body":"edited without mention","user":{"login":"bob"},"updated_at":"2026-01-02T00:06:00Z"}]"#;
        let (none, _) = parse_issue_bodies(removed, "owner/repo", Some("alice")).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn auth_and_rate_limit_classification() {
        assert!(is_auth_error(
            "To get started with GitHub CLI, please run: gh auth login"
        ));
        assert!(is_auth_error("HTTP 401: Bad credentials"));
        assert!(!is_auth_error("HTTP 500"));
        let mut response = GhHttpResponse {
            status: 403,
            headers: BTreeMap::new(),
            body: String::new(),
        };
        assert!(!is_rate_limit(&response));
        response
            .headers
            .insert("x-ratelimit-remaining".to_string(), "0".to_string());
        assert!(is_rate_limit(&response));
        response.status = 429;
        response.headers.clear();
        assert!(is_rate_limit(&response));
    }
}
