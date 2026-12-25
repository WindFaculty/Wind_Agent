//! The two ends of [`HostFiles`]: the host's side answers it from its
//! [`CodeHost`], and in the service process [`RemoteHost`] is a [`CodeHost`]
//! again.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch};
use windagent_code_api::{HostFiles, HostFilesClient};

use crate::host::{
    AuditHost, CodeEvent, CodeHost, EventHost, WorkspaceChange, WorkspaceHost, WorkspaceRef,
    WorkspaceWatch,
};

/// Paths in one part of a file list: far below the size limit of a message.
const PATHS_IN_PART: usize = 4_000;

/// Answers the service from the host.
pub struct HostSide(pub Arc<dyn CodeHost>);

impl HostFiles for HostSide {
    fn uncommitted_files(
        &self,
        workspace: WorkspaceRef,
    ) -> BoxFuture<'_, Result<Vec<String>, String>> {
        Box::pin(async move { Ok(self.0.uncommitted_files(&workspace).await) })
    }

    fn watch(&self, workspace: WorkspaceRef) -> BoxFuture<'_, Result<(), String>> {
        let host = Arc::clone(&self.0);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || host.start_watcher(&workspace))
                .await
                .map_err(|error| error.to_string())?
        })
    }

    fn mark(&self, workspace: WorkspaceRef, mark: u64) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move { Ok(self.0.mark(&workspace, mark).await) })
    }

    fn files(&self, workspace: WorkspaceRef) -> BoxStream<'static, Result<Vec<String>, String>> {
        let host = Arc::clone(&self.0);
        let list = async move {
            let listed = tokio::task::spawn_blocking(move || host.list_files(&workspace))
                .await
                .map_err(|error| error.to_string())
                .flatten();
            let parts: Vec<Result<Vec<String>, String>> = match listed {
                Ok(files) => files
                    .chunks(PATHS_IN_PART)
                    .map(|part| Ok(part.to_vec()))
                    .collect(),
                Err(error) => vec![Err(error)],
            };
            stream::iter(parts)
        };
        stream::once(list).flatten().boxed()
    }

    fn changes(
        &self,
        workspace: WorkspaceRef,
    ) -> BoxStream<'static, Result<WorkspaceChange, String>> {
        let events = self.0.subscribe(&workspace);
        let subscribed = stream::iter([Ok(WorkspaceChange::RescanNeeded)]);
        let changes = stream::unfold(events, |mut events| async move {
            let change = match events.recv().await {
                Ok(change) => change,
                Err(broadcast::error::RecvError::Lagged(_)) => WorkspaceChange::RescanNeeded,
                Err(broadcast::error::RecvError::Closed) => return None,
            };
            Some((Ok(change), events))
        });
        subscribed.chain(changes).boxed()
    }

    fn event(&self, event: CodeEvent) {
        self.0.publish(event);
    }

    fn record_process(&self, data: Value) {
        self.0.record_process(data);
    }
}

/// The host, seen from the service process.
pub struct RemoteHost {
    files: Arc<HostFilesClient>,
    profile_root: PathBuf,
    /// For the calls the core makes from blocking threads.
    runtime: Handle,
    /// Openings whose last subscription was answered, even with an error: the
    /// listing then says what is wrong.
    subscribed: watch::Sender<HashSet<usize>>,
}

impl RemoteHost {
    /// Needs a Tokio runtime.
    #[must_use]
    pub fn new(files: HostFilesClient, profile_root: PathBuf) -> Self {
        Self {
            files: Arc::new(files),
            profile_root,
            runtime: Handle::current(),
            subscribed: watch::Sender::new(HashSet::new()),
        }
    }
}

impl WorkspaceHost for RemoteHost {
    fn profile_root(&self) -> PathBuf {
        self.profile_root.clone()
    }

    fn list_files(&self, workspace: &WorkspaceRef) -> Result<Vec<String>, String> {
        self.runtime.block_on(async {
            // A change after the listing must reach the index, so the listing
            // waits for the subscription the index made before.
            let mut subscribed = self.subscribed.subscribe();
            let _ = subscribed
                .wait_for(|openings| openings.contains(&workspace.opening))
                .await;
            let mut files = Vec::new();
            let mut parts = self.files.files(workspace.clone());
            while let Some(part) = parts.next().await {
                files.append(&mut part?);
            }
            Ok(files)
        })
    }

    fn uncommitted_files<'a>(&'a self, workspace: &'a WorkspaceRef) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            self.files
                .uncommitted_files(workspace.clone())
                .await
                .unwrap_or_default()
        })
    }
}

impl WorkspaceWatch for RemoteHost {
    fn subscribe(&self, workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange> {
        let (sender, receiver) = broadcast::channel(256);
        let mut changes = self.files.changes(workspace.clone());
        let subscribed = self.subscribed.clone();
        let opening = workspace.opening;
        subscribed.send_modify(|openings| {
            openings.remove(&opening);
        });
        self.runtime.spawn(async move {
            let first = changes.next().await;
            subscribed.send_modify(|openings| {
                openings.insert(opening);
            });
            if let Some(Ok(_)) = first {
                loop {
                    let change = tokio::select! {
                        change = changes.next() => change,
                        () = sender.closed() => None,
                    };
                    let Some(Ok(change)) = change else { break };
                    if sender.send(change).is_err() {
                        break;
                    }
                }
            }
        });
        receiver
    }

    fn mark<'a>(&'a self, workspace: &'a WorkspaceRef, mark: u64) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            // The host has nowhere to put the mark before it knows the subscription.
            let mut subscribed = self.subscribed.subscribe();
            let _ = subscribed
                .wait_for(|openings| openings.contains(&workspace.opening))
                .await;
            let sent = self.files.mark(workspace.clone(), mark).await;
            sent.unwrap_or(false)
        })
    }

    fn start_watcher(&self, workspace: &WorkspaceRef) -> Result<(), String> {
        self.runtime.block_on(self.files.watch(workspace.clone()))
    }
}

impl AuditHost for RemoteHost {
    fn record_process(&self, data: Value) {
        self.files.record_process(data);
    }
}

impl EventHost for RemoteHost {
    fn publish(&self, event: CodeEvent) {
        self.files.event(event);
    }
}
