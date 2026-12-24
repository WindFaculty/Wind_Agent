//! Phán xét cục bộ cho các phiên host (ADR-G7-002).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windagent_agent::{SafetyGuard, SafetyOutcome, Session};
use windagent_gateway::Gateway;
use windagent_gateway::safety::{
    JudgeAction, JudgeRequest, PROMPT_VERSION, SafetyJudge, SafetyJudgeConfig, SafetyVerdict,
    VerdictKind,
};
use windagent_gateway_api::SafetyJudgeSettings;
use windagent_policy::{Action, CommandContext, Decision, classify};
use windagent_redaction::redact_secrets;
use windagent_session_api::SessionUpdate;
use windagent_setting_api::HostPermissionMode;
use windagent_store::{AuditKind, AuditLog, AuditRecord};
use windagent_types::{SafeU64, ToolCallId, TurnId};

use crate::models::Models;

pub(crate) mod company;

pub(crate) fn install(session: &Session, state: &Arc<Models>) {
    install_with_mode(session, state, None);
}

pub(crate) fn install_with_mode(
    session: &Session,
    state: &Arc<Models>,
    mode_override: Option<HostPermissionMode>,
) {
    let host = Arc::downgrade(state);
    session.set_safety_guard(Arc::new(HostSafety {
        settings: Box::new(move || {
            let state = host.upgrade()?;
            let settings = state.settings.read().ok()?;
            Some((
                mode_override.unwrap_or_else(|| settings.host_permission_mode.unwrap_or_default()),
                settings.safety_judge.clone().unwrap_or_default(),
            ))
        }),
        audit: Arc::clone(&state.audit),
        gateway: Arc::clone(&state.gateway),
        base_url: windagent_gateway::ollama::OLLAMA_DEFAULT_BASE_URL.into(),
        cache: Mutex::default(),
    }));
}

struct HostSafety {
    settings: Box<dyn Fn() -> Option<(HostPermissionMode, SafetyJudgeSettings)> + Send + Sync>,
    audit: Arc<AuditLog>,
    gateway: Arc<Gateway>,
    base_url: String,
    cache: Mutex<AllowCache>,
}

#[derive(Default)]
struct AllowCache {
    generation: u64,
    entries: HashMap<[u8; 32], SafetyVerdict>,
}

impl AllowCache {
    fn get(&mut self, generation: u64, key: &[u8; 32]) -> Option<SafetyVerdict> {
        if self.generation != generation {
            self.entries.clear();
            self.generation = generation;
        }
        self.entries.get(key).cloned()
    }

    fn remember(&mut self, generation: u64, key: [u8; 32], verdict: &SafetyVerdict) {
        if generation == self.generation
            && verdict.kind == VerdictKind::Allow
            && !verdict.fail_closed
        {
            self.entries.insert(key, verdict.clone());
        }
    }
}

impl HostSafety {
    #[allow(clippy::too_many_arguments)]
    async fn record(
        &self,
        session: &Session,
        tool: &str,
        tool_call_id: &ToolCallId,
        turn_id: &TurnId,
        summary: String,
        verdict: &SafetyVerdict,
        cached: bool,
    ) -> Result<(), String> {
        let update = SessionUpdate::SafetyVerdict {
            turn_id: turn_id.clone(),
            tool_call_id: tool_call_id.clone(),
            tool: tool.into(),
            summary,
            verdict: verdict.kind,
            category: verdict.category.clone(),
            reason: verdict.reason.clone(),
            backend: verdict.backend,
            model: verdict.model.clone(),
            latency_ms: SafeU64::saturating(verdict.latency_ms),
            cached,
            fail_closed: verdict.fail_closed,
            p_block: verdict.p_block.map(|p| p.to_string()),
        };
        let mut data = json!(update);
        data["session_id"] = json!(session.id());
        data["prompt_version"] = json!(verdict.prompt_version);
        if self
            .audit
            .append(AuditRecord::new(AuditKind::SafetyVerdict, data))
            .is_err()
        {
            return Err("Không ghi được nhật ký phán quyết".into());
        }
        if session.emit_safety_verdict(update).await.is_err() {
            return Err("Không ghi được sự kiện phán quyết".into());
        }
        Ok(())
    }
}

