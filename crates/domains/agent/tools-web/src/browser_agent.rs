//! Decision-model-driven browser sub-agent exposed as `browser_task`
//! (DES-G4-055, DES-G4-056, SEC-G4-001, SEC-G4-002).

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{Browser, BrowserError, RunWaitOutcome, SnapEntry};
use windagent_gateway_api::DecisionBackend;
use windagent_gateway_api::UNTRUSTED_HEADER;
use windagent_gateway_api::{DecisionAnswer, DecisionClient, DecisionQuestion, DecisionRequest};
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;

use crate::browser::{
    BrowserExecOutcome, StepInfo, click_checked, emit_step, open_checked, require_manager,
    type_checked,
};
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

pub const DECISION_SNAPSHOT_CHARS: usize = 6_000;
pub const DEFAULT_BROWSER_MAX_STEPS: usize = 40;
pub const MAX_TARGET_CRITERIA: usize = 255;
pub const OLLAMA_MAX_TARGET_CRITERIA: usize = 26;
pub const LOW_CONFIDENCE_THRESHOLD: f64 = 0.6;
pub const MAX_CONSECUTIVE_FAILURES: usize = 3;
const DECISION_DEADLINE: Duration = Duration::from_secs(15);
const FIELD_NONE_SENTINEL: &str = "__none__";
const TARGET_NONE_SENTINEL: &str = "none";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserTaskParams {
    /// Concrete goal for the browser sub-agent to accomplish.
    pub goal: String,
    /// Optional initial http or https URL to open first.
    #[serde(default)]
    pub start_url: Option<String>,
    /// Parent-provided text values keyed by field name (e.g. {"query": "rust"}).
    /// The sub-agent only picks keys from this map and never invents text.
    #[serde(default)]
    pub fields: Option<BTreeMap<String, String>>,
}

pub struct BrowserTask;

impl Tool for BrowserTask {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: OnceLock<ToolManifest> = OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "browser_task".to_string(),
            description: "Delegate a bounded browser goal to the decision-model browser sub-agent. Pass concrete `goal`, optional `start_url`, and a `fields` map for any text inputs/selections (the sub-agent never invents text). Sensitive submits, password/OTP fields, and downloads still require user approval.".to_string(),
            parameters: params_schema::<BrowserTaskParams>(),
            kind: ToolKind::Browser,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &serde_json::Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: BrowserTaskParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        if params.goal.trim().is_empty() {
            return Err("goal không được để trống.".to_string());
        }
        Ok(vec![Action::Other])
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: BrowserTaskParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            run_browser_task(ctx, params).await
        })
    }
}

/// Pre-filters accessibility snapshot entries down to at most `max_entries`
/// (`<= 255`, or `<= 26` for Ollama) by prioritizing interactive roles and text
/// matches with `goal`.
#[must_use]
pub fn filter_target_criteria(
    entries: &[SnapEntry],
    goal: &str,
    max_entries: usize,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if max_entries == 0 || entries.is_empty() {
        return out;
    }
    if entries.len() <= max_entries {
        for entry in entries {
            out.insert(entry.label.clone(), short_target_description(entry));
        }
        return out;
    }

    let tokens = goal_tokens(goal);
    let mut ranked: Vec<(bool, bool, usize, bool, usize, &SnapEntry)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let interactive = is_interactive_role(&entry.role);
            let matches = goal_match_count(entry, &tokens);
            let has_name = !entry.name.trim().is_empty();
            (
                interactive && matches > 0,
                interactive,
                matches,
                has_name,
                index,
                entry,
            )
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.4.cmp(&b.4))
    });

    for (_, _, _, _, _, entry) in ranked.into_iter().take(max_entries) {
        out.insert(entry.label.clone(), short_target_description(entry));
    }
    out
}

fn short_target_description(entry: &SnapEntry) -> String {
    let name = entry.name.trim();
    if name.is_empty() {
        entry.role.clone()
    } else {
        format!("{} {}", entry.role, clip_chars(name, 80))
    }
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "searchbox"
            | "textbox"
            | "combobox"
            | "listbox"
            | "option"
            | "button"
            | "link"
            | "checkbox"
            | "radio"
            | "switch"
            | "tab"
            | "menuitem"
            | "slider"
            | "spinbutton"
    )
}

fn goal_tokens(goal: &str) -> Vec<String> {
    goal.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_' && ch != '-')
        .filter(|tok| tok.chars().count() >= 2)
        .map(str::to_string)
        .collect()
}

fn goal_match_count(entry: &SnapEntry, tokens: &[String]) -> usize {
    if tokens.is_empty() {
        return 0;
    }
    let name_lc = entry.name.to_lowercase();
    let role_lc = entry.role.to_lowercase();
    tokens
        .iter()
        .filter(|tok| name_lc.contains(tok.as_str()) || role_lc.contains(tok.as_str()))
        .count()
}

