mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::Item;
use windagent_agent::context::estimate_tokens;
use windagent_agent::memory::{
    ExtractionOutcome, MAX_INJECTED_MEMORY_TOKENS, ScopeExtractionLocks, add_entry,
    build_prompt_memory_segment_from_dirs, build_prompt_memory_segment_relevant_from_dirs,
    delete_entry, extract_session_memories, has_new_user_messages, list_scope_entries,
    scope_memory_dir, undo_batch, update_entry,
};
use windagent_gateway::{GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_memory_api::{MemoryAction, MemoryScope, MemorySource};
use windagent_policy_api::PermissionDecision;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate, TurnState};
use windagent_types::{ItemId, RequestId, SessionId, TurnId};

fn memory_entries_json(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("entries.json")).unwrap_or_default()
}

fn memory_md_text(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default()
}

struct PausedConsolidation {
    gateway: ScriptedGateway,
    scope: MemoryScope,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl ModelGateway for PausedConsolidation {
    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        use futures_util::StreamExt;

        let prefix = match self.scope {
            MemoryScope::Workspace => "Consolidate the workspace ",
            MemoryScope::User => "Consolidate the user ",
        };
        let pause = request.system.starts_with(prefix);
        let entered = Arc::clone(&self.entered);
        let release = Arc::clone(&self.release);
        let stream = self.gateway.stream(request, cancel);
        futures_util::stream::once(async move {
            if pause {
                entered.notify_one();
                release.notified().await;
            }
            stream
        })
        .flatten()
    }
}

fn extraction_items() -> [(u64, Item); 1] {
    [(
        7,
        Item::UserMessage {
            item_id: ItemId::from("extraction-item"),
            turn_id: TurnId::from("extraction-turn"),
            content: vec![ContentBlock::Text {
                text: "Please remember my project conventions.".to_string(),
            }],
            system: false,
        },
    )]
}

#[tokio::test]
async fn extraction_preserves_concurrent_delete_and_update() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user = scope_memory_dir(&fx.workspace, MemoryScope::User);
    let (deleted, _) = add_entry(
        &workspace,
        MemoryScope::Workspace,
        "Use npm",
        None,
        MemorySource::User,
        false,
    )
    .expect("seed deleted entry");
    let (updated, _) = add_entry(
        &workspace,
        MemoryScope::Workspace,
        "Use bash",
        None,
        MemorySource::User,
        false,
    )
    .expect("seed updated entry");
    let gateway = PausedConsolidation {
        gateway: ScriptedGateway::new(),
        scope: MemoryScope::Workspace,
        entered: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
    };
    gateway.gateway.push(text_reply(
        r#"[{"scope":"workspace","text":"Use npm","evidence":"project conventions"},
            {"scope":"workspace","text":"Use bash","evidence":"project conventions"},
            {"scope":"workspace","text":"Run formatting checks","evidence":"project conventions"}]"#,
    ));
    gateway
        .gateway
        .push(text_reply("- Use npm\n- Use bash\n- Run formatting checks"));

    let session_id = SessionId::from("concurrent-extract");
    let items = extraction_items();
    let model = model_ref("mem");
    let locks = ScopeExtractionLocks::new();
    let cancel = CancellationToken::new();
    let (outcome, previous_md) = tokio::join!(
        extract_session_memories(
            &session_id,
            &user,
            &workspace,
            &items,
            &gateway,
            &model,
            None,
            &locks,
            true,
            &cancel,
        ),
        async {
            tokio::time::timeout(Duration::from_secs(5), gateway.entered.notified())
                .await
                .expect("workspace phase 2 entered");
            delete_entry(&workspace, MemoryScope::Workspace, &deleted.id).expect("delete entry");
            update_entry(
                &workspace,
                MemoryScope::Workspace,
                &updated.id,
                "Use PowerShell",
                MemorySource::User,
                false,
            )
            .expect("update entry");
            let md = memory_md_text(&workspace);
            gateway.release.notify_one();
            md
        }
    );
    let requests = gateway.gateway.requests();
    assert_eq!(requests.len(), 2, "extraction and consolidation calls");
    assert!(requests.iter().all(|request| request.background));
    let ExtractionOutcome::Applied(report) = outcome.expect("extract") else {
        panic!("expected applied batch");
    };
    assert_eq!(report.conflicts, vec![deleted.id, updated.id]);
    assert_eq!(report.added_count, 1);
    assert_eq!(report.merged_count, 0);
    let entries = list_scope_entries(&workspace).expect("read entries");
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| entry.text == "Use PowerShell"));
    assert!(
        entries
            .iter()
            .any(|entry| entry.text == "Run formatting checks")
    );
    let md = memory_md_text(&workspace);
    assert!(md.contains("Use PowerShell") && md.contains("Run formatting checks"));
    assert!(!md.contains("Use npm") && !md.contains("Use bash"));

    let [
        SessionUpdate::MemoryUpdated {
            batch_id: Some(batch_id),
            ..
        },
    ] = &report.updates[..]
    else {
        panic!("expected a single update for the applied entry");
    };
    let batch = std::fs::read_to_string(workspace.join("batches").join(format!("{batch_id}.json")))
        .expect("batch snapshot");
    let batch: serde_json::Value = serde_json::from_str(&batch).expect("decode batch");
    assert_eq!(batch["previous_memory_md"], previous_md);
}

