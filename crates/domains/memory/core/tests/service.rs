//! The whole domain, with the program around it faked.

mod common;

use std::sync::Arc;

use common::{FakeHost, FakeSession, Folders, WORKSPACE, read, until, user_says};
use serde_json::json;
use windagent_memory::{FinishedSession, list_scope_entries, upkeep_entry_refs};
use windagent_memory_api::{MemoryAction, MemoryScope, MemorySource, MemoryUpkeepStatus};
use windagent_types::{ErrorCode, SessionId, WorkspaceId};

#[tokio::test]
async fn the_owner_writes_changes_and_deletes_entries() {
    let folders = Folders::new();
    let host = Arc::new(FakeHost::new(&folders, &[]));
    let memory = host.open();
    let workspace = WorkspaceId::new(WORKSPACE);
    let scope = MemoryScope::Workspace;

    let entry = memory
        .save(scope, Some(&workspace), None, "Dùng bun")
        .await
        .expect("add");
    assert_eq!(entry.source, MemorySource::User);
    let entry = memory
        .save(scope, Some(&workspace), Some(&entry.id), "Dùng pnpm")
        .await
        .expect("change");
    let seen = memory.get(scope, Some(&workspace), &entry.id).expect("get");
    assert_eq!(seen.as_ref(), Some(&entry));
    assert_eq!(
        memory.list(&workspace, false).expect("list"),
        std::slice::from_ref(&entry)
    );
    memory
        .delete(scope, Some(&workspace), &entry.id)
        .await
        .expect("delete");
    let again = memory.delete(scope, Some(&workspace), &entry.id).await;
    assert_eq!(again, Err(ErrorCode::NotFound));

    let changes = host.changes.lock().unwrap();
    let actions: Vec<_> = changes.iter().map(|(_, change)| change.action).collect();
    assert_eq!(
        actions,
        [
            MemoryAction::Added,
            MemoryAction::Updated,
            MemoryAction::Deleted
        ]
    );
    assert!(
        changes
            .iter()
            .all(|(id, _)| id.as_ref() == Some(&workspace))
    );
}

#[tokio::test]
async fn a_workspace_entry_needs_a_workspace_the_host_knows() {
    let folders = Folders::new();
    let memory = Arc::new(FakeHost::new(&folders, &[])).open();
    let scope = MemoryScope::Workspace;
    let none = memory.save(scope, None, None, "x").await;
    assert_eq!(none.unwrap_err(), ErrorCode::InvalidParams);
    let unknown = WorkspaceId::new("elsewhere");
    let other = memory.save(scope, Some(&unknown), None, "x").await;
    assert_eq!(other.unwrap_err(), ErrorCode::NotFound);
}

#[tokio::test]
async fn upkeep_only_retires_and_merges_and_can_be_undone() {
    let folders = Folders::new();
    let scope = MemoryScope::User;
    folders.add(scope, MemorySource::User, "Luôn chạy bun test.");
    for text in ["Dùng pnpm.", "Dùng pnpm (khuyến nghị).", "Dùng yarn."] {
        folders.add(scope, MemorySource::Extraction, text);
    }
    for i in 1..=5 {
        folders.add(scope, MemorySource::Tool, &format!("Ghi chú {i}"));
    }
    let before = (
        read(&folders.user, "entries.json"),
        read(&folders.user, "MEMORY.md"),
    );
    let refs = upkeep_entry_refs(&list_scope_entries(&folders.user).unwrap());
    let ops = json!([
        { "op": "merge", "refs": [refs[1], refs[2]], "keep": refs[2] },
        { "op": "retire", "refs": [refs[3]] },
        { "op": "retire", "refs": [refs[0]] },
        { "op": "retire", "refs": [refs[4]] },
        { "op": "add", "refs": [refs[5]], "text": "lưu câu này" },
    ]);
    let host = Arc::new(FakeHost::new(&folders, &[&format!("```json\n{ops}\n```")]));
    let memory = host.open();
    let report = memory.run_upkeep(scope, None).await.expect("upkeep");
    assert_eq!(report.status, MemoryUpkeepStatus::Applied, "{report:?}");
    assert_eq!(report.diff.len(), 2);
    // The owner's entry, one past the limit, and an operation that adds text.
    assert_eq!(report.skipped.len(), 3, "{report:?}");
    assert!(host.prompts.lock().unwrap()[0].contains("[owner: giữ nguyên]"));
    assert_eq!(list_scope_entries(&folders.user).unwrap().len(), 7);
    assert!(!read(&folders.user, "entries.json").contains("lưu câu này"));

    let batch = report.batch_id.expect("batch");
    assert!(memory.undo(scope, None, &batch).await.expect("undo").undone);
    let after = (
        read(&folders.user, "entries.json"),
        read(&folders.user, "MEMORY.md"),
    );
    assert_eq!(after, before);
    let page = memory.upkeep_reports(Some(scope), None, None, 20).unwrap();
    assert!(page.items[0].undone);
}

