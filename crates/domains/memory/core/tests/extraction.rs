//! Reading a session for lasting preferences.

mod common;

use std::time::Duration;

use common::{FakeHost, Folders, model, read, user_says};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_memory::{
    Extraction, ExtractionOutcome, ExtractionRunReport, Said, ScopeExtractionLocks, TranscriptLine,
    delete_entry, has_new_user_messages, list_scope_entries, undo_batch, update_entry,
};
use windagent_memory_api::{MemoryScope, MemorySource};
use windagent_text::estimate_tokens;
use windagent_types::{SafeU64, SessionId};

const SAID: &str = "Please remember my project conventions.";

async fn extract(
    host: &FakeHost,
    folders: &Folders,
    lines: &[TranscriptLine],
    cancel: &CancellationToken,
) -> Result<ExtractionOutcome, String> {
    Extraction {
        session: &SessionId::from("session-1"),
        user_dir: &folders.user,
        workspace_dir: &folders.workspace,
        transcript: lines,
        model: &model("primary"),
        fallback: Some(&model("fallback")),
        background: true,
    }
    .run(host, &ScopeExtractionLocks::new(), cancel)
    .await
}

async fn applied(host: &FakeHost, folders: &Folders, said: &str) -> ExtractionRunReport {
    let lines = [user_says(7, said)];
    match extract(host, folders, &lines, &CancellationToken::new()).await {
        Ok(ExtractionOutcome::Applied(report)) => report,
        other => panic!("expected an applied reading, got {other:?}"),
    }
}

fn batch_of(report: &ExtractionRunReport, scope: MemoryScope) -> (String, String) {
    let change = report
        .updates
        .iter()
        .find(|change| change.scope == scope)
        .expect("a change in this scope");
    let batch = change.batch_id.clone().expect("batch");
    (change.memory_id.clone(), batch)
}

#[tokio::test]
async fn keeps_what_someone_changed_while_the_model_was_thinking() {
    let folders = Folders::new();
    let scope = MemoryScope::Workspace;
    let deleted = folders.add(scope, MemorySource::User, "Use npm");
    let updated = folders.add(scope, MemorySource::User, "Use bash");
    let host = FakeHost::new(
        &folders,
        &[
            r#"[{"scope":"workspace","text":"Use npm","evidence":"project conventions"},
                {"scope":"workspace","text":"Use bash","evidence":"project conventions"},
                {"scope":"workspace","text":"Run formatting checks","evidence":"project conventions"}]"#,
            "- Use npm\n- Use bash\n- Run formatting checks",
        ],
    )
    .pausing_at("Consolidate the workspace ");
    let pause = host.pause.as_ref().unwrap();

    let (report, markdown_before) = tokio::join!(applied(&host, &folders, SAID), async {
        tokio::time::timeout(Duration::from_secs(5), pause.entered.notified())
            .await
            .expect("second question asked");
        delete_entry(&folders.workspace, scope, &deleted.id).expect("delete");
        let source = MemorySource::User;
        let text = "Use PowerShell";
        update_entry(&folders.workspace, scope, &updated.id, text, source, false).expect("update");
        let markdown = read(&folders.workspace, "MEMORY.md");
        pause.release.notify_one();
        markdown
    });

    let calls = host.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|call| call.background));
    assert_eq!(report.conflicts, [deleted.id, updated.id]);
    assert_eq!((report.added_count, report.merged_count), (1, 0));
    let texts: Vec<_> = list_scope_entries(&folders.workspace)
        .expect("entries")
        .into_iter()
        .map(|entry| entry.text)
        .collect();
    assert_eq!(texts, ["Use PowerShell", "Run formatting checks"]);
    let markdown = read(&folders.workspace, "MEMORY.md");
    assert!(markdown.contains("Use PowerShell") && markdown.contains("Run formatting checks"));
    assert!(!markdown.contains("Use npm") && !markdown.contains("Use bash"));

    assert_eq!(report.updates.len(), 1);
    let (_, batch) = batch_of(&report, scope);
    let batch = read(&folders.workspace, &format!("batches/{batch}.json"));
    let batch: serde_json::Value = serde_json::from_str(&batch).expect("batch");
    assert_eq!(batch["previous_memory_md"], markdown_before);
}