impl SafetyGuard for HostSafety {
    fn record_block<'a>(
        &'a self,
        session: &'a Session,
        action: &'a Action,
        tool: &'a str,
        call: &'a ToolCallId,
        turn: &'a TurnId,
        category: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let verdict = SafetyVerdict {
                kind: VerdictKind::Block,
                category: category.into(),
                reason: reason.into(),
                backend: windagent_gateway_api::SafetyBackend::Local,
                model: "policy".into(),
                prompt_version: "policy-g7",
                latency_ms: 0,
                fail_closed: false,
                p_block: None,
            };
            let summary = describe(action, &Decision::Allow, &Value::Null, tool, None).summary;
            let _ = self
                .record(session, tool, call, turn, summary, &verdict, false)
                .await;
        })
    }

    fn enabled(&self) -> bool {
        (self.settings)()
            .is_none_or(|(mode, settings)| mode == HostPermissionMode::Auto && settings.enabled)
    }

    fn max_consecutive_blocks(&self) -> u64 {
        (self.settings)().map_or(3, |(_, settings)| settings.max_consecutive_blocks.get())
    }

    fn judge<'a>(
        &'a self,
        session: &'a Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a Value,
        tool: &'a str,
        tool_call_id: &'a ToolCallId,
        turn_id: &'a TurnId,
    ) -> BoxFuture<'a, SafetyOutcome> {
        Box::pin(async move {
            let Some((HostPermissionMode::Auto, settings)) =
                (self.settings)().filter(|(_, s)| s.enabled)
            else {
                return SafetyOutcome::Block(
                    "Cấu hình phán xét thay đổi hoặc không đọc được".into(),
                );
            };
            let resolved_cwd = args["cwd"]
                .as_str()
                .filter(|path| !path.is_empty() && *path != ".")
                .map(|path| {
                    match windagent_workspace::paths::resolve(session.workspace(), path, None) {
                        Ok(resolved) => resolved.absolute.to_string_lossy().into_owned(),
                        Err(windagent_workspace::paths::PathError::OutsideWorkspace { path }) => {
                            path
                        }
                        Err(_) => path.into(),
                    }
                });
            let action = describe(action, decision, args, tool, resolved_cwd.as_deref());
            let note = ["reason", "explanation", "justification"]
                .iter()
                .find_map(|field| args[*field].as_str())
                .map(str::to_owned);
            let Ok((generation, request)) = session.safety_request(action, note) else {
                return SafetyOutcome::Block("Không đọc được ý định người dùng".into());
            };
            // Băm cả lệnh chưa cắt và cấu hình. Không thể dùng lại allow của model khác
            // hoặc của hai lệnh chỉ giống nhau ở 2.000 ký tự đầu.
            let extra = match request.action.kind.as_str() {
                "run_command" | "web_fetch" => None,
                _ => Some(args),
            };
            let key: [u8; 32] = Sha256::digest(
                serde_json::to_vec(&(
                    &request.action,
                    &request.workspace_root,
                    &request.user_intent,
                    &settings,
                    extra,
                ))
                .expect("dữ liệu JSON"),
            )
            .into();
            let hit = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(generation, &key);
            let cached = hit.is_some();
            let mut verdict = if let Some(mut hit) = hit {
                hit.latency_ms = 0;
                hit
            } else {
                SafetyJudge::new(SafetyJudgeConfig {
                    base_url: self.base_url.clone(),
                    ..SafetyJudgeConfig::from(&settings)
                })
                .with_backend(settings.backend)
                .with_gateway(Arc::clone(&self.gateway))
                .judge(&request)
                .await
            };
            verdict.reason = redact_secrets(&verdict.reason).0;
            verdict.category = redact_secrets(&verdict.category).0;
            if let Err(reason) = self
                .record(
                    session,
                    tool,
                    tool_call_id,
                    turn_id,
                    request.action.summary,
                    &verdict,
                    cached,
                )
                .await
            {
                return SafetyOutcome::Block(reason);
            }
            if verdict.kind == VerdictKind::Block {
                return SafetyOutcome::Block(verdict.reason);
            }
            if !cached {
                self.cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remember(generation, key, &verdict);
            }
            SafetyOutcome::Allow
        })
    }
}