async fn resolve_decision_client(ctx: &ToolContext) -> Result<Arc<dyn DecisionClient>, String> {
    if let Some(client) = ctx.session.browser_decision_client() {
        return Ok(client);
    }
    let settings = ctx.session.browser_settings();
    if let Some(browser) = &settings
        && !browser.enabled
    {
        return Err("Trình duyệt điều khiển đang tắt trong cài đặt.".to_string());
    }
    if let Some(models) = ctx.session.models() {
        let driver = settings
            .as_ref()
            .and_then(|browser| browser.driver_decision.as_ref());
        return models.browser_decider(driver).await;
    }
    Err(
        "Chưa cấu hình decision model cho trình duyệt. Hãy sử dụng các tool trình duyệt từng bước (browser_open, browser_snapshot, browser_click, browser_type, ...)."
            .to_string(),
    )
}

enum DecisionWait<T> {
    Ready(T),
    Cancelled,
    RunStopped,
}

async fn run_decision_call(
    client: &Arc<dyn DecisionClient>,
    request: &DecisionRequest,
    cancel: &CancellationToken,
    run_cancel: Option<&CancellationToken>,
) -> DecisionWait<Result<windagent_gateway_api::DecisionResult, windagent_gateway_api::DecisionError>>
{
    match run_cancel {
        Some(rc) => {
            tokio::select! {
                () = cancel.cancelled() => DecisionWait::Cancelled,
                () = rc.cancelled() => DecisionWait::RunStopped,
                res = client.decide(request) => DecisionWait::Ready(res),
            }
        }
        None => {
            tokio::select! {
                () = cancel.cancelled() => DecisionWait::Cancelled,
                res = client.decide(request) => DecisionWait::Ready(res),
            }
        }
    }
}

enum StepActionResult {
    Succeeded {
        url: String,
        title: String,
        note: Option<String>,
    },
    Failed {
        url: String,
        reason: String,
    },
    PolicyDenied {
        url: String,
        reason: String,
    },
    RunStopped,
    Cancelled,
    ServiceError(BrowserError),
}