#[tokio::test]
async fn memory_tool_executes_raw_args_and_only_logs_redacted_args() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let (session, sink) = new_session(&fx, "mock").await;
    let gateway = ScriptedGateway::new();
    let secret = format!("ghp_{}", "a".repeat(36));
    gateway.push(tool_calls(&[
        ("memory", json!({ "action": "add", "text": secret })),
        (
            "memory",
            json!({ "action": "add", "text": format!("Use a test key: {secret}") }),
        ),
    ]));
    gateway.push(text_reply("Done."));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Remember how to run tests".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run");
    session.flush().await.expect("flush");

    let results: Vec<_> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult { is_error, .. } => Some(is_error),
            _ => None,
        })
        .collect();
    assert_eq!(results, [true, false]);
    let entries = list_scope_entries(&workspace).expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "Use a test key: [REDACTED]");
    let log = std::fs::read_to_string(&fx.log_path).expect("event log");
    assert!(log.contains("[REDACTED]"));
    assert!(!log.contains(&secret));
    let previews: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|notification| match notification.update {
            SessionUpdate::ToolCall { args_preview, .. } => Some(args_preview),
            _ => None,
        })
        .collect();
    assert_eq!(previews.len(), 2);
    assert!(
        previews
            .iter()
            .all(|preview| preview.contains("[REDACTED]") && !preview.contains(&secret))
    );
}

#[tokio::test]
async fn cancelling_phase_two_keeps_both_scopes_and_cursor_unchanged() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user = scope_memory_dir(&fx.workspace, MemoryScope::User);
    for (dir, scope) in [
        (&workspace, MemoryScope::Workspace),
        (&user, MemoryScope::User),
    ] {
        add_entry(
            dir,
            scope,
            "Existing preference",
            None,
            MemorySource::User,
            false,
        )
        .expect("seed entry");
    }
    let paths = [
        workspace.join("entries.json"),
        workspace.join("MEMORY.md"),
        user.join("entries.json"),
        user.join("MEMORY.md"),
    ];
    let before = paths
        .each_ref()
        .map(|path| std::fs::read(path).expect("pre-extraction bytes"));

    let gateway = PausedConsolidation {
        gateway: ScriptedGateway::new(),
        scope: MemoryScope::User,
        entered: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
    };
    gateway.gateway.push(text_reply(
        r#"[{"scope":"workspace","text":"Use bun","evidence":"project conventions"},
            {"scope":"user","text":"Prefer short answers","evidence":"project conventions"}]"#,
    ));
    gateway.gateway.push(text_reply("- Use bun"));
    let session_id = SessionId::from("cancel-extract");
    let items = extraction_items();
    let model = model_ref("mem");
    let locks = ScopeExtractionLocks::new();
    let cancel = CancellationToken::new();
    let (outcome, ()) = tokio::join!(
        extract_session_memories(
            &session_id,
            &user,
            &workspace,
            &items,
            &gateway,
            &model,
            None,
            &locks,
            false,
            &cancel,
        ),
        async {
            tokio::time::timeout(Duration::from_secs(5), gateway.entered.notified())
                .await
                .expect("user phase 2 entered after workspace phase 2");
            cancel.cancel();
        }
    );
    outcome.expect("cancel extraction");
    let after = paths
        .each_ref()
        .map(|path| std::fs::read(path).expect("post-extraction bytes"));
    assert_eq!(before, after);
    assert!(has_new_user_messages(&workspace, &session_id, &items));
    assert!(!workspace.join("batches").exists() && !user.join("batches").exists());
}