#[tokio::test]
async fn cancelling_writes_nothing_in_either_scope() {
    let folders = Folders::new();
    for scope in [MemoryScope::Workspace, MemoryScope::User] {
        folders.add(scope, MemorySource::User, "Existing preference");
    }
    let files = || {
        [&folders.workspace, &folders.user]
            .map(|dir| (read(dir, "entries.json"), read(dir, "MEMORY.md")))
    };
    let before = files();
    let host = FakeHost::new(
        &folders,
        &[
            r#"[{"scope":"workspace","text":"Use bun","evidence":"project conventions"},
                {"scope":"user","text":"Prefer short answers","evidence":"project conventions"}]"#,
            "- Use bun",
        ],
    )
    .pausing_at("Consolidate the user ");
    let lines = [user_says(7, SAID)];
    let cancel = CancellationToken::new();
    let (outcome, ()) = tokio::join!(extract(&host, &folders, &lines, &cancel), async {
        let entered = host.pause.as_ref().unwrap().entered.notified();
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .expect("the user's scope comes after the workspace's");
        cancel.cancel();
    });
    outcome.expect("cancelled reading");
    assert_eq!(files(), before);
    let session = SessionId::from("session-1");
    assert!(has_new_user_messages(&folders.workspace, &session, &lines));
    assert!(!folders.workspace.join("batches").exists());
    assert!(!folders.user.join("batches").exists());
}

#[tokio::test]
async fn sends_a_bounded_amount_and_merges_the_same_rule_once_per_scope() {
    let folders = Folders::new();
    let seed = folders.add(MemoryScope::Workspace, MemorySource::User, "Use bun.");
    let mut entries = vec![seed.clone()];
    for i in 1..=500 {
        let mut entry = seed.clone();
        entry.id = format!("old-{i}");
        entry.text = format!("Quy ước {i} dành cho workspace cũ");
        entry.updated_ms = SafeU64::saturating(i);
        entries.push(entry);
    }
    let encoded = serde_json::to_vec(&entries).unwrap();
    std::fs::write(folders.workspace.join("entries.json"), encoded).unwrap();
    let summary = "- Previous summary\n".repeat(900);
    std::fs::write(folders.workspace.join("MEMORY.md"), summary).unwrap();
    let host = FakeHost::new(
        &folders,
        &[
            r#"[{"scope":"workspace","text":"use bun","evidence":"project conventions"},
                {"scope":"project","text":"Use Bun!","evidence":"my project conventions"},
                {"scope":"user","text":"Use Bun!","evidence":"project conventions"},
                {"scope":"user","text":"Use  bun","evidence":"project conventions"}]"#,
            "- Use Bun!",
            "- Use bun",
        ],
    );
    let report = applied(&host, &folders, SAID).await;
    assert_eq!((report.added_count, report.merged_count), (1, 1));
    assert_eq!(report.updates.len(), 2);
    {
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let asked = &calls[1].prompt;
        assert!(asked.contains("Previous summary") && asked.contains("Use Bun!"));
        assert!(asked.contains("Quy ước 500 ") && !asked.contains("Quy ước 1 "));
        // Two texts of 2,500 tokens and their short headings.
        assert!(estimate_tokens(asked.len() as u64) <= 5_050);
    }
    let saved = list_scope_entries(&folders.workspace).unwrap();
    assert_eq!(saved.len(), entries.len());
    assert_eq!(saved[0].evidence.as_deref(), Some("my project conventions"));
    let (_, batch) = batch_of(&report, MemoryScope::Workspace);
    let undone = undo_batch(&folders.workspace, MemoryScope::Workspace, &batch).unwrap();
    assert!(undone.undone);
    assert_eq!(list_scope_entries(&folders.workspace).unwrap(), entries);
    assert_eq!(list_scope_entries(&folders.user).unwrap().len(), 1);
}

#[tokio::test]
async fn secrets_already_on_disk_never_reach_a_model_or_a_batch() {
    let folders = Folders::new();
    let in_markdown = format!("ghp_{}", "b".repeat(36));
    let in_entry = format!("ghp_{}", "c".repeat(36));
    let scope = MemoryScope::Workspace;
    folders.add(scope, MemorySource::User, "Existing preference");
    let markdown = format!("- Saved token {in_markdown}");
    std::fs::write(folders.workspace.join("MEMORY.md"), markdown).unwrap();
    let entries = read(&folders.workspace, "entries.json").replace(
        "Existing preference",
        &format!("Existing preference {in_entry}"),
    );
    std::fs::write(folders.workspace.join("entries.json"), entries).unwrap();
    let host = FakeHost::new(
        &folders,
        &[
            r#"[{"scope":"workspace","text":"Use bun","evidence":"project conventions"}]"#,
            "- Use bun",
        ],
    );
    let report = applied(&host, &folders, SAID).await;
    let asked = host.calls.lock().unwrap()[1].prompt.clone();
    assert!(asked.contains("Saved token [REDACTED]"));
    assert!(asked.contains("Existing preference [REDACTED]"));
    let (_, batch) = batch_of(&report, scope);
    let batch = read(&folders.workspace, &format!("batches/{batch}.json"));
    assert!(batch.contains("Saved token [REDACTED]"));
    for secret in [&in_markdown, &in_entry] {
        assert!(!asked.contains(secret) && !batch.contains(secret));
    }
}

