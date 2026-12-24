//! `request_review`: cổng review duy nhất của phiên cha (M4 P5.1, A5 §3.2).
//!
//! Tool chỉ tạo `SpawnRequest` Internal/Plan/Shared kèm `ReviewSpawn`
//! (focus/since) và limits reviewer qua `SpawnLimits::review_from_env`
//! (mặc định L3 20 bước/420 giây). Packet (spec, checklist, ledger, diff đã
//! kẹp) do host dựng trong `spawn_inner` và thay `task` thành văn bản
//! reviewer — cha không chọn hay sửa được phần reviewer nhìn thấy.
//!
//! Kết quả trả về là marker gọn (CT-5, ≤4 KiB): output thô được parse
//! theo skeleton rồi validate 13 rule host (`review::parse` +
//! `review::validate` — đường dẫn/spec/confidence/dedupe/cap/override);
//! cha chỉ thấy marker, output thô lưu ở `.windagent/review/rev-<n>.md`.
//! Timeout/host-error không bao giờ thành `ready`.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_session_api::{SessionMode, ToolKind};

use windagent_agent_api::item::Item;
use windagent_agent_api::tool::subagent::{
    AgentTarget, Isolation, ReviewSpawn, SpawnLimits, SpawnOutcome, SpawnRequest, SubagentService,
};
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};
use windagent_agent_context::review::packet::{DiffData, collect_review_input};
use windagent_agent_context::review::parse::parse_review;
use windagent_agent_context::review::validate::{ValidateCtx, validate_review};
use windagent_agent_context::review_marker::{MAX_MARKER_BYTES, ReviewMarker, ReviewVerdict};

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

/// Cắt text lỗi (marker + partial text của reviewer) xuống trần marker
/// bằng cách giữ đầu và cuối (cuối chứa dòng timeout nếu có), trên biên ký
/// tự UTF-8. Text ngắn đi qua nguyên vẹn như trước.
fn fit_to_marker_cap(text: String) -> String {
    if text.len() <= MAX_MARKER_BYTES {
        return text;
    }
    const SEP: &str = "\n[... reviewer output truncated ...]\n";
    let avail = MAX_MARKER_BYTES.saturating_sub(SEP.len());
    let mut head_end = avail / 2;
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(avail - head_end);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}{SEP}{}", &text[..head_end], &text[tail_start..])
}