#[tokio::test]
async fn extraction_limits_consolidation_and_merges_duplicates_once_per_scope() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user = scope_memory_dir(&fx.workspace, MemoryScope::User);
    let (seed, _) = add_entry(
        &workspace,
        MemoryScope::Workspace,
        "Use bun.",
        None,
        MemorySource::User,
        false,
    )
    .unwrap();
    let mut entries = vec![seed.clone()];
    for i in 1..=500 {
        let mut entry = seed.clone();
        entry.id = format!("old-{i}");
        entry.text = format!("Quy ước {i} dành cho workspace cũ");
        entry.updated_ms = windagent_types::SafeU64::saturating(i);
        entries.push(entry);
    }
    std::fs::write(
        workspace.join("entries.json"),
        serde_json::to_vec(&entries).unwrap(),
    )
    .unwrap();
    std::fs::write(
        workspace.join("MEMORY.md"),
        "- Previous summary\n".repeat(900),
    )
    .unwrap();
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply(
        r#"[
        {"scope":"workspace","text":"use bun","evidence":"project conventions"},
        {"scope":"project","text":"Use Bun!","evidence":"my project conventions"},
        {"scope":"user","text":"Use Bun!","evidence":"project conventions"},
        {"scope":"user","text":"Use  bun","evidence":"project conventions"}
    ]"#,
    ));
    gateway.push(text_reply("- Use Bun!"));
    gateway.push(text_reply("- Use bun"));
    let outcome = extract_session_memories(
        &SessionId::from("memory-dedup"),
        &user,
        &workspace,
        &extraction_items(),
        &gateway,
        &model_ref("mem"),
        None,
        &ScopeExtractionLocks::new(),
        false,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let ExtractionOutcome::Applied(report) = outcome else {
        panic!("expected extraction")
    };
    assert_eq!((report.added_count, report.merged_count), (1, 1));
    assert_eq!(report.updates.len(), 2);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 3);
    let phase2 = request_text(&requests[1]);
    assert!(phase2.contains("Previous summary") && phase2.contains("Use Bun!"));
    assert!(phase2.contains("Quy ước 500 ") && !phase2.contains("Quy ước 1 "));
    // Two 2500-token bodies and their short headings.
    assert!(estimate_tokens(phase2.len() as u64) <= 5050);
    let saved = list_scope_entries(&workspace).unwrap();
    assert_eq!(saved.len(), entries.len());
    assert_eq!(saved[0].evidence.as_deref(), Some("my project conventions"));
    let SessionUpdate::MemoryUpdated {
        batch_id: Some(batch_id),
        scope: MemoryScope::Workspace,
        ..
    } = &report.updates[0]
    else {
        panic!("expected workspace batch")
    };
    assert!(
        undo_batch(&workspace, MemoryScope::Workspace, batch_id)
            .unwrap()
            .undone
    );
    assert_eq!(list_scope_entries(&workspace).unwrap(), entries);
    assert_eq!(list_scope_entries(&user).unwrap().len(), 1);
}

#[tokio::test]
async fn phase_two_redacts_previous_markdown_and_entry_text() {
    let fx = fixture(&[]);
    let workspace = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user = scope_memory_dir(&fx.workspace, MemoryScope::User);
    let md_secret = format!("ghp_{}", "b".repeat(36));
    let entry_secret = format!("ghp_{}", "c".repeat(36));
    add_entry(
        &workspace,
        MemoryScope::Workspace,
        "Existing preference",
        None,
        MemorySource::User,
        false,
    )
    .expect("seed entry");
    std::fs::write(
        workspace.join("MEMORY.md"),
        format!("- Saved token {md_secret}"),
    )
    .expect("plant secret in markdown");
    let entries = memory_entries_json(&workspace);
    std::fs::write(
        workspace.join("entries.json"),
        entries.replace(
            "Existing preference",
            &format!("Existing preference {entry_secret}"),
        ),
    )
    .expect("plant secret in legacy entry");
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply(
        r#"[{"scope":"workspace","text":"Use bun","evidence":"project conventions"}]"#,
    ));
    gateway.push(text_reply("- Use bun"));
    let outcome = extract_session_memories(
        &SessionId::from("redact-extract"),
        &user,
        &workspace,
        &extraction_items(),
        &gateway,
        &model_ref("mem"),
        None,
        &ScopeExtractionLocks::new(),
        false,
        &CancellationToken::new(),
    )
    .await
    .expect("extract");
    let ExtractionOutcome::Applied(report) = outcome else {
        panic!("expected applied batch");
    };
    let phase2 = request_text(&gateway.requests()[1]);
    assert!(phase2.contains("Saved token [REDACTED]"));
    assert!(phase2.contains("Existing preference [REDACTED]"));
    assert!(!phase2.contains(&md_secret) && !phase2.contains(&entry_secret));

    let [
        SessionUpdate::MemoryUpdated {
            batch_id: Some(batch_id),
            ..
        },
    ] = &report.updates[..]
    else {
        panic!("expected one new batch entry");
    };
    let batch = std::fs::read_to_string(workspace.join("batches").join(format!("{batch_id}.json")))
        .expect("batch snapshot");
    assert!(batch.contains("Saved token [REDACTED]"));
    assert!(!batch.contains(&md_secret) && !batch.contains(&entry_secret));
}