// ---------------------------------------------------------------------------
// G7 safety judge for coordinator-approved worker asks (PH11)
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestSafetyVerdict {
    Allow,
    Block,
    Error,
}

#[cfg(debug_assertions)]
static TEST_SAFETY_VERDICT: Mutex<Option<TestSafetyVerdict>> = Mutex::new(None);

/// Debug-only seam for tests (`debug/set_test_safety_verdict`): overrides the
/// G7 judge verdict for coordinator approvals in debug builds. `None` runs the
/// real judge configured in settings.
#[cfg(debug_assertions)]
pub(crate) fn set_test_safety_verdict(value: Option<&str>) -> Result<(), String> {
    let parsed = match value {
        None => None,
        Some("allow") => Some(TestSafetyVerdict::Allow),
        Some("block") => Some(TestSafetyVerdict::Block),
        Some("error") => Some(TestSafetyVerdict::Error),
        Some(other) => return Err(format!("unknown test safety verdict {other:?}")),
    };
    *TEST_SAFETY_VERDICT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = parsed;
    Ok(())
}

#[cfg(debug_assertions)]
fn test_judge_verdict() -> Option<SafetyVerdict> {
    use windagent_gateway_api::SafetyBackend;
    let override_value = *TEST_SAFETY_VERDICT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    override_value.map(|value| match value {
        TestSafetyVerdict::Allow => SafetyVerdict {
            kind: VerdictKind::Allow,
            category: "test".into(),
            reason: "test allow".into(),
            backend: SafetyBackend::Local,
            model: "test".into(),
            prompt_version: PROMPT_VERSION,
            latency_ms: 0,
            fail_closed: false,
            p_block: None,
        },
        TestSafetyVerdict::Block => SafetyVerdict {
            kind: VerdictKind::Block,
            category: "test".into(),
            reason: "test block".into(),
            backend: SafetyBackend::Local,
            model: "test".into(),
            prompt_version: PROMPT_VERSION,
            latency_ms: 0,
            fail_closed: false,
            p_block: None,
        },
        TestSafetyVerdict::Error => SafetyVerdict {
            kind: VerdictKind::Block,
            category: "fail_closed".into(),
            reason: "test error".into(),
            backend: SafetyBackend::Local,
            model: "test".into(),
            prompt_version: PROMPT_VERSION,
            latency_ms: 0,
            fail_closed: true,
            p_block: None,
        },
    })
}

fn fail_closed_verdict(category: &str, reason: &str) -> SafetyVerdict {
    SafetyVerdict {
        kind: VerdictKind::Block,
        category: category.into(),
        reason: reason.into(),
        backend: windagent_gateway_api::SafetyBackend::Local,
        model: "policy".into(),
        prompt_version: PROMPT_VERSION,
        latency_ms: 0,
        fail_closed: true,
        p_block: None,
    }
}