/// Chạy một lần review qua service và map về kết quả tool: parse output thô
/// theo skeleton, validate 13 rule host, dựng marker gọn (≤4 KiB); lỗi
/// host/timeout là kết quả lỗi kèm partial text đã cắt, hủy là cancelled.
/// Tách khỏi `execute` để test bằng fake service không cần dựng Session —
/// request vẫn chứa `Arc<Session>` cha như đường thật. `requirements` và
/// `changed_files` suy từ items của phiên cha (qua `collect_review_input`
/// ở `execute`, diff rỗng thì rơi về đường đã sửa trong phiên).
async fn run_review(
    service: Arc<dyn SubagentService>,
    request: SpawnRequest,
    artifact_dir: &Path,
    rev: u32,
    requirements: &str,
    changed_files: &[String],
    workspace_root: &Path,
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
    let parsed = parse_review(&outcome.text);
    let validated = validate_review(
        &parsed,
        &ValidateCtx {
            workspace_root,
            requirements,
            changed_files,
        },
    );
    let verdict = if timeout || outcome.is_error {
        ReviewVerdict::Invalid
    } else {
        validated.verdict
    };
    let marker = ReviewMarker {
        rev,
        verdict,
        findings: validated.findings,
        dropped: validated.dropped,
        pre_existing: validated.pre_existing,
        timeout,
        raw,
    };
    let line = marker.render_line();
    if outcome.is_error {
        // Timeout/lỗi: partial text đi kèm marker invalid (đã cắt ≤4 KiB),
        // không bao giờ ready.
        ToolOutcome::error(fit_to_marker_cap(format!("{line}\n{}", outcome.text)))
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
            description: "Request an independent review of the changes made in this session. The host builds the review packet itself (requirements, checklist, verification ledger, changed files, capped BASE..HEAD diff); you cannot choose or edit what the reviewer sees. The reviewer is a fresh read-only child agent (Plan mode, read-only tools, capped steps and wall clock): it cannot run commands or edit files, so it judges the diff and the recorded test evidence. Returns a compact REVIEW marker (rev, verdict, validated findings, dropped/pre_existing counts, timeout, raw artifact path); the host parses the reviewer's structured findings and drops any that cite no spec sentence, point at a missing/out-of-range file:line, lack a counterexample or fix, have confidence below 5, duplicate another, or exceed the cap of 6 - read the raw= file if you need the reviewer's full reasoning, blind cases and declined-to-judge list. Fix Critical and Important findings before finishing, then re-run your probes; use `since` (e.g. rev-3) for a scoped re-review of the fixes after a previous review. `focus` is one optional line naming the spec sentence or risk you care most about. A timeout is an error result, never a ready verdict.".to_string(),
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
            let items = ctx.session.items().unwrap_or_default();
            let rev = next_rev(&items);
            // Requirements + changed set cho validate host: cùng nguồn với
            // packet mà host dựng ở spawn (diff rỗng → rơi về files đã sửa
            // trong phiên). Items đọc hỏng thì cả hai rỗng — finding không
            // trích được spec sẽ bị validate loại thay vì đoán.
            let review_input =
                collect_review_input(&items, DiffData::default(), &focus, since.as_deref());
            let workspace_root = ctx.workspace.root().to_path_buf();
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
                parent: ctx.session.id().clone(),
                parent_turn_id: ctx.turn_id.clone(),
                tool_call_id: ctx.tool_call_id.clone(),
                cancel: ctx.cancel.clone(),
            };
            let artifact_dir = workspace_root.join(".windagent").join("review");
            run_review(
                service,
                request,
                &artifact_dir,
                rev,
                &review_input.spec,
                &review_input.changed_files,
                &workspace_root,
            )
            .await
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
    use windagent_disk::ProfileRoot;
    use windagent_types::{ItemId, ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::item::Item;
    use windagent_session_api::log::SessionKind;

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

    fn test_workspace() -> (TempDir, Arc<dyn windagent_workspace_api::Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        log_path: PathBuf,
        mode: Option<SessionMode>,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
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
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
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
    async fn result_is_compact_and_raw_artifact_written() {
        let (dir, workspace) = test_workspace();
        let root = workspace.root().to_path_buf();
        for (rel, body) in [
            ("src/a.rs", "one\ntwo\nthree\n"),
            ("src/b.rs", "one\ntwo\n"),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, body).expect("write fixture");
        }
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            Some(SessionMode::Autonomous),
        )
        .await;
        let requirements = "WHEN the widget is configured THEN it must render with the \
                            default theme and raise WidgetError on an invalid name.";
        let padding = "PADDING ".repeat(7_000);
        let long_claim = "Configured widget renders the wrong theme. ".repeat(12);
        let reply = format!(
            "## Blind cases\n{padding}\n## Findings\n\
             F1 severity=Critical\n\
             spec=\"it must render with the default theme\"\n\
             location=src/a.rs:2\n\
             claim={long_claim}\n\
             counterexample=configured widget -> wrong theme=dark, expected theme=default\n\
             fix=Use the default theme when nothing is configured.\n\
             confidence=9\n\
             false-positive=Dark is not a configured default here.\n\
             F2 severity=Important\n\
             spec=\"raise WidgetError on an invalid name\"\n\
             location=src/b.rs:1\n\
             claim=An invalid name is accepted silently instead of raising WidgetError.\n\
             counterexample=name=\"???\" -> wrong accepted, expected WidgetError\n\
             fix=Validate the name and raise WidgetError.\n\
             confidence=7\n\
             false-positive=Validation is not delegated to the caller.\n\
             ## Declined to judge\n- Legacy migration - out of scope.\n\
             VERDICT: fix-first\n"
        );
        assert!(reply.len() > 50 * 1024, "raw khoảng {}", reply.len());
        let captured = Arc::new(Mutex::new(None));
        let fake = Arc::new(FakeService {
            captured,
            reply,
            reply_is_error: false,
        });
        let service: Arc<dyn SubagentService> = fake;
        let artifact_dir = root.join(".windagent").join("review");
        let changed = vec!["src/a.rs".to_string(), "src/b.rs".to_string()];
        let request = SpawnRequest {
            target: AgentTarget::Internal,
            task: String::new(),
            model_ref: None,
            mode: Some(SessionMode::Plan),
            isolation: Isolation::Shared,
            limits: SpawnLimits::review_from_env(),
            review: Some(ReviewSpawn {
                focus: String::new(),
                since: None,
            }),
            parent: session.id().clone(),
            parent_turn_id: TurnId::new("turn-1"),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
        };
        let outcome = run_review(
            service,
            request,
            &artifact_dir,
            1,
            requirements,
            &changed,
            &root,
        )
        .await;

        assert!(!outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.len() <= MAX_MARKER_BYTES,
            "marker {} byte vượt trần: {}",
            outcome.text.len(),
            outcome.text
        );
        assert!(
            outcome.text.contains("verdict=fix-first") && outcome.text.contains("findings=2"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("raw=.windagent/review/rev-1.md"),
            "{}",
            outcome.text
        );
        assert!(
            !outcome.text.contains("PADDING"),
            "padding thô không được vào marker: {}",
            outcome.text
        );

        // Raw artifact đầy đủ dưới .windagent/review với .gitignore `*`.
        let raw_path = artifact_dir.join("rev-1.md");
        let raw = std::fs::read_to_string(&raw_path).expect("raw artifact written");
        assert!(raw.len() > 50 * 1024, "raw {} byte", raw.len());
        assert!(raw.contains("PADDING"), "raw giữ nguyên output reviewer");
        assert!(raw.contains("VERDICT: fix-first"), "{raw}");
        let gitignore =
            std::fs::read_to_string(artifact_dir.join(".gitignore")).expect("scoped gitignore");
        assert_eq!(gitignore, "*\n");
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
        assert!(!windagent_agent::mode_gate::mode_gate_allows(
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