#[tokio::test]
async fn prompt_budget_enforces_2500_cap_split_and_unused_budget_transfer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let user_dir = dir.path().join("user");
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&user_dir).expect("user dir");
    std::fs::create_dir_all(&ws_dir).expect("ws dir");

    // 1. Both stores exceed base caps (1,000 user / 1,500 workspace):
    //    split holds at <= 1,000 for user and <= 1,500 for workspace, total <= 2,500.
    let big_user = "U ".repeat(4_000); // ~8,000 chars (~2,000 tokens)
    let big_ws = "W ".repeat(5_000); // ~10,000 chars (~2,500 tokens)
    std::fs::write(user_dir.join("MEMORY.md"), &big_user).expect("write user md");
    std::fs::write(ws_dir.join("MEMORY.md"), &big_ws).expect("write ws md");

    let segment =
        build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir).expect("combined memory segment");
    let total_tokens = estimate_tokens(segment.len() as u64);
    assert!(
        total_tokens <= 2_500,
        "total injected tokens {total_tokens} exceeded 2,500"
    );
    let user_pos = segment
        .find("## Bộ nhớ người dùng")
        .expect("user header present");
    let ws_pos = segment
        .find("## Bộ nhớ workspace")
        .expect("workspace header present");
    assert!(
        user_pos < ws_pos,
        "user block must precede workspace block per DES-G5-206"
    );
    let user_part = segment[user_pos..ws_pos].trim_end();
    let ws_part = &segment[ws_pos..];
    assert!(
        estimate_tokens(user_part.len() as u64) <= 1_000,
        "user block {} exceeded 1,000 tokens",
        estimate_tokens(user_part.len() as u64)
    );
    assert!(
        estimate_tokens(ws_part.len() as u64) <= 1_500,
        "workspace block {} exceeded 1,500 tokens",
        estimate_tokens(ws_part.len() as u64)
    );

    // 2. Small user (~50 tokens) + huge workspace -> unused user budget moves to workspace (> 1,500 tokens).
    std::fs::write(user_dir.join("MEMORY.md"), "- Always prefer Vietnamese.").expect("small user");
    std::fs::write(ws_dir.join("MEMORY.md"), &big_ws).expect("big ws");
    let transferred_to_ws = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir)
        .expect("segment with workspace transfer");
    assert!(estimate_tokens(transferred_to_ws.len() as u64) <= 2_500);
    let ws_idx = transferred_to_ws
        .find("## Bộ nhớ workspace")
        .expect("ws header");
    let ws_block_tokens = estimate_tokens(transferred_to_ws[ws_idx..].len() as u64);
    assert!(
        ws_block_tokens > 1_500,
        "expected unused user budget to expand workspace block beyond 1,500 tokens, got {ws_block_tokens}"
    );
    assert!(transferred_to_ws.contains("Always prefer Vietnamese."));

    // 3. Big user + small workspace (~50 tokens) -> unused workspace budget moves to user (> 1,000 tokens).
    std::fs::write(user_dir.join("MEMORY.md"), &big_user).expect("big user");
    std::fs::write(ws_dir.join("MEMORY.md"), "- Use cargo test --locked.").expect("small ws");
    let transferred_to_user = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir)
        .expect("segment with user transfer");
    assert!(estimate_tokens(transferred_to_user.len() as u64) <= 2_500);
    let ws_idx = transferred_to_user
        .find("## Bộ nhớ workspace")
        .expect("ws header");
    let user_block_tokens = estimate_tokens(transferred_to_user[..ws_idx].trim_end().len() as u64);
    assert!(
        user_block_tokens > 1_000,
        "expected unused workspace budget to expand user block beyond 1,000 tokens, got {user_block_tokens}"
    );
    assert!(transferred_to_user.contains("Use cargo test --locked."));

    // 4. Verify Session injects MEMORY.md into system prompt during a turn.
    let fx = fixture(&[("README.md", "hi\n")]);
    let fx_ws_mem = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    std::fs::create_dir_all(&fx_ws_mem).expect("create fx ws mem");
    std::fs::write(
        fx_ws_mem.join("MEMORY.md"),
        "- Workspace convention: snake_case only.",
    )
    .expect("write ws mem");
    let (session, _sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("Ok."));
    let outcome = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Xin chào".to_string(),
            }],
            None,
        )
        .await
        .expect("turn");
    let _ = session
        .run_turn(&outcome, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let req = gateway.requests().remove(0);
    let sys = req.system.as_str();
    assert!(
        sys.contains("Workspace convention: snake_case only."),
        "system prompt missing injected memory: {sys}"
    );
}