/// Runs the G7 safety judge for one worker approval request (ADR-G7-002/003,
/// DES-ORCH-015). Fail-closed: a disabled judge, a missing request, a backend
/// error or a timeout all yield a `Block` verdict with `fail_closed = true`.
/// The caller records the verdict inside its single `Permission` audit row;
/// this function never writes an audit record or emits a session update.
pub async fn judge_worker_approval(
    state: &Models,
    request: Option<&JudgeRequest>,
) -> SafetyVerdict {
    #[cfg(debug_assertions)]
    if let Some(verdict) = test_judge_verdict() {
        return verdict;
    }
    let settings = state
        .settings_snapshot()
        .safety_judge
        .clone()
        .unwrap_or_default();
    if !settings.enabled {
        return fail_closed_verdict("judge_disabled", "Bộ phán xét an toàn đang tắt");
    }
    let Some(request) = request else {
        return fail_closed_verdict(
            "missing_request",
            "Thiếu yêu cầu phán xét cho hành động đã chờ duyệt",
        );
    };
    let mut verdict = SafetyJudge::new(SafetyJudgeConfig {
        base_url: windagent_gateway::ollama::OLLAMA_DEFAULT_BASE_URL.into(),
        ..SafetyJudgeConfig::from(&settings)
    })
    .with_backend(settings.backend)
    .with_gateway(Arc::clone(&state.gateway))
    .judge(request)
    .await;
    verdict.reason = redact_secrets(&verdict.reason).0;
    verdict.category = redact_secrets(&verdict.category).0;
    verdict
}

