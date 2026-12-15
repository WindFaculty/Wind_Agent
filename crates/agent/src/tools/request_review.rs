//! `request_review`: cổng review duy nhất của phiên cha (M4 P5.1, A5 §3.2).
//!
//! Tool chỉ tạo `SpawnRequest` Internal/Plan/Shared kèm `ReviewSpawn`
//! (focus/since) và limits reviewer qua `SpawnLimits::review_from_env`
//! (mặc định L3 20 bước/420 giây). Packet (spec, checklist, ledger, diff đã
//! kẹp) do host dựng trong `spawn_inner` và thay `task` thành văn bản
//! reviewer — cha không chọn hay sửa được phần reviewer nhìn thấy.
//!
//! Kết quả trả về là marker tối thiểu (CT-5): verdict suy từ dòng
//! `VERDICT:` của output thô, timeout/host-error không bao giờ thành
//! `ready`. Output thô được lưu ở `.windagent/review/rev-<n>.md`; parse
//! finding đầy đủ và lọc false-positive thuộc P5.2.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::{SessionMode, ToolKind};

use crate::review::{ReviewMarker, ReviewVerdict, parse_verdict_line};
use crate::session::Item;
use crate::subagent::{
    AgentTarget, Isolation, ReviewSpawn, SpawnLimits, SpawnOutcome, SpawnRequest, SubagentService,
};
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

/// Độ dài tối đa của `focus` sau khi lọc một dòng (ký tự).
pub const MAX_FOCUS_CHARS: usize = 500;
/// Cụm host ghi vào text khi deadline hết hạn (xem `run_internal` ở host):
/// tool nhận diện timeout qua cụm này để marker không bao giờ là `ready`.
const TIMEOUT_TEXT: &str = "review timed out after";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestReviewParams {
    /// Một dòng nêu rõ điều cha muốn reviewer chú ý nhất (tối đa 500 ký tự).
    #[serde(default)]
    pub focus: Option<String>,
    /// Review id trước như `rev-3`: yêu cầu re-review phạm vi hẹp cho các fix
    /// sau lần review đó; không nhận diện được thì bỏ qua.
    #[serde(default)]
    pub since: Option<String>,
}

pub struct RequestReview;

fn clean_focus(focus: Option<String>) -> String {
    focus
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_FOCUS_CHARS)
        .collect()
}