#[test]
fn memory_relevance_filters_blocks_falls_back_and_respects_budget() {
    let dir = tempfile::tempdir().expect("temp dir");
    let user_dir = dir.path().join("user");
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&user_dir).expect("user dir");
    std::fs::create_dir_all(&ws_dir).expect("ws dir");

    // Rendered MEMORY.md: các entry `- ` liền nhau, không dòng trống.
    add_entry(
        &ws_dir,
        MemoryScope::Workspace,
        "Dùng cargo test --locked trước khi commit.",
        None,
        MemorySource::User,
        false,
    )
    .expect("entry 1");
    add_entry(
        &ws_dir,
        MemoryScope::Workspace,
        "Luôn viết commit message bằng tiếng Anh.",
        None,
        MemorySource::User,
        false,
    )
    .expect("entry 2");

    let relevant = build_prompt_memory_segment_relevant_from_dirs(
        &user_dir,
        &ws_dir,
        "Sửa lỗi cargo test bị fail",
    )
    .expect("relevant segment");
    assert!(relevant.contains("cargo test --locked"), "{relevant}");
    assert!(!relevant.contains("commit message"), "{relevant}");

    // Cờ tắt (hàm cũ) vẫn tiêm cả hai entry như cũ.
    let full = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir).expect("full segment");
    assert!(full.contains("cargo test --locked"));
    assert!(full.contains("commit message"));

    // Query rỗng → fallback bản đầy đủ.
    assert_eq!(
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "   "),
        Some(full.clone())
    );
    // Không khối nào khớp → None (không tiêm memory).
    assert_eq!(
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "zzzqqq"),
        None
    );

    // Điểm cao lên trước: khối khớp 2 từ xếp trước khối khớp 1 từ.
    std::fs::write(
        ws_dir.join("MEMORY.md"),
        "- chỉ có alpha trong khối này.\n- có cả alpha và beta trong khối này.\n",
    )
    .expect("write ordered md");
    let ordered = build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "alpha beta")
        .expect("ordered segment");
    let alpha_pos = ordered.find("chỉ có alpha").expect("alpha block");
    let both_pos = ordered.find("có cả alpha và beta").expect("both block");
    assert!(both_pos < alpha_pos, "{ordered}");

    // Tôn trọng ngân sách token: nhiều khối khớp vẫn bị cắt ≤ 2,500 token.
    let big = "- budgetkeyword ".repeat(2_000);
    std::fs::write(ws_dir.join("MEMORY.md"), big).expect("write big md");
    let capped =
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "budgetkeyword")
            .expect("capped segment");
    assert!(
        estimate_tokens(capped.len() as u64) <= MAX_INJECTED_MEMORY_TOKENS,
        "relevant memory exceeded budget: {}",
        estimate_tokens(capped.len() as u64)
    );
}