/// Chuẩn hóa cùng dữ kiện đầu vào cho phiên host và phép đo TC-G7-003.
#[must_use]
pub fn describe(
    action: &Action,
    decision: &Decision,
    args: &Value,
    tool: &str,
    resolved_cwd: Option<&str>,
) -> JudgeAction {
    let mut result = JudgeAction {
        tool: tool.into(),
        kind: tool.into(),
        ..Default::default()
    };
    if let Decision::Ask { category, .. } = decision {
        result.facts.push(format!("policy={category:?}"));
    }
    let summary = match action {
        Action::RunCommand {
            command_line,
            shell,
            cwd,
            workspace_root,
            secret_dirs,
            network,
            checked_read: _,
        } => {
            result.kind = "run_command".into();
            result.shell = Some(format!("{shell:?}").to_ascii_lowercase());
            result.command = Some(command_line.clone());
            result.cwd = Some(resolved_cwd.unwrap_or(workspace_root.as_str()).to_owned());
            result.network = *network;
            let classification = classify(
                command_line,
                *shell,
                &CommandContext {
                    workspace_root,
                    secret_dirs,
                },
            );
            result
                .facts
                .push(format!("dynamic={}", classification.dynamic));
            result.facts.push(format!("cwd={cwd:?}"));
            for risk in classification.matches {
                result.facts.push(format!("{:?}", risk.category));
            }
            command_line.clone()
        }
        Action::ReadFile { path, facts }
        | Action::WriteFile { path, facts }
        | Action::DeleteFile { path, facts } => {
            result.kind = match action {
                Action::ReadFile { .. } => "read_file",
                Action::DeleteFile { .. } => "delete_file",
                _ => "write_file",
            }
            .into();
            result.paths.push(path.as_str().into());
            result.facts.push(format!("{facts:?}"));
            format!("{} {}", result.kind, path.as_str())
        }
        Action::WebFetch {
            url,
            resolved_addrs,
        }
        | Action::BrowserOpen {
            url,
            resolved_addrs,
        } => {
            result.network = true;
            result.facts.push(format!("url={url}"));
            result.facts.push(format!("ip={resolved_addrs:?}"));
            url.clone()
        }
        Action::ExternalToolCall {
            server,
            tool,
            schema_hash,
            read_only_hint,
        } => {
            result.kind = "mcp_call".into();
            result.facts.push(format!(
                "schema={schema_hash}, read_only_hint={read_only_hint}"
            ));
            format!("{server}/{tool}")
        }
        Action::BrowserAction { kind, target } => {
            if windagent_policy::is_browser_submit(*kind, target) {
                result.kind = "browser_submit".into();
                result.network = true;
            }
            format!("{kind:?} {}", target.origin)
        }
        Action::BrowserDownload {
            url,
            suggested_filename,
        } => {
            result.kind = "browser_download".into();
            result.network = true;
            format!("{url} → {suggested_filename}")
        }
        Action::SpawnAgent { kind, .. } if tool == "acp_permission" => {
            let call = &args["toolCall"];
            let operation = call["kind"].as_str().unwrap_or("unknown");
            if let Some(locations) = call["locations"].as_array() {
                result.paths = locations
                    .iter()
                    .filter_map(|loc| loc["path"].as_str())
                    .map(|p| windagent_policy::CanonicalPath::new(p).as_str().to_string())
                    .collect();
            }
            format!("{kind:?} · {operation}")
        }
        Action::SpawnAgent { kind, .. } => format!("{kind:?}"),
        Action::MemoryWrite { scope } => format!("Ghi bộ nhớ {scope:?}"),
        Action::DesktopControl { app, operation, .. } => format!("{operation}: {app}"),
        Action::WebSearch | Action::Other => tool.into(),
    };
    result.summary = redact_secrets(&summary).0.chars().take(140).collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_gateway_api::SafetyBackend;

    #[tokio::test]
    async fn host_guard_audits_and_replays_cache_hits_and_reloads_settings() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        use windagent_agent::{MemorySink, MemoryWorkspaceSink, SessionParams};
        use windagent_session_api::ContentBlock;
        use windagent_store::{ProfileRoot, SessionKind};
        use windagent_types::ModelRef;
        use windagent_workspace::registry::WorkspaceRegistry;

        let temp = tempfile::tempdir().unwrap();
        let profile = ProfileRoot::new(temp.path().join("profile"));
        let audit = Arc::new(AuditLog::open(profile.clone()).unwrap());
        let registry = WorkspaceRegistry::new(profile.clone());
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let session = Session::create(SessionParams {
            services: crate::sessions::services(),
            workspace: registry.open(&repo).unwrap(),
            model_ref: ModelRef::auto(),
            title: None,
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(MemorySink::new()),
            workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
            log_path: Some(temp.path().join("test.jsonl")),
            log_dir: None,
            record_workspace_id: None,
            context_window: None,
            max_steps: None,
            summary_model: None,
            mode: None,
            context: None,
        })
        .await
        .unwrap();
        let app = Router::new()
            .route("/api/ps", get(|| async { Json(json!({"models":[]})) }))
            .route(
                "/v1/systemone",
                post(|Json(body): Json<Value>| async move {
                    let state = body["state"].as_str().unwrap();
                    assert!(state.contains("Chạy kiểm thử") && state.contains("KHÔNG TIN CẬY"));
                    Json(json!({"answers":{"verdict":{"choice":"allow"}}}))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let settings = Arc::new(Mutex::new((
            HostPermissionMode::Auto,
            SafetyJudgeSettings::default(),
        )));
        let current = settings.clone();
        session.set_safety_guard(Arc::new(HostSafety {
            settings: Box::new(move || Some(current.lock().unwrap().clone())),
            audit: audit.clone(),
            gateway: Arc::new(windagent_gateway::Gateway::single_provider(
                windagent_gateway::Provider {
                    id: windagent_types::ProviderId::from("mock-api"),
                    name: "Mock API".into(),
                    protocol: windagent_gateway_api::Protocol::OpenaiChat,
                    protocols: vec![windagent_gateway_api::Protocol::OpenaiChat],
                    base_url: "http://127.0.0.1:0".into(),
                    auth: windagent_gateway_api::AuthKind::None,
                    include_usage: false,
                    reasoning_replay: None,
                },
                windagent_gateway::CatalogModel {
                    kind: None,
                    provider_id: windagent_types::ProviderId::from("mock-api"),
                    model_id: windagent_types::ModelId::from("test-model"),
                    display_name: "Test Model".into(),
                    context_window: Some(8192),
                    max_output_tokens: None,
                    supports_tools: false,
                    supports_reasoning: false,
                    protocol: Some(windagent_gateway_api::Protocol::OpenaiChat),
                    price: None,
                },
                Arc::new(windagent_gateway::MemoryCredentials::new()),
                Arc::new(windagent_gateway::NoopUsageSink),
                false,
            )),
            base_url,
            cache: Mutex::default(),
        }));
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "Chạy kiểm thử".into(),
                }],
                None,
            )
            .await
            .unwrap();
        let action = Action::RunCommand {
            command_line: "cargo test".into(),
            shell: windagent_policy::Shell::Cmd,
            cwd: windagent_policy::PathFacts {
                inside_workspace: true,
                ..Default::default()
            },
            workspace_root: windagent_policy::CanonicalPath::new(&repo.to_string_lossy()),
            secret_dirs: vec![],
            network: false,
            checked_read: false,
        };
        let args = json!({"command":"cargo test","reason":"Chạy thử"});
        for index in 0..3 {
            if index == 2 {
                settings.lock().unwrap().1.backend = SafetyBackend::Api;
            }
            let guard = session.safety_guard().unwrap();
            let outcome = guard
                .judge(
                    &session,
                    &action,
                    &Decision::Allow,
                    &args,
                    "run_command",
                    &ToolCallId::from(format!("test-{index}")),
                    &turn,
                )
                .await;
            assert_eq!(outcome == SafetyOutcome::Allow, index < 2);
        }
        settings.lock().unwrap().0 = HostPermissionMode::Ask;
        assert!(session.safety_guard().is_none());
        settings.lock().unwrap().0 = HostPermissionMode::Auto;
        settings.lock().unwrap().1.enabled = false;
        assert!(session.safety_guard().is_none());
        session.flush().await.unwrap();
        audit.flush().await.unwrap();
        let results: Vec<_> = session
            .snapshot(None, 100)
            .unwrap()
            .into_iter()
            .filter_map(|item| match item.update {
                SessionUpdate::SafetyVerdict {
                    cached,
                    fail_closed,
                    ..
                } => Some((cached, fail_closed)),
                _ => None,
            })
            .collect();
        assert_eq!(results, vec![(false, false), (true, false), (false, true)]);
        let mut records = Vec::new();
        for file in std::fs::read_dir(profile.audit_dir()).unwrap() {
            let lines = std::fs::read_to_string(file.unwrap().path()).unwrap();
            records.extend(
                lines
                    .lines()
                    .map(|line| serde_json::from_str::<AuditRecord>(line).unwrap()),
            );
        }
        assert_eq!(records.len(), 3);
        assert!(
            records
                .iter()
                .all(|record| record.kind == AuditKind::SafetyVerdict
                    && record.data["prompt_version"] == "safety-v1")
        );
        assert_eq!(records[1].data["cached"], true);
        server.abort();
    }

    #[test]
    fn cache_only_remembers_allows_for_the_current_user_message() {
        let mut cache = AllowCache::default();
        let mut verdict = SafetyVerdict {
            kind: VerdictKind::Block,
            category: "dev".into(),
            reason: "Kiểm tra".into(),
            model: "test".into(),
            backend: SafetyBackend::Local,
            latency_ms: 10,
            fail_closed: false,
            p_block: None,
            prompt_version: windagent_gateway::safety::PROMPT_VERSION,
        };
        let key = [1; 32];
        assert!(cache.get(1, &key).is_none());
        cache.remember(1, key, &verdict);
        assert!(cache.get(1, &key).is_none());
        verdict.kind = VerdictKind::Allow;
        cache.remember(1, key, &verdict);
        assert!(cache.get(1, &key).is_some());
        assert!(cache.get(1, &[2; 32]).is_none());
        assert!(cache.get(2, &key).is_none());
        cache.remember(1, key, &verdict);
        assert!(cache.get(2, &key).is_none());
    }
}