async fn run_browser_task(ctx: &ToolContext, params: BrowserTaskParams) -> ToolOutcome {
    let goal = params.goal.trim().to_string();
    if goal.is_empty() {
        return ToolOutcome::error("goal không được để trống.");
    }
    let manager = match require_manager(ctx) {
        Ok(m) => m,
        Err(out) => return *out,
    };
    let client = match resolve_decision_client(ctx).await {
        Ok(c) => c,
        Err(message) => return ToolOutcome::error(message),
    };

    let settings = ctx.session.browser_settings();
    let max_steps = settings
        .as_ref()
        .map(|s| usize::try_from(s.max_steps.get()).unwrap_or(DEFAULT_BROWSER_MAX_STEPS))
        .unwrap_or(DEFAULT_BROWSER_MAX_STEPS)
        .clamp(1, 200);
    let fields = params.fields.unwrap_or_default();
    let target_cap = if client.backend() == DecisionBackend::Ollama {
        OLLAMA_MAX_TARGET_CRITERIA
    } else {
        MAX_TARGET_CRITERIA
    };

    let mut steps_done: usize = 0;
    let mut consecutive_failures: usize = 0;
    let mut history: Vec<String> = Vec::new();
    let mut last_url = String::from("about:blank");
    let mut last_title;

    if let Some(start_url) = params
        .start_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let open_args = json!({ "url": start_url });
        match open_checked(ctx, &*manager, start_url, "browser_task", &open_args).await {
            BrowserExecOutcome::Page(res) => {
                steps_done += 1;
                last_url = res.url.clone();
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&res.run_id),
                        action: "open",
                        target: Some(start_url.to_string()),
                        url: &res.url,
                        ok: true,
                        note: Some(format!("settle={}", res.settle.why)),
                    },
                )
                .await;
                history.push(format!(
                    "step {steps_done}: open {start_url} -> {}",
                    res.url
                ));
            }
            BrowserExecOutcome::Download(dl) => {
                steps_done += 1;
                last_url = dl.url.clone();
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&dl.run_id),
                        action: "open",
                        target: Some(start_url.to_string()),
                        url: &dl.url,
                        ok: true,
                        note: Some(format!("download: {}", dl.saved_path.display())),
                    },
                )
                .await;
                return finish_summary(
                    &format!(
                        "Đã tải tệp {} tại {} sau {steps_done} bước.",
                        dl.suggested_filename, dl.url
                    ),
                    &last_url,
                );
            }
            BrowserExecOutcome::PolicyDenied { origin, reason } => {
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: None,
                        action: "open",
                        target: Some(start_url.to_string()),
                        url: &origin,
                        ok: false,
                        note: Some(reason.clone()),
                    },
                )
                .await;
                return finish_summary(
                    &format!("Dừng vì bị từ chối bởi chính sách khi mở {start_url}: {reason}"),
                    &origin,
                );
            }
            BrowserExecOutcome::Cancelled => return ToolOutcome::cancelled(),
            BrowserExecOutcome::BrowserErr {
                error: BrowserError::RunStopped(_),
                ..
            } => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt (đã thực hiện {steps_done} bước, URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            BrowserExecOutcome::BrowserErr { origin, error } => {
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: None,
                        action: "open",
                        target: Some(start_url.to_string()),
                        url: &origin,
                        ok: false,
                        note: Some(error.to_string()),
                    },
                )
                .await;
                return ToolOutcome::error(format!("Không mở được {start_url}: {error}"));
            }
            BrowserExecOutcome::Error(err) => {
                return ToolOutcome::error(err);
            }
        }
    }

    let loop_budget = max_steps.saturating_sub(steps_done).max(1);
    let mut active_run: Option<(String, CancellationToken)> = None;
    for _ in 0..loop_budget {
        if steps_done >= max_steps {
            break;
        }
        if ctx.cancel.is_cancelled() {
            return ToolOutcome::cancelled();
        }
        if active_run
            .as_ref()
            .is_some_and(|(_, token)| token.is_cancelled())
        {
            return ToolOutcome::error("Lượt chạy trình duyệt đã đóng.");
        }
        match manager
            .wait_if_paused_for_session(ctx.session.id(), &ctx.cancel)
            .await
        {
            Ok(_) => {}
            Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
            Err(BrowserError::RunStopped(_)) => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            Err(error) => {
                return finish_summary(
                    &format!("Lỗi trạng thái trình duyệt sau {steps_done} bước: {error}"),
                    &last_url,
                );
            }
        }

        // 1. Observe (snapshot capped at 6,000 chars).
        let snap = match manager
            .snapshot(ctx.session.id(), Some(DECISION_SNAPSHOT_CHARS), &ctx.cancel)
            .await
        {
            Ok(snap) => snap,
            Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
            Err(error @ BrowserError::Service(_)) => return ToolOutcome::error(error.to_string()),
            Err(BrowserError::RunStopped(_)) => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            Err(error) => {
                steps_done += 1;
                consecutive_failures += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: None,
                        action: "snapshot",
                        target: None,
                        url: &last_url,
                        ok: false,
                        note: Some(error.to_string()),
                    },
                )
                .await;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp (tổng {steps_done} bước, lỗi cuối: {error})."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
        };
        last_url = snap.url.clone();
        last_title = snap.title.clone();
        if active_run
            .as_ref()
            .is_some_and(|(id, _)| *id != snap.run_id)
        {
            return ToolOutcome::error("Phiên trình duyệt đã thay đổi giữa các bước.");
        }
        let run_cancel = match &active_run {
            Some((_, token)) => Some(token.clone()),
            None => {
                let token = manager.run_cancel_token(ctx.session.id()).await;
                if let Some(token) = &token {
                    active_run = Some((snap.run_id.clone(), token.clone()));
                }
                token
            }
        };

        // 2. Ask the decision backend two choice questions: `action` and `target`.
        let mut target_criteria = filter_target_criteria(&snap.snapshot.entries, &goal, target_cap);
        if target_criteria.len() == 1 {
            target_criteria.insert(
                TARGET_NONE_SENTINEL.to_string(),
                "No element target (for scroll/back/open/done/need_parent)".to_string(),
            );
        }

        let mut questions = BTreeMap::from([("action".to_string(), action_question())]);
        if !target_criteria.is_empty() {
            questions.insert(
                "target".to_string(),
                DecisionQuestion::Choice {
                    instructions: "Select the target element ref [eN] for the chosen action."
                        .to_string(),
                    criteria: target_criteria.clone(),
                },
            );
        }

        let state_text = build_decision_state(
            &goal,
            &last_url,
            &last_title,
            steps_done + 1,
            max_steps,
            &fields,
            &history,
            &snap.snapshot.text,
        );
        let step_req = DecisionRequest {
            state: state_text.clone(),
            questions,
            images: Vec::new(),
            deadline: DECISION_DEADLINE,
        };

        let step_started = Instant::now();
        let decision = match run_decision_call(&client, &step_req, &ctx.cancel, run_cancel.as_ref())
            .await
        {
            DecisionWait::Cancelled => return ToolOutcome::cancelled(),
            DecisionWait::RunStopped => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            DecisionWait::Ready(res) => res,
        };
        let _decision_ms = step_started.elapsed().as_millis();

        // If `browser/takeover` paused the run while deciding, wait for resume and
        // restart from a fresh snapshot instead of acting on stale state.
        match manager
            .wait_if_paused_for_session(ctx.session.id(), &ctx.cancel)
            .await
        {
            Ok(RunWaitOutcome::Active) => {}
            Ok(RunWaitOutcome::ResumedAfterPause) => continue,
            Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
            Err(BrowserError::RunStopped(_)) => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            Err(error) => {
                return finish_summary(
                    &format!("Lỗi trạng thái trình duyệt sau {steps_done} bước: {error}"),
                    &last_url,
                );
            }
        }

        let decision = match decision {
            Ok(res) => res,
            Err(error) => {
                steps_done += 1;
                consecutive_failures += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: "decide",
                        target: None,
                        url: &last_url,
                        ok: false,
                        note: Some(error.to_string()),
                    },
                )
                .await;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp do lỗi decision backend: {error}."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
        };

        let (chosen_action, action_conf) = match decision.answers.get("action") {
            Some(DecisionAnswer::Choice {
                choice, confidence, ..
            }) => (choice.clone(), *confidence),
            Some(DecisionAnswer::NotAnswered { reason }) => {
                steps_done += 1;
                consecutive_failures += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: "decide",
                        target: None,
                        url: &last_url,
                        ok: false,
                        note: Some(format!("action không trả lời: {reason}")),
                    },
                )
                .await;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp (decision model không chọn được hành động)."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
            _ => {
                steps_done += 1;
                consecutive_failures += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: "decide",
                        target: None,
                        url: &last_url,
                        ok: false,
                        note: Some("thiếu câu trả lời action".into()),
                    },
                )
                .await;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp (thiếu câu trả lời action)."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
        };

        if let Some(conf) = action_conf
            && conf < LOW_CONFIDENCE_THRESHOLD
        {
            steps_done += 1;
            emit_step(
                ctx,
                &*manager,
                StepInfo {
                    run_id_hint: Some(&snap.run_id),
                    action: &chosen_action,
                    target: None,
                    url: &last_url,
                    ok: false,
                    note: Some(format!("confidence={conf:.2} < 0.6")),
                },
            )
            .await;
            return finish_summary(
                &format!(
                    "Chuyển lại cho agent chính vì độ tin cậy thấp ({conf:.2} < 0.6) ở bước {steps_done} tại {last_url}."
                ),
                &last_url,
            );
        }

        match chosen_action.as_str() {
            "done" => {
                steps_done += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: "done",
                        target: None,
                        url: &last_url,
                        ok: true,
                        note: Some("goal done".into()),
                    },
                )
                .await;
                return finish_summary(
                    &format!(
                        "Đã hoàn thành mục tiêu trình duyệt sau {steps_done} bước tại {last_url}{}.",
                        if last_title.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", last_title.trim())
                        }
                    ),
                    &last_url,
                );
            }
            "need_parent" => {
                steps_done += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: "need_parent",
                        target: None,
                        url: &last_url,
                        ok: true,
                        note: Some("need parent assistance".into()),
                    },
                )
                .await;
                return finish_summary(
                    &format!(
                        "Cần agent chính hỗ trợ tiếp ở bước {steps_done} tại {last_url}{}.",
                        if last_title.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", last_title.trim())
                        }
                    ),
                    &last_url,
                );
            }
            _ => {}
        }

        let needs_target = matches!(chosen_action.as_str(), "click" | "type" | "select");
        let chosen_target = if needs_target {
            match decision.answers.get("target") {
                Some(DecisionAnswer::Choice {
                    choice, confidence, ..
                }) => {
                    if let Some(conf) = confidence
                        && *conf < LOW_CONFIDENCE_THRESHOLD
                    {
                        steps_done += 1;
                        emit_step(
                            ctx,
                            &*manager,
                            StepInfo {
                                run_id_hint: Some(&snap.run_id),
                                action: &chosen_action,
                                target: Some(choice.clone()),
                                url: &last_url,
                                ok: false,
                                note: Some(format!("target confidence={conf:.2} < 0.6")),
                            },
                        )
                        .await;
                        return finish_summary(
                            &format!(
                                "Chuyển lại cho agent chính vì độ tin cậy chọn phần tử thấp ({conf:.2} < 0.6) ở bước {steps_done} tại {last_url}."
                            ),
                            &last_url,
                        );
                    }
                    if choice == TARGET_NONE_SENTINEL || !snap.snapshot.refs.contains_key(choice) {
                        steps_done += 1;
                        consecutive_failures += 1;
                        let note =
                            format!("Ref '{choice}' không hợp lệ hoặc không có trong snapshot.");
                        emit_step(
                            ctx,
                            &*manager,
                            StepInfo {
                                run_id_hint: Some(&snap.run_id),
                                action: &chosen_action,
                                target: Some(choice.clone()),
                                url: &last_url,
                                ok: false,
                                note: Some(note.clone()),
                            },
                        )
                        .await;
                        history.push(format!(
                            "step {steps_done}: {chosen_action} {choice} FAILED ({note})"
                        ));
                        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                            return finish_summary(
                                &format!(
                                    "Dừng sau {consecutive_failures} bước thất bại liên tiếp ({note})."
                                ),
                                &last_url,
                            );
                        }
                        continue;
                    }
                    Some(choice.clone())
                }
                _ => {
                    steps_done += 1;
                    consecutive_failures += 1;
                    let note = "Thiếu target cho hành động cần phần tử.".to_string();
                    emit_step(
                        ctx,
                        &*manager,
                        StepInfo {
                            run_id_hint: Some(&snap.run_id),
                            action: &chosen_action,
                            target: None,
                            url: &last_url,
                            ok: false,
                            note: Some(note.clone()),
                        },
                    )
                    .await;
                    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        return finish_summary(
                            &format!(
                                "Dừng sau {consecutive_failures} bước thất bại liên tiếp ({note})."
                            ),
                            &last_url,
                        );
                    }
                    continue;
                }
            }
        } else {
            None
        };

        // 3. For actions that require text (`type`, `select`, `open`), pick a key
        // strictly from `params.fields` via a Choice question. Never invent text.
        let needs_field = matches!(chosen_action.as_str(), "type" | "select" | "open");
        let chosen_field_value = if needs_field {
            if fields.is_empty() {
                steps_done += 1;
                consecutive_failures += 1;
                let note =
                    format!("Không có giá trị nào trong `fields` cho hành động {chosen_action}.");
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: &chosen_action,
                        target: chosen_target.clone(),
                        url: &last_url,
                        ok: false,
                        note: Some(note.clone()),
                    },
                )
                .await;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp ({note})."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
            let mut field_criteria = BTreeMap::new();
            for key in fields.keys() {
                field_criteria.insert(key.clone(), format!("Use parent field '{key}'"));
            }
            if field_criteria.len() == 1 {
                field_criteria.insert(
                    FIELD_NONE_SENTINEL.to_string(),
                    "No matching field key available".to_string(),
                );
            }
            let field_req = DecisionRequest {
                state: format!(
                    "{state_text}\nChosen action: {chosen_action}\nChosen target: {}",
                    chosen_target.as_deref().unwrap_or("-")
                ),
                questions: BTreeMap::from([(
                    "field".to_string(),
                    DecisionQuestion::Choice {
                        instructions:
                            "Select which parent field key provides the text/value for this action."
                                .to_string(),
                        criteria: field_criteria,
                    },
                )]),
                images: Vec::new(),
                deadline: DECISION_DEADLINE,
            };
            let field_res = match run_decision_call(
                &client,
                &field_req,
                &ctx.cancel,
                run_cancel.as_ref(),
            )
            .await
            {
                DecisionWait::Cancelled => return ToolOutcome::cancelled(),
                DecisionWait::RunStopped => {
                    return finish_summary(
                        &format!(
                            "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                        ),
                        &last_url,
                    );
                }
                DecisionWait::Ready(res) => res,
            };

            match manager
                .wait_if_paused_for_session(ctx.session.id(), &ctx.cancel)
                .await
            {
                Ok(RunWaitOutcome::Active) => {}
                Ok(RunWaitOutcome::ResumedAfterPause) => continue,
                Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
                Err(BrowserError::RunStopped(_)) => {
                    return finish_summary(
                        &format!(
                            "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                        ),
                        &last_url,
                    );
                }
                Err(error) => {
                    return finish_summary(
                        &format!("Lỗi trạng thái trình duyệt sau {steps_done} bước: {error}"),
                        &last_url,
                    );
                }
            }

            let field_key = match field_res {
                Ok(res) => match res.answers.get("field") {
                    Some(DecisionAnswer::Choice {
                        choice, confidence, ..
                    }) => {
                        if let Some(conf) = confidence
                            && *conf < LOW_CONFIDENCE_THRESHOLD
                        {
                            steps_done += 1;
                            emit_step(
                                ctx,
                                &*manager,
                                StepInfo {
                                    run_id_hint: Some(&snap.run_id),
                                    action: &chosen_action,
                                    target: chosen_target.clone(),
                                    url: &last_url,
                                    ok: false,
                                    note: Some(format!("field confidence={conf:.2} < 0.6")),
                                },
                            )
                            .await;
                            return finish_summary(
                                &format!(
                                    "Chuyển lại cho agent chính vì độ tin cậy chọn trường nhập liệu thấp ({conf:.2} < 0.6) ở bước {steps_done} tại {last_url}."
                                ),
                                &last_url,
                            );
                        }
                        choice.clone()
                    }
                    _ => String::new(),
                },
                Err(error) => {
                    steps_done += 1;
                    consecutive_failures += 1;
                    emit_step(
                        ctx,
                        &*manager,
                        StepInfo {
                            run_id_hint: Some(&snap.run_id),
                            action: &chosen_action,
                            target: chosen_target.clone(),
                            url: &last_url,
                            ok: false,
                            note: Some(format!("lỗi chọn field: {error}")),
                        },
                    )
                    .await;
                    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        return finish_summary(
                            &format!(
                                "Dừng sau {consecutive_failures} bước thất bại liên tiếp (lỗi chọn field: {error})."
                            ),
                            &last_url,
                        );
                    }
                    continue;
                }
            };

            let Some(val) = (field_key != FIELD_NONE_SENTINEL)
                .then(|| fields.get(&field_key))
                .flatten()
            else {
                steps_done += 1;
                consecutive_failures += 1;
                let note =
                    format!("Từ chối giá trị vì khóa '{field_key}' không có trong `fields`.");
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: &chosen_action,
                        target: chosen_target.clone(),
                        url: &last_url,
                        ok: false,
                        note: Some(note.clone()),
                    },
                )
                .await;
                history.push(format!(
                    "step {steps_done}: rejected unknown field '{field_key}'"
                ));
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp ({note})."
                        ),
                        &last_url,
                    );
                }
                continue;
            };
            Some((field_key, val.clone()))
        } else {
            None
        };

        // 4. Act through the same code paths and policy checks as the F7a tools.
        if run_cancel
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return ToolOutcome::error("Lượt chạy trình duyệt đã đóng trước khi thực hiện bước.");
        }
        let step_result = execute_browser_action(
            ctx,
            &*manager,
            &chosen_action,
            chosen_target.as_deref(),
            chosen_field_value.as_ref(),
            &last_url,
        )
        .await;

        steps_done += 1;
        match step_result {
            StepActionResult::Cancelled => return ToolOutcome::cancelled(),
            StepActionResult::ServiceError(error) => return ToolOutcome::error(error.to_string()),
            StepActionResult::RunStopped => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            StepActionResult::PolicyDenied { url, reason } => {
                let target_desc = chosen_target
                    .as_deref()
                    .and_then(|r| target_criteria.get(r).cloned())
                    .or_else(|| chosen_target.clone());
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: &chosen_action,
                        target: chosen_target.clone(),
                        url: &url,
                        ok: false,
                        note: Some(reason.clone()),
                    },
                )
                .await;
                return finish_summary(
                    &format!(
                        "Chuyển lại cho agent chính vì thao tác bị chính sách/người dùng từ chối ({}, {}): {reason}",
                        chosen_action,
                        target_desc.as_deref().unwrap_or(&url)
                    ),
                    &url,
                );
            }
            StepActionResult::Failed { url, reason } => {
                consecutive_failures += 1;
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: &chosen_action,
                        target: chosen_target.clone(),
                        url: &url,
                        ok: false,
                        note: Some(reason.clone()),
                    },
                )
                .await;
                history.push(format!(
                    "step {steps_done}: {chosen_action} FAILED ({reason})"
                ));
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    return finish_summary(
                        &format!(
                            "Dừng sau {consecutive_failures} bước thất bại liên tiếp (tổng {steps_done} bước, lỗi cuối: {reason})."
                        ),
                        &last_url,
                    );
                }
                continue;
            }
            StepActionResult::Succeeded { url, title, note } => {
                consecutive_failures = 0;
                last_url = url.clone();
                last_title = title.clone();
                emit_step(
                    ctx,
                    &*manager,
                    StepInfo {
                        run_id_hint: Some(&snap.run_id),
                        action: &chosen_action,
                        target: chosen_target.clone(),
                        url: &url,
                        ok: true,
                        note: note.clone(),
                    },
                )
                .await;
                history.push(format!(
                    "step {steps_done}: {chosen_action} {} -> {url}",
                    chosen_target.as_deref().unwrap_or("")
                ));
            }
        }

        // 5. Observe post-action settled state and ask `progress` noul question.
        let post_snap = match manager
            .snapshot(ctx.session.id(), Some(DECISION_SNAPSHOT_CHARS), &ctx.cancel)
            .await
        {
            Ok(s) => {
                last_url = s.url.clone();
                last_title = s.title.clone();
                s.snapshot.text
            }
            Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
            Err(BrowserError::RunStopped(_)) => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            Err(_) => String::new(),
        };

        let progress_req = DecisionRequest {
            state: build_decision_state(
                &goal,
                &last_url,
                &last_title,
                steps_done,
                max_steps,
                &fields,
                &history,
                &post_snap,
            ),
            questions: BTreeMap::from([(
                "progress".to_string(),
                DecisionQuestion::Noul {
                    instructions: "Is the goal done?".to_string(),
                    true_description: Some("The goal has been accomplished.".to_string()),
                    false_description: Some("More browser actions are still needed.".to_string()),
                },
            )]),
            images: Vec::new(),
            deadline: DECISION_DEADLINE,
        };

        let progress_res = match run_decision_call(
            &client,
            &progress_req,
            &ctx.cancel,
            run_cancel.as_ref(),
        )
        .await
        {
            DecisionWait::Cancelled => return ToolOutcome::cancelled(),
            DecisionWait::RunStopped => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            DecisionWait::Ready(res) => res,
        };

        match manager
            .wait_if_paused_for_session(ctx.session.id(), &ctx.cancel)
            .await
        {
            Ok(RunWaitOutcome::Active) => {}
            Ok(RunWaitOutcome::ResumedAfterPause) => continue,
            Err(BrowserError::Cancelled) => return ToolOutcome::cancelled(),
            Err(BrowserError::RunStopped(_)) => {
                return finish_summary(
                    &format!(
                        "Người dùng đã dừng lượt chạy trình duyệt sau {steps_done} bước (URL cuối: {last_url})."
                    ),
                    &last_url,
                );
            }
            Err(_) => {}
        }

        if let Ok(res) = progress_res
            && let Some(DecisionAnswer::Noul { noul }) = res.answers.get("progress")
            && *noul >= LOW_CONFIDENCE_THRESHOLD
        {
            let title_part = if last_title.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", last_title.trim())
            };
            return finish_summary(
                &format!(
                    "Đã hoàn thành mục tiêu trình duyệt sau {steps_done} bước tại {last_url}{title_part}."
                ),
                &last_url,
            );
        }
    }

    finish_summary(
        &format!(
            "Đã đạt giới hạn {max_steps} bước mà chưa hoàn tất mục tiêu (URL cuối: {last_url})."
        ),
        &last_url,
    )
}