#[tokio::test]
async fn a_fallback_answers_and_secrets_and_made_up_quotes_are_dropped() {
    let folders = Folders::new();
    let secrets = [
        "sk-proj-secretvalue1234567890abcdef",
        "ghp_1234567890abcdef1234567890abcdef12",
        "AKIAIOSFODNN7EXAMPLE",
    ];
    let [sk, ghp, akia] = secrets;
    let first = json!({ "memories": [
        { "scope": "workspace", "text": format!("API key {sk}"), "evidence": "use bun" },
        { "scope": "workspace", "text": format!("Use bun with token {ghp}"), "evidence": "use bun" },
        { "scope": "workspace", "text": "Made-up rule", "evidence": "never said" },
        { "scope": "user", "text": format!("AWS key {akia} and prefer dark UI"), "evidence": "use bun" },
    ]})
    .to_string();
    let host = FakeHost::new(
        &folders,
        &[
            &first,
            &format!("- Use bun\n- Leak attempt: {sk} {akia}"),
            &format!("- Prefer dark UI\n- User leak: {ghp}"),
        ],
    )
    .fail_first("rate limited");
    let report = applied(&host, &folders, "Please use bun and prefer dark UI").await;
    assert!(report.used_fallback);
    assert_eq!(host.calls.lock().unwrap()[1].model, model("fallback"));

    let mut written = String::new();
    for dir in [&folders.workspace, &folders.user] {
        written += &read(dir, "entries.json");
        written += &read(dir, "MEMORY.md");
    }
    assert!(written.contains("Use bun") && written.contains("Prefer dark UI"));
    assert!(!written.contains("Made-up rule"));
    for secret in secrets {
        assert!(!written.contains(secret), "{secret} was written: {written}");
    }

    // Taking it back leaves the folder as it was, once.
    let scope = MemoryScope::Workspace;
    let (_, batch) = batch_of(&report, scope);
    let undone = undo_batch(&folders.workspace, scope, &batch).expect("undo");
    assert!(undone.undone && undone.conflicts.is_empty());
    assert_eq!(list_scope_entries(&folders.workspace).unwrap(), []);
    assert_eq!(read(&folders.workspace, "MEMORY.md"), "");
    let again = undo_batch(&folders.workspace, scope, &batch).expect("second undo");
    assert!(!again.undone);

    // An entry the owner changed since stays.
    let scope = MemoryScope::User;
    let (id, batch) = batch_of(&report, scope);
    let text = "Edited by the owner";
    update_entry(&folders.user, scope, &id, text, MemorySource::User, false).expect("edit");
    let kept = undo_batch(&folders.user, scope, &batch).expect("undo");
    assert!(!kept.undone);
    assert_eq!(kept.conflicts, [id]);
}

#[tokio::test]
async fn reads_a_session_only_past_what_was_read_before() {
    let folders = Folders::new();
    let host = FakeHost::new(&folders, &["[]"]);
    let mut lines = vec![
        user_says(1, "Use bun"),
        TranscriptLine {
            seq: 2,
            said: Said::ToolResult {
                tool: "run_command".into(),
                text: "x".repeat(1_000),
                is_error: true,
            },
        },
    ];
    let cancel = CancellationToken::new();
    extract(&host, &folders, &lines, &cancel)
        .await
        .expect("read");
    let asked = host.calls.lock().unwrap()[0].prompt.clone();
    assert!(asked.contains("USER: Use bun"));
    assert!(asked.contains(&format!(
        "TOOL_RESULT (run_command, error): {}\n",
        "x".repeat(300)
    )));

    lines.push(TranscriptLine {
        seq: 3,
        said: Said::Assistant {
            text: "Done.".into(),
            tools: vec![],
        },
    });
    let session = SessionId::from("session-1");
    assert!(!has_new_user_messages(&folders.workspace, &session, &lines));
    let outcome = extract(&host, &folders, &lines, &cancel).await;
    assert!(matches!(outcome, Ok(ExtractionOutcome::NoNewMessages)));
    lines.push(user_says(4, "And pnpm for docs"));
    assert!(has_new_user_messages(&folders.workspace, &session, &lines));
}
