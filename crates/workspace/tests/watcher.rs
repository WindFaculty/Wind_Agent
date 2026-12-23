#![cfg(windows)]

mod common;

use std::time::Duration;

use common::{Fixture, fixture};
use tokio::sync::broadcast::Receiver;
use windagent_workspace::{ChangeSetDraft, Edit, EventSource, WorkspaceEvent};

async fn wait_for_event(
    receiver: &mut Receiver<WorkspaceEvent>,
    path: &str,
    source: EventSource,
    timeout: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(WorkspaceEvent::FilesChanged {
                paths,
                source: seen,
            })) => {
                if seen == source && paths.iter().any(|seen| seen == path) {
                    return true;
                }
            }
            Ok(Ok(WorkspaceEvent::RescanNeeded)) => {}
            Ok(Err(_)) | Err(_) => return false,
        }
    }
}

async fn drain_for(
    receiver: &mut Receiver<WorkspaceEvent>,
    duration: Duration,
) -> Vec<WorkspaceEvent> {
    let deadline = tokio::time::Instant::now() + duration;
    let mut events = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return events;
        }
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(event)) => events.push(event),
            _ => return events,
        }
    }
}

#[tokio::test]
async fn watcher_reports_external_edits_and_suppresses_our_own_commit_echo() {
    let fixture = fixture();
    fixture.write("watch.txt", "v1\n");
    fixture.workspace.start_watcher().expect("start watcher");
    let mut receiver = fixture.workspace.subscribe();

    let started = std::time::Instant::now();
    fixture.write("watch.txt", "v2\n");
    assert!(
        wait_for_event(
            &mut receiver,
            "watch.txt",
            EventSource::External,
            Duration::from_secs(3)
        )
        .await,
        "watcher did not report the external edit"
    );
    let latency = started.elapsed();
    assert!(
        latency < Duration::from_secs(1),
        "watcher reported the external edit after {latency:?}"
    );

    commit(&fixture, "watch.txt", "v3\n").await;
    let events = drain_for(&mut receiver, Duration::from_millis(1500)).await;
    let mut saw_agent = false;
    for event in events {
        let WorkspaceEvent::FilesChanged { paths, source } = event else {
            continue;
        };
        if source == EventSource::Agent && paths.iter().any(|path| path == "watch.txt") {
            saw_agent = true;
        }
        if source == EventSource::External {
            assert!(
                !paths.iter().any(|path| path == "watch.txt"),
                "watcher echoed our own commit"
            );
        }
    }
    assert!(
        saw_agent,
        "commit did not report its own files_changed event"
    );
    assert_eq!(fixture.text("watch.txt"), "v3\n");
}

async fn commit(fixture: &Fixture, path: &str, text: &str) {
    let base = fixture.read_text(path).version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update(path, &base, Edit::Text(text.to_string()))
        .expect("compile update")
        .build()
        .expect("build");
    fixture.workspace.commit(changeset).await.expect("commit");
}