#[tokio::test]
async fn upkeep_that_cannot_help_changes_nothing_and_says_why() {
    let folders = Folders::new();
    let scope = MemoryScope::User;
    let host = Arc::new(FakeHost::new(&folders, &["tôi không biết", "[]"]));
    let memory = host.open();
    let mut statuses = vec![memory.run_upkeep(scope, None).await.unwrap().status];
    folders.add(scope, MemorySource::Tool, "Dùng bun");
    let before = read(&folders.user, "entries.json");
    for _ in 0..3 {
        statuses.push(memory.run_upkeep(scope, None).await.unwrap().status);
    }
    assert_eq!(
        statuses,
        [
            MemoryUpkeepStatus::NoChanges,
            MemoryUpkeepStatus::InvalidOutput,
            MemoryUpkeepStatus::NoChanges,
            MemoryUpkeepStatus::Failed,
        ]
    );
    assert_eq!(read(&folders.user, "entries.json"), before);

    host.config.lock().unwrap().memory.upkeep.enabled = false;
    let off = memory.run_upkeep(scope, None).await;
    assert_eq!(off.unwrap_err(), ErrorCode::PolicyDenied);
}

#[tokio::test]
async fn reports_come_a_page_at_a_time_and_only_the_newest_stay() {
    let folders = Folders::new();
    let memory = Arc::new(FakeHost::new(&folders, &[])).open();
    let mut ids = Vec::new();
    for _ in 0..53 {
        let report = memory.run_upkeep(MemoryScope::User, None).await.unwrap();
        ids.push(report.id);
    }
    ids.reverse();
    let mut seen = Vec::new();
    let mut cursor = None;
    loop {
        let page = memory
            .upkeep_reports(None, None, cursor.as_deref(), 20)
            .expect("page");
        seen.extend(page.items.into_iter().map(|report| report.id));
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, ids[..50]);
    let bad = memory.upkeep_reports(None, None, Some("x"), 20);
    assert_eq!(bad.unwrap_err(), ErrorCode::InvalidParams);
}

#[tokio::test]
async fn the_schedule_runs_every_folder_that_has_something_in_it() {
    let folders = Folders::new();
    folders.add(MemoryScope::Workspace, MemorySource::Tool, "Dùng bun");
    let host = Arc::new(FakeHost::new(&folders, &["[]"]));
    let memory = host.open();
    memory.tick();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(host.prompts.lock().unwrap().is_empty(), "first look");

    // As if the time set at the first look had come.
    let db = folders.root.path().join("profile/data-v4/library.db");
    windagent_db::rusqlite::Connection::open(db)
        .and_then(|db| db.execute("UPDATE memory_upkeep_schedule SET next_run_ms=1", []))
        .expect("move the time");
    memory.tick();
    until("the scheduled report", || {
        let page = memory.upkeep_reports(None, None, None, 20).unwrap();
        page.items.len() == 1 && page.items[0].workspace_id == Some(WorkspaceId::new(WORKSPACE))
    })
    .await;
    memory.tick();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(host.prompts.lock().unwrap().len(), 1, "one run per time");
}

#[tokio::test]
async fn a_quiet_session_is_read_and_told_what_was_kept() {
    let folders = Folders::new();
    let host = Arc::new(FakeHost::new(
        &folders,
        &[
            r#"[{"scope":"workspace","text":"Dùng bun","evidence":"use bun"}]"#,
            "- Dùng bun",
        ],
    ));
    let memory = host.open();
    let session = FakeSession::new(&folders, vec![user_says(1, "Please use bun")]);
    memory.session_idle(session.clone());
    until("the reading", || !host.audits.lock().unwrap().is_empty()).await;
    assert_eq!(host.audits.lock().unwrap()[0]["status"], "completed");
    let published = session.published.lock().unwrap();
    assert_eq!(published.len(), 1);
    assert!(published[0].is_new && published[0].batch_id.is_some());
    assert_eq!(list_scope_entries(&folders.workspace).unwrap().len(), 1);
}

#[tokio::test]
async fn a_session_that_goes_on_is_not_read() {
    let folders = Folders::new();
    let host =
        Arc::new(FakeHost::new(&folders, &["[]"]).pausing_at("Extract durable user preferences"));
    let memory = host.open();
    let session = FakeSession::new(&folders, vec![user_says(1, "Please use bun")]);
    memory.session_idle(session.clone());
    let pause = host.pause.as_ref().unwrap();
    pause.entered.notified().await;
    memory.session_busy(&SessionId::from("session-1"));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(read(&folders.workspace, "entries.json"), "");
    let lines = session.transcript().unwrap();
    let id = session.id();
    assert!(windagent_memory::has_new_user_messages(
        &folders.workspace,
        id,
        &lines
    ));
}