async fn execute_browser_action(
    ctx: &ToolContext,
    manager: &dyn Browser,
    action_name: &str,
    target_ref: Option<&str>,
    field: Option<&(String, String)>,
    fallback_url: &str,
) -> StepActionResult {
    match action_name {
        "click" => {
            let Some(element_ref) = target_ref else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu ref cho click".to_string(),
                };
            };
            let args = json!({ "ref": element_ref });
            map_exec_outcome(
                click_checked(ctx, manager, element_ref, "browser_click", &args).await,
                fallback_url,
                None,
            )
        }
        "type" => {
            let Some(element_ref) = target_ref else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu ref cho type".to_string(),
                };
            };
            let Some((field_key, text)) = field else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu giá trị từ fields cho type".to_string(),
                };
            };
            let args = json!({ "ref": element_ref, "field": field_key });
            map_exec_outcome(
                type_checked(
                    ctx,
                    manager,
                    element_ref,
                    text,
                    false,
                    "browser_type",
                    &args,
                )
                .await,
                fallback_url,
                Some(format!("field={field_key}")),
            )
        }
        "select" => {
            let Some(element_ref) = target_ref else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu ref cho select".to_string(),
                };
            };
            let Some((field_key, value)) = field else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu giá trị từ fields cho select".to_string(),
                };
            };
            match manager
                .select(ctx.session.id(), element_ref, value, &ctx.cancel)
                .await
            {
                Ok(res) => StepActionResult::Succeeded {
                    url: res.url,
                    title: res.title,
                    note: Some(format!("field={field_key}")),
                },
                Err(BrowserError::Cancelled) => StepActionResult::Cancelled,
                Err(BrowserError::RunStopped(_)) => StepActionResult::RunStopped,
                Err(error @ BrowserError::Service(_)) => StepActionResult::ServiceError(error),
                Err(error) => StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: error.to_string(),
                },
            }
        }
        "scroll" => match manager
            .scroll(ctx.session.id(), false, 600, &ctx.cancel)
            .await
        {
            Ok(res) => StepActionResult::Succeeded {
                url: res.url,
                title: res.title,
                note: res.scroll.map(|s| format!("y={}", s.scroll_y as i64)),
            },
            Err(BrowserError::Cancelled) => StepActionResult::Cancelled,
            Err(BrowserError::RunStopped(_)) => StepActionResult::RunStopped,
            Err(error @ BrowserError::Service(_)) => StepActionResult::ServiceError(error),
            Err(error) => StepActionResult::Failed {
                url: fallback_url.to_string(),
                reason: error.to_string(),
            },
        },
        "back" => match manager.back(ctx.session.id(), &ctx.cancel).await {
            Ok(res) => StepActionResult::Succeeded {
                url: res.url,
                title: res.title,
                note: Some(format!("settle={}", res.settle.why)),
            },
            Err(BrowserError::Cancelled) => StepActionResult::Cancelled,
            Err(BrowserError::RunStopped(_)) => StepActionResult::RunStopped,
            Err(error @ BrowserError::Service(_)) => StepActionResult::ServiceError(error),
            Err(error) => StepActionResult::Failed {
                url: fallback_url.to_string(),
                reason: error.to_string(),
            },
        },
        "open" => {
            let Some((field_key, url)) = field else {
                return StepActionResult::Failed {
                    url: fallback_url.to_string(),
                    reason: "Thiếu URL từ fields cho open".to_string(),
                };
            };
            let args = json!({ "url": url, "field": field_key });
            map_exec_outcome(
                open_checked(ctx, manager, url, "browser_open", &args).await,
                fallback_url,
                Some(format!("field={field_key}")),
            )
        }
        other => StepActionResult::Failed {
            url: fallback_url.to_string(),
            reason: format!("Hành động không hợp lệ: {other}"),
        },
    }
}