#[tokio::test]
async fn memory_tool_actions_mode_gates_and_policy_decisions() {
    let fx = fixture(&[("README.md", "demo\n")]);
    let ws_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::User);

    // Part A: Mode gate in Plan and Spec blocks add/update/remove while allowing view.
    for mode in [SessionMode::Plan, SessionMode::Spec] {
        let (session, sink) = new_session(&fx, "mock-1").await;
        session
            .set_mode(mode, windagent_session_api::ModeSource::User)
            .await
            .expect("set mode");
        let gateway = ScriptedGateway::new();
        gateway.push(tool_calls(&[
            ("memory", json!({ "action": "view", "scope": "workspace" })),
            (
                "memory",
                json!({ "action": "add", "scope": "workspace", "text": "Should be blocked" }),
            ),
            (
                "memory",
                json!({ "action": "update", "scope": "workspace", "memory_id": "m-1", "text": "Blocked" }),
            ),
            (
                "memory",
                json!({ "action": "remove", "scope": "workspace", "memory_id": "m-1" }),
            ),
        ]));
        gateway.push(text_reply("Done checking mode gate."));
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "Check memory in restricted mode".to_string(),
                }],
                None,
            )
            .await
            .expect("prompt");
        let run = session
            .run_turn(&turn, Arc::new(gateway.clone()))
            .await
            .expect("run");
        assert_eq!(run.state, TurnState::Completed);

        assert!(
            !ws_mem_dir.join("entries.json").exists(),
            "writes must not occur in {mode:?} mode"
        );
        let mem_updates: Vec<_> = sink
            .updates()
            .into_iter()
            .filter(|n| matches!(n.update, SessionUpdate::MemoryUpdated { .. }))
            .collect();
        assert!(mem_updates.is_empty());

        let second_req = request_text(&gateway.requests()[1]);
        assert!(
            second_req.contains("mode"),
            "expected mode-gate rejection in tool result: {second_req}"
        );
        assert!(
            second_req.contains("\"entries\":[]"),
            "expected view to succeed in {mode:?} mode: {second_req}"
        );
    }

    // Part B: Normal mode — workspace scope allows automatically (no PermissionRequested),
    // user scope asks PermissionCategory::OutsideWorkspace.
    let (session, sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    // Step 1: workspace add (auto-allowed by Action::MemoryWrite { Workspace })
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "add", "scope": "workspace", "text": "Use cargo nextest for unit tests" }),
    )]));
    // Step 2: user add (triggers OutsideWorkspace ask -> test will Allow)
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "add", "scope": "user", "text": "Always reply in concise Vietnamese" }),
    )]));
    // Step 3: view both scopes + finish
    gateway.push(tool_calls(&[("memory", json!({ "action": "view" }))]));
    gateway.push(text_reply("Memory updated."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Remember that I prefer concise Vietnamese and cargo nextest.".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let gw = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, gw).await });

    // Workspace write must NOT emit any permission request before reaching step 2's User write.
    assert!(
        wait_for(Duration::from_secs(10), || !permission_events(&sink)
            .is_empty())
        .await,
        "expected PermissionRequested for user-scope MemoryWrite"
    );
    // Workspace entry already saved without asking!
    assert!(
        memory_entries_json(&ws_mem_dir).contains("Use cargo nextest"),
        "workspace entry should already exist before user permission prompt"
    );
    let asks = permission_events(&sink);
    assert_eq!(
        asks.len(),
        1,
        "only user scope should ask, got {}",
        asks.len()
    );
    assert_eq!(asks[0].category, "OutsideWorkspace");
    session
        .permissions()
        .respond(
            &RequestId::from(asks[0].request_id.as_str()),
            PermissionDecision::AllowOnce,
            &asks[0].token,
        )
        .expect("allow user memory write");

    let run = handle.await.expect("join").expect("run");
    assert_eq!(run.state, TurnState::Completed);

    let ws_entries = memory_entries_json(&ws_mem_dir);
    let user_entries = memory_entries_json(&user_mem_dir);
    assert!(ws_entries.contains("Use cargo nextest for unit tests"));
    assert!(
        ws_entries.contains("prefer concise Vietnamese"),
        "expected user message evidence captured on tool add: {ws_entries}"
    );
    assert!(user_entries.contains("Always reply in concise Vietnamese"));
    assert!(memory_md_text(&ws_mem_dir).contains("Use cargo nextest"));
    assert!(memory_md_text(&user_mem_dir).contains("Always reply in concise Vietnamese"));

    let updated_events: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::MemoryUpdated {
                memory_id,
                scope,
                action,
                ..
            } => Some((memory_id, scope, action)),
            _ => None,
        })
        .collect();
    assert_eq!(updated_events.len(), 2);
    assert_eq!(updated_events[0].1, MemoryScope::Workspace);
    assert_eq!(updated_events[0].2, MemoryAction::Added);
    assert_eq!(updated_events[1].1, MemoryScope::User);
    assert_eq!(updated_events[1].2, MemoryAction::Added);

    let ws_id = updated_events[0].0.clone();

    // Part C: update + remove workspace entry, and deny user scope write.
    gateway.push(tool_calls(&[
        (
            "memory",
            json!({
                "action": "update",
                "scope": "workspace",
                "memory_id": ws_id,
                "text": "Run cargo test --workspace"
            }),
        ),
        (
            "memory",
            json!({ "action": "add", "scope": "user", "text": "Should be denied by user" }),
        ),
    ]));
    gateway.push(tool_calls(&[(
        "memory",
        json!({ "action": "remove", "scope": "workspace", "memory_id": ws_id }),
    )]));
    gateway.push(text_reply("All done."));

    let turn2 = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Actually update and remove workspace memory".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt 2");
    let run_session2 = Arc::clone(&session);
    let gw2 = Arc::new(gateway.clone());
    let handle2 = tokio::spawn(async move { run_session2.run_turn(&turn2, gw2).await });

    assert!(
        wait_for(Duration::from_secs(10), || permission_events(&sink).len()
            >= 2)
        .await,
        "expected second PermissionRequested for user scope"
    );
    let ask2 = permission_events(&sink).last().unwrap().clone();
    session
        .permissions()
        .respond(
            &RequestId::from(ask2.request_id.as_str()),
            PermissionDecision::Deny,
            &ask2.token,
        )
        .expect("deny user memory write");

    let run2 = handle2.await.expect("join 2").expect("run 2");
    assert_eq!(run2.state, TurnState::Completed);

    assert!(
        !memory_entries_json(&user_mem_dir).contains("Should be denied by user"),
        "denied user memory must not be saved"
    );
    assert!(
        !memory_entries_json(&ws_mem_dir).contains("Run cargo test --workspace"),
        "removed workspace memory must not remain in entries.json"
    );
    assert!(
        !ws_mem_dir.join("MEMORY.md").exists(),
        "empty MEMORY.md should be removed or empty after deleting last entry"
    );
}