fn clean_since(since: Option<String>) -> Option<String> {
    since
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Số review trước đó trong phiên (mỗi lần gọi để lại một tool result):
/// rev tiếp theo = số này + 1, xác định thuần từ items đã persist.
fn next_rev(items: &[(u64, Item)]) -> u32 {
    let prior = items
        .iter()
        .filter(
            |(_, item)| matches!(item, Item::ToolResult { tool, .. } if tool == "request_review"),
        )
        .count();
    u32::try_from(prior).unwrap_or(u32::MAX) + 1
}

/// Ghi output thô của reviewer xuống `.windagent/review/rev-<n>.md` và sinh
/// thư mục `.gitignore` chứa `*` để artifact không lọt vào patch. Trả đường
/// dẫn hiển thị tương đối (dấu `/`) cho marker; `None` khi ghi hỏng — review
/// vẫn trả marker, chỉ không có raw.
fn write_raw_artifact(dir: &Path, rev: u32, text: &str) -> Option<String> {
    std::fs::create_dir_all(dir).ok()?;
    let gitignore = dir.join(".gitignore");
    if !gitignore.exists() {
        let _ = std::fs::write(&gitignore, "*\n");
    }
    let name = format!("rev-{rev}.md");
    std::fs::write(dir.join(&name), text).ok()?;
    Some(format!(".windagent/review/{name}"))
}

/// Chạy một lần review qua service và map về kết quả tool: lỗi host/timeout
/// là kết quả lỗi kèm partial text, hủy là cancelled, còn lại là marker tối
/// thiểu. Tách khỏi `execute` để test bằng fake service không cần dựng
/// Session — request vẫn chứa `Arc<Session>` cha như đường thật.
async fn run_review(
    service: Arc<dyn SubagentService>,
    request: SpawnRequest,
    artifact_dir: &Path,
    rev: u32,
) -> ToolOutcome {
    let outcome: SpawnOutcome = match service.spawn(request).await {
        Ok(outcome) => outcome,
        Err(error) => {
            return ToolOutcome::error(format!(
                "request_review failed: {error}. Continue without a review verdict; \
                 state that no independent review ran in your final answer."
            ))
            .with_untrusted("agent:internal");
        }
    };
    if outcome.cancelled {
        return ToolOutcome::cancelled().with_untrusted(outcome.untrusted_source);
    }
    let raw = write_raw_artifact(artifact_dir, rev, &outcome.text);
    let timeout = outcome.text.contains(TIMEOUT_TEXT);
    let verdict = if timeout || outcome.is_error {
        ReviewVerdict::Invalid
    } else {
        parse_verdict_line(&outcome.text).unwrap_or(ReviewVerdict::Invalid)
    };
    let marker = ReviewMarker {
        rev,
        verdict,
        findings: Vec::new(),
        dropped: 0,
        pre_existing: 0,
        timeout,
        raw,
    };
    let line = marker.render_line();
    if outcome.is_error {
        // Timeout/lỗi: partial text đi kèm marker invalid, không bao giờ ready.
        ToolOutcome::error(format!("{line}\n{}", outcome.text))
            .with_untrusted(outcome.untrusted_source)
    } else {
        ToolOutcome::ok(line).with_untrusted(outcome.untrusted_source)
    }
}

impl Tool for RequestReview {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "request_review".to_string(),
            description: "Request an independent review of the changes made in this session. The host builds the review packet itself (requirements, checklist, verification ledger, changed files, capped BASE..HEAD diff); you cannot choose or edit what the reviewer sees. The reviewer is a fresh read-only child agent (Plan mode, read-only tools, capped steps and wall clock): it cannot run commands or edit files, so it judges the diff and the recorded test evidence. Returns a compact REVIEW marker (rev, verdict, timeout, raw artifact path); the full reviewer output is saved at the raw= path, not returned inline. Fix Critical and Important findings before finishing, then re-run your probes; use `since` (e.g. rev-3) for a scoped re-review of the fixes after a previous review. `focus` is one optional line naming the spec sentence or risk you care most about. A timeout is an error result, never a ready verdict.".to_string(),
            parameters: params_schema::<RequestReviewParams>(),
            kind: ToolKind::Agent,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: RequestReviewParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Invalid parameters: {error}"))
                        .without_untrusted();
                }
            };
            // Chỉ Normal/Autonomous gọi review được (Auto đã qua mode gate
            // như Normal). Plan/Spec bị chặn hai lớp: mode gate từ chối
            // ToolKind::Agent, và kiểm tra trực tiếp này cho lỗi rõ ràng.
            match ctx.session.mode() {
                Ok(SessionMode::Normal | SessionMode::Autonomous) => {}
                Ok(mode) => {
                    return ToolOutcome::error(format!(
                        "request_review is not available in {mode:?} mode: it spawns a \
                         read-only reviewer child. Call it from a Normal or Autonomous \
                         session instead."
                    ))
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "request_review cannot check the session mode: {error}"
                    ))
                    .without_untrusted();
                }
            }
            let service = match ctx.session.subagent_service() {
                Ok(Some(service)) => service,
                Ok(None) => {
                    return ToolOutcome::error(
                        "request_review failed: no subagent service is installed in this \
                         host, so no reviewer child can run. Continue without a review \
                         verdict and say so in your final answer."
                            .to_string(),
                    )
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "request_review cannot reach the subagent service: {error}"
                    ))
                    .without_untrusted();
                }
            };
            let focus = clean_focus(params.focus);
            let since = clean_since(params.since);
            let rev = ctx
                .session
                .items()
                .map(|items| next_rev(&items))
                .unwrap_or(1);
            let request = SpawnRequest {
                target: AgentTarget::Internal,
                // Host thay task bằng văn bản reviewer + packet khi review
                // là Some; ở đây task chỉ giữ focus cho tiêu đề/log.
                task: focus.clone(),
                model_ref: None,
                mode: Some(SessionMode::Plan),
                isolation: Isolation::Shared,
                limits: SpawnLimits::review_from_env(),
                review: Some(ReviewSpawn { focus, since }),
                parent: ctx.session.clone(),
                parent_turn_id: ctx.turn_id.clone(),
                tool_call_id: ctx.tool_call_id.clone(),
                cancel: ctx.cancel.clone(),
            };
            let artifact_dir = ctx.workspace.root().join(".windagent").join("review");
            run_review(service, request, &artifact_dir, rev).await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_protocol::v3::{ItemId, ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_store::ProfileRoot;
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use crate::session::{Item, Session, SessionParams};
    use windagent_store::SessionKind;

    #[derive(Debug)]
    struct Captured {
        target: AgentTarget,
        mode: Option<SessionMode>,
        isolation: Isolation,
        limits: SpawnLimits,
        review: Option<ReviewSpawn>,
        task: String,
    }

    /// Fake SubagentService: ghi lại request và trả SpawnOutcome soạn sẵn,
    /// không dựng phiên con thật.
    struct FakeService {
        captured: Arc<Mutex<Option<Captured>>>,
        reply: String,
        reply_is_error: bool,
    }

    impl SubagentService for FakeService {
        fn spawn<'a>(
            &'a self,
            request: SpawnRequest,
        ) -> BoxFuture<'a, Result<SpawnOutcome, String>> {
            *self.captured.lock().expect("captured lock") = Some(Captured {
                target: request.target.clone(),
                mode: request.mode,
                isolation: request.isolation,
                limits: request.limits,
                review: request.review.clone(),
                task: request.task.clone(),
            });
            let reply = self.reply.clone();
            let is_error = self.reply_is_error;
            Box::pin(async move {
                Ok(SpawnOutcome {
                    text: reply,
                    is_error,
                    cancelled: false,
                    untrusted_source: "agent:internal".to_string(),
                    child_session_id: None,
                })
            })
        }
    }

    fn test_workspace() -> (TempDir, Arc<windagent_workspace::registry::Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<windagent_workspace::registry::Workspace>,
        log_path: PathBuf,
        mode: Option<SessionMode>,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(crate::sink::MemorySink::new()),
            workspace_sink: Arc::new(crate::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode,
            context: None,
        })
        .await
        .expect("create session")
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<windagent_workspace::registry::Workspace>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: None,
        }
    }

    #[tokio::test]
    async fn spawns_plan_child_with_packet_and_limits() {
        // Packet do host dựng (brief Scope) nên fake service ở tầng agent
        // khẳng định hình dạng request review; nội dung packet được phủ bởi
        // review::packet (collect/render) và review::prompt ở trên.
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            Some(SessionMode::Autonomous),
        )
        .await;
        let captured = Arc::new(Mutex::new(None));
        let fake = Arc::new(FakeService {
            captured: Arc::clone(&captured),
            reply: "## Findings\nnone\nVERDICT: ready\n".to_string(),
            reply_is_error: false,
        });
        let service: Arc<dyn SubagentService> = fake;
        session.set_subagent_service(service).expect("attach fake");
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));

        let outcome = RequestReview
            .execute(
                &ctx,
                json!({"focus": "the least certain row R2", "since": "rev-1"}),
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.contains("REVIEW rev=1 verdict=ready"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("raw=.windagent/review/rev-1.md"),
            "{}",
            outcome.text
        );
        let raw_path = workspace
            .root()
            .join(".windagent")
            .join("review")
            .join("rev-1.md");
        let raw = std::fs::read_to_string(&raw_path).expect("raw artifact written");
        assert!(raw.contains("VERDICT: ready"), "{raw}");

        let captured = captured
            .lock()
            .expect("captured lock")
            .take()
            .expect("spawned");
        assert_eq!(captured.target, AgentTarget::Internal);
        assert_eq!(captured.mode, Some(SessionMode::Plan));
        assert_eq!(captured.isolation, Isolation::Shared);
        // Limits của reviewer: mặc định L3 (20/420) khi env sạch; so với
        // chính review_from_env để test không phụ thuộc env của máy chạy.
        assert_eq!(captured.limits, SpawnLimits::review_from_env());
        if std::env::var("WINDAGENT_REVIEW_MAX_STEPS").is_err() {
            assert_eq!(captured.limits.max_steps, Some(20), "mặc định L3");
        }
        if std::env::var("WINDAGENT_REVIEW_TIMEOUT_SECS").is_err() {
            assert_eq!(captured.limits.timeout_s, Some(420), "mặc định L3");
        }
        let review = captured.review.expect("review spawn");
        assert_eq!(review.focus, "the least certain row R2");
        assert_eq!(review.since.as_deref(), Some("rev-1"));
        assert_eq!(captured.task, "the least certain row R2");

        // Timeout: lỗi kèm partial text, marker invalid + timeout=true.
        let captured2 = Arc::new(Mutex::new(None));
        let fake2 = Arc::new(FakeService {
            captured: Arc::clone(&captured2),
            reply: "partial findings\nreview timed out after 420 s; no verdict".to_string(),
            reply_is_error: true,
        });
        let service2: Arc<dyn SubagentService> = fake2;
        session
            .set_subagent_service(service2)
            .expect("attach fake2");
        let outcome = RequestReview.execute(&ctx, json!({})).await;
        assert!(outcome.is_error, "timeout phải là error result");
        assert!(
            outcome.text.contains("verdict=invalid") && outcome.text.contains("timeout=true"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("partial findings"),
            "{}",
            outcome.text
        );
        assert!(
            outcome
                .text
                .contains("review timed out after 420 s; no verdict"),
            "{}",
            outcome.text
        );
    }

    #[tokio::test]
    async fn blocked_in_plan_mode_before_spawning() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            Some(SessionMode::Plan),
        )
        .await;
        let captured = Arc::new(Mutex::new(None));
        let fake = Arc::new(FakeService {
            captured: Arc::clone(&captured),
            reply: "VERDICT: ready".to_string(),
            reply_is_error: false,
        });
        let service: Arc<dyn SubagentService> = fake;
        session.set_subagent_service(service).expect("attach fake");
        let ctx = tool_context(session, Arc::clone(&workspace));

        let outcome = RequestReview.execute(&ctx, json!({})).await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.contains("not available in Plan mode"),
            "{}",
            outcome.text
        );
        assert!(
            captured.lock().expect("captured lock").is_none(),
            "Plan mode không được spawn reviewer"
        );

        // Mode gate sẵn có cũng chặn ToolKind::Agent trong Plan/Spec.
        assert!(!crate::mode_gate::mode_gate_allows(
            SessionMode::Plan,
            "request_review",
            ToolKind::Agent,
            &json!({}),
            &[windagent_policy::Action::Other],
            dir.path(),
        ));
    }

    #[test]
    fn focus_and_since_are_cleaned() {
        assert_eq!(
            clean_focus(Some("  first line\nsecond line  ".to_string())),
            "first line"
        );
        assert_eq!(clean_focus(None), "");
        assert_eq!(
            clean_focus(Some("x".repeat(600))),
            "x".repeat(MAX_FOCUS_CHARS)
        );
        assert_eq!(
            clean_since(Some("  rev-3 ".to_string())).as_deref(),
            Some("rev-3")
        );
        assert_eq!(clean_since(Some("   ".to_string())), None);
        assert_eq!(clean_since(None), None);

        let prior = vec![
            (
                1,
                Item::ToolResult {
                    item_id: ItemId::new("r1"),
                    turn_id: TurnId::new("turn-1".to_string()),
                    tool_call_id: ToolCallId::from("c1"),
                    tool: "request_review".to_string(),
                    text: "REVIEW rev=1 verdict=invalid".to_string(),
                    is_error: true,
                    content_ref: None,
                    citations: None,
                },
            ),
            (
                2,
                Item::ToolResult {
                    item_id: ItemId::new("r2"),
                    turn_id: TurnId::new("turn-1".to_string()),
                    tool_call_id: ToolCallId::from("c2"),
                    tool: "read_file".to_string(),
                    text: "ok".to_string(),
                    is_error: false,
                    content_ref: None,
                    citations: None,
                },
            ),
        ];
        assert_eq!(next_rev(&prior), 2);
        assert_eq!(next_rev(&[]), 1);
    }
}