fn map_exec_outcome(
    outcome: BrowserExecOutcome,
    fallback_url: &str,
    note_extra: Option<String>,
) -> StepActionResult {
    match outcome {
        BrowserExecOutcome::Page(res) => StepActionResult::Succeeded {
            url: res.url,
            title: res.title,
            note: note_extra.or_else(|| Some(format!("settle={}", res.settle.why))),
        },
        BrowserExecOutcome::Download(dl) => StepActionResult::Succeeded {
            url: dl.url,
            title: String::new(),
            note: Some(format!("download: {}", dl.saved_path.display())),
        },
        BrowserExecOutcome::PolicyDenied { origin, reason } => StepActionResult::PolicyDenied {
            url: if origin.is_empty() {
                fallback_url.to_string()
            } else {
                origin
            },
            reason,
        },
        BrowserExecOutcome::Cancelled => StepActionResult::Cancelled,
        BrowserExecOutcome::BrowserErr {
            error: BrowserError::RunStopped(_),
            ..
        } => StepActionResult::RunStopped,
        BrowserExecOutcome::BrowserErr {
            error: error @ BrowserError::Service(_),
            ..
        } => StepActionResult::ServiceError(error),
        BrowserExecOutcome::BrowserErr { origin, error } => StepActionResult::Failed {
            url: if origin.is_empty() {
                fallback_url.to_string()
            } else {
                origin
            },
            reason: error.to_string(),
        },
        BrowserExecOutcome::Error(err) => StepActionResult::Failed {
            url: fallback_url.to_string(),
            reason: err,
        },
    }
}