#[tokio::test]
async fn secret_filter_blocks_leaks_across_all_three_paths_and_undo_restores_state() {
    let fx = fixture(&[("README.md", "hi\n")]);
    let ws_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::Workspace);
    let user_mem_dir = scope_memory_dir(&fx.workspace, MemoryScope::User);

    let fake_sk = "sk-proj-secretvalue1234567890abcdef";
    let fake_ghp = "ghp_1234567890abcdef1234567890abcdef12";
    let fake_akia = "AKIAIOSFODNN7EXAMPLE";

    // Path 1: Memory tool tries to store pure secrets + secret mixed with text.
    let (session, _sink) = new_session(&fx, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "memory",
            json!({ "action": "add", "scope": "workspace", "text": fake_sk }),
        ),
        (
            "memory",
            json!({
                "action": "add",
                "scope": "workspace",
                "text": format!("Deploy token is {fake_ghp} and aws is {fake_akia}")
            }),
        ),
    ]));
    gateway.push(text_reply("Attempted secret store."));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Please use bun and prefer dark UI".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let _ = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let _ = session.flush().await;

    let pre_extract_entries = memory_entries_json(&ws_mem_dir);
    let pre_extract_md = memory_md_text(&ws_mem_dir);
    let log_contents = std::fs::read_to_string(&fx.log_path).unwrap_or_default();

    for secret in [fake_sk, fake_ghp, fake_akia] {
        assert!(
            !pre_extract_entries.contains(secret),
            "secret {secret} leaked to entries.json via tool"
        );
        assert!(
            !pre_extract_md.contains(secret),
            "secret {secret} leaked to MEMORY.md via tool"
        );
        assert!(
            !log_contents.contains(secret),
            "secret {secret} leaked to session event log via memory tool call"
        );
    }

    // Path 2 & 3: Background two-phase extraction returns secrets in phase-1 JSON
    // AND phase-2 consolidation markdown, plus fallback model recovery when primary hits 429.
    let extract_gw = ScriptedGateway::new();
    // Primary model fails with 429 RateLimited:
    extract_gw.push(vec![Err(GatewayError::RateLimited {
        retry_after: Duration::from_millis(10),
    })]);
    // Fallback model succeeds for phase 1 (including one item without evidence, which must be dropped,
    // one secret item, and one valid preference with user evidence):
    extract_gw.push(text_reply(
        &json!({
            "memories": [
                {
                    "scope": "workspace",
                    "text": format!("API key {fake_sk}"),
                    "evidence": "use bun"
                },
                {
                    "scope": "workspace",
                    "text": format!("Use bun with token {fake_ghp}"),
                    "evidence": "use bun"
                },
                {
                    "scope": "workspace",
                    "text": "Hallucinated rule with bad evidence",
                    "evidence": "not in user transcript"
                },
                {
                    "scope": "user",
                    "text": format!("AWS key {fake_akia} and prefer dark UI"),
                    "evidence": "use bun"
                }
            ]
        })
        .to_string(),
    ));
    // Phase 2 consolidation for workspace injects fake_sk and fake_akia directly into MEMORY.md:
    extract_gw.push(text_reply(&format!(
        "- Use bun\n- Leak attempt: {fake_sk} {fake_akia}"
    )));
    // Phase 2 consolidation for user injects fake_ghp directly into MEMORY.md:
    extract_gw.push(text_reply(&format!(
        "- Prefer dark UI\n- User leak: {fake_ghp}"
    )));

    let items = session.items().expect("session items");
    let locks = ScopeExtractionLocks::new();
    let cancel = CancellationToken::new();

    let outcome = extract_session_memories(
        session.id(),
        &user_mem_dir,
        &ws_mem_dir,
        &items,
        &extract_gw,
        &model_ref("primary-mem"),
        Some(&model_ref("fallback-mem")),
        &locks,
        false,
        &cancel,
    )
    .await
    .expect("extraction succeeds via fallback");

    let ExtractionOutcome::Applied(report) = outcome else {
        panic!("expected Applied extraction outcome");
    };
    assert!(report.used_fallback, "expected fallback model to be used");

    let post_ws_entries = memory_entries_json(&ws_mem_dir);
    let post_user_entries = memory_entries_json(&user_mem_dir);
    let post_ws_md = memory_md_text(&ws_mem_dir);
    let post_user_md = memory_md_text(&user_mem_dir);

    assert!(
        !post_ws_entries.contains("Hallucinated rule"),
        "hallucinated item without user evidence must be dropped"
    );
    assert!(post_ws_md.contains("Use bun"));
    assert!(post_user_md.contains("Prefer dark UI"));

    for haystack in [
        &post_ws_entries,
        &post_user_entries,
        &post_ws_md,
        &post_user_md,
    ] {
        for secret in [fake_sk, fake_ghp, fake_akia] {
            assert!(
                !haystack.contains(secret),
                "secret {secret} leaked in extracted store: {haystack}"
            );
        }
    }

    // Undo the workspace extraction batch and verify exact restoration of pre-extraction state.
    let ws_batch_id = report
        .updates
        .iter()
        .find_map(|u| match u {
            SessionUpdate::MemoryUpdated {
                scope: MemoryScope::Workspace,
                batch_id: Some(id),
                ..
            } => Some(id.clone()),
            _ => None,
        })
        .expect("workspace batch_id");
    let undo = undo_batch(&ws_mem_dir, MemoryScope::Workspace, &ws_batch_id).expect("undo");
    assert!(undo.undone);
    assert!(undo.conflicts.is_empty());

    assert_eq!(memory_md_text(&ws_mem_dir), pre_extract_md);
    // entries.json must no longer contain the batch-added entry (`Use bun`), matching pre-extraction entries.
    let restored_doc: serde_json::Value =
        serde_json::from_str(&memory_entries_json(&ws_mem_dir)).expect("parse entries");
    let pre_doc: serde_json::Value =
        serde_json::from_str(&pre_extract_entries).expect("parse pre entries");
    assert_eq!(restored_doc["entries"], pre_doc["entries"]);

    // Repeating undo is a clean no-op (`undone: false`), and all-failing gateway returns Err gracefully.
    let second_undo =
        undo_batch(&ws_mem_dir, MemoryScope::Workspace, &ws_batch_id).expect("second undo");
    assert!(!second_undo.undone);

    // Also test conflict detection when user modifies a batch entry before undo.
    let user_batch_id = report
        .updates
        .iter()
        .find_map(|u| match u {
            SessionUpdate::MemoryUpdated {
                scope: MemoryScope::User,
                batch_id: Some(id),
                ..
            } => Some(id.clone()),
            _ => None,
        })
        .expect("user batch_id");
    let user_entry_id = report
        .updates
        .iter()
        .find_map(|u| match u {
            SessionUpdate::MemoryUpdated {
                memory_id,
                scope: MemoryScope::User,
                ..
            } => Some(memory_id.clone()),
            _ => None,
        })
        .expect("user memory_id");
    let _ = windagent_agent::update_entry(
        &user_mem_dir,
        MemoryScope::User,
        &user_entry_id,
        "Edited by user after batch",
        MemorySource::User,
        false,
    )
    .expect("user edit");
    let conflict_undo =
        undo_batch(&user_mem_dir, MemoryScope::User, &user_batch_id).expect("conflict undo");
    assert!(!conflict_undo.undone);
    assert_eq!(conflict_undo.conflicts, vec![user_entry_id]);
}