fn action_question() -> DecisionQuestion {
    DecisionQuestion::Choice {
        instructions: "Choose the single next browser action toward the goal.".to_string(),
        criteria: BTreeMap::from([
            (
                "click".to_string(),
                "Click a button, link, or interactive element (requires target ref)".to_string(),
            ),
            (
                "type".to_string(),
                "Type a parent field value into a textbox/searchbox (requires target ref)"
                    .to_string(),
            ),
            (
                "select".to_string(),
                "Select an option in a combobox/select element (requires target ref)".to_string(),
            ),
            (
                "scroll".to_string(),
                "Scroll down to inspect lower content".to_string(),
            ),
            (
                "back".to_string(),
                "Navigate back in browser history".to_string(),
            ),
            (
                "open".to_string(),
                "Open a URL from parent fields".to_string(),
            ),
            (
                "done".to_string(),
                "Goal is already satisfied on the current page".to_string(),
            ),
            (
                "need_parent".to_string(),
                "Need parent agent or owner help to proceed".to_string(),
            ),
        ]),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_decision_state(
    goal: &str,
    url: &str,
    title: &str,
    step: usize,
    max_steps: usize,
    fields: &BTreeMap<String, String>,
    history: &[String],
    snapshot_text: &str,
) -> String {
    let field_keys = if fields.is_empty() {
        "(none)".to_string()
    } else {
        fields.keys().cloned().collect::<Vec<_>>().join(", ")
    };
    let recent = if history.is_empty() {
        "(none)".to_string()
    } else {
        let start = history.len().saturating_sub(5);
        history[start..].join("\n")
    };
    format!(
        "Goal: {goal}\nStep: {step}/{max_steps}\nURL: {url}\nTitle: {title}\nAvailable field keys: {field_keys}\nRecent steps:\n{recent}\n\n{UNTRUSTED_HEADER}\n<untrusted source=\"browser\" url=\"{url}\">\n{snapshot_text}\n</untrusted>"
    )
}

fn finish_summary(summary: &str, url: &str) -> ToolOutcome {
    ToolOutcome::ok(format!("{UNTRUSTED_HEADER}\n{summary}"))
        .with_untrusted("browser")
        .with_untrusted_url(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_target_criteria_caps_at_255_and_prioritizes_interactive_and_goal_matches() {
        let mut entries = Vec::new();
        for i in 1..=280 {
            entries.push(SnapEntry {
                label: format!("e{i}"),
                role: "StaticText".to_string(),
                name: format!("Paragraph item {i}"),
                backend: i,
            });
        }
        // Add interactive nodes and a goal-matching button near the end (> 255).
        entries.push(SnapEntry {
            label: "e281".to_string(),
            role: "searchbox".to_string(),
            name: "Search query".to_string(),
            backend: 281,
        });
        entries.push(SnapEntry {
            label: "e282".to_string(),
            role: "button".to_string(),
            name: "Submit Rust Query".to_string(),
            backend: 282,
        });
        entries.push(SnapEntry {
            label: "e283".to_string(),
            role: "link".to_string(),
            name: "Other link".to_string(),
            backend: 283,
        });

        let criteria = filter_target_criteria(
            &entries,
            "Type rust query and click Submit",
            MAX_TARGET_CRITERIA,
        );
        assert_eq!(criteria.len(), MAX_TARGET_CRITERIA);
        assert!(criteria.contains_key("e281"));
        assert!(criteria.contains_key("e282"));
        assert!(criteria.contains_key("e283"));
        assert_eq!(criteria["e281"], "searchbox Search query");
        assert_eq!(criteria["e282"], "button Submit Rust Query");

        // Also check Ollama 26-option cap keeps top goal-matching interactive elements.
        let ollama_criteria = filter_target_criteria(
            &entries,
            "Type rust query and click Submit",
            OLLAMA_MAX_TARGET_CRITERIA,
        );
        assert_eq!(ollama_criteria.len(), OLLAMA_MAX_TARGET_CRITERIA);
        assert!(ollama_criteria.contains_key("e281"));
        assert!(ollama_criteria.contains_key("e282"));
    }
}
