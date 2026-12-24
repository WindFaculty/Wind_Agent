//! What the virtual assistant asks of settings, the desktop, workspaces and
//! sessions.

use std::fmt::Debug;
use std::sync::{Arc, Weak};

use serde_json::{Value, json};
use windagent_assistant::{AssistantHost, Change, FileEntry, FileText, Found, Hit};
use windagent_gateway_api::BoxFuture;
use windagent_session_api::ContentBlock;
use windagent_types::{ModelRef, SessionId, TurnId, WorkspaceId};
use windagent_workspace::{
    GrepOptions, ReadResult, Workspace, grep, list_tree, paths::resolve, read_text_range,
};

use crate::orchestration::Orchestrator;
use windagent_host_sessions::sessions::SessionActor;

/// The host holds the assistant beside this layer, so the way back is weak.
pub struct AssistantPort(pub Weak<Orchestrator>);

fn shown(error: impl Debug) -> String {
    format!("{error:?}")
}

/// `Dir` as `dir`: the names the assistant's model already knows.
fn lower(value: impl Debug) -> String {
    shown(value).to_lowercase()
}

impl AssistantPort {
    fn host(&self) -> Result<Arc<Orchestrator>, String> {
        let host = self.0.upgrade();
        host.ok_or_else(|| "Ứng dụng đang tắt.".to_string())
    }

    /// Reads the workspace on a blocking thread.
    async fn read<T: Send + 'static>(
        &self,
        id: &WorkspaceId,
        work: impl FnOnce(&Workspace) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let actor = self
            .host()?
            .ensure_workspace(id)
            .await
            .map_err(|_| "Không mở được workspace hiện tại.".to_string())?;
        let workspace = Arc::clone(&actor.workspace);
        tokio::task::spawn_blocking(move || work(&workspace))
            .await
            .map_err(|_| "Lỗi khi đọc workspace.".to_string())?
    }

    async fn session(&self, id: &SessionId) -> Result<Arc<SessionActor>, String> {
        let session = self.host()?.ensure_session(id).await;
        session.map_err(|_| "Không tìm thấy phiên WindAgent đang mở.".to_string())
    }
}

impl AssistantHost for AssistantPort {
    fn default_model(&self) -> Option<ModelRef> {
        let model = self.0.upgrade()?.settings_snapshot().default_model;
        model.filter(|model| !model.is_auto())
    }

    fn claim_desktop(&self) -> Result<Box<dyn Send>, String> {
        Ok(Box::new(self.host()?.worker_desktop.assistant_claim()?))
    }

    fn list_files<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        path: &'a str,
        depth: u32,
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        let path = path.to_string();
        Box::pin(self.read(workspace, move |workspace| {
            let path = resolve(workspace, &path, None).map_err(shown)?;
            let entries = list_tree(workspace, &path, depth, false).map_err(shown)?;
            let entries = entries.into_iter().map(|entry| FileEntry {
                kind: lower(entry.kind),
                path: entry.path,
            });
            Ok(entries.collect())
        }))
    }

    fn read_file<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        path: &'a str,
        start_line: Option<u64>,
        max_lines: u64,
    ) -> BoxFuture<'a, Result<FileText, String>> {
        let path = path.to_string();
        Box::pin(self.read(workspace, move |workspace| {
            let path = resolve(workspace, &path, None).map_err(shown)?;
            let read = read_text_range(workspace, &path, start_line, Some(max_lines));
            Ok(match read.map_err(shown)? {
                ReadResult::Text(text) => FileText::Text {
                    total_lines: text.total_lines,
                    truncated: text.truncated,
                    text: text.text,
                },
                ReadResult::Binary(_) => FileText::Binary,
            })
        }))
    }

    fn search<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        pattern: &'a str,
        glob: Option<&'a str>,
        max_results: usize,
    ) -> BoxFuture<'a, Result<Found, String>> {
        let (pattern, glob) = (pattern.to_string(), glob.map(str::to_string));
        Box::pin(self.read(workspace, move |workspace| {
            let options = GrepOptions {
                pattern: &pattern,
                glob: glob.as_deref(),
                case_insensitive: true,
                max_results,
                include_secret: false,
                path_prefix: None,
            };
            let found = grep(workspace, &options).map_err(shown)?;
            let hits = found.matches.into_iter().map(|hit| Hit {
                path: hit.path,
                line: hit.line,
                preview: hit.preview,
            });
            Ok(Found {
                hits: hits.collect(),
                truncated: found.truncated,
            })
        }))
    }

    fn recent_changes<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<Change>, String>> {
        Box::pin(self.read(workspace, move |workspace| {
            let mut stored = workspace.changesets();
            stored.sort_by_key(|entry| std::cmp::Reverse(entry.changeset.created_ms));
            stored.truncate(limit);
            let changes = stored.into_iter().map(|entry| Change {
                source: lower(entry.changeset.source),
                files: entry
                    .changeset
                    .ops
                    .iter()
                    .map(|op| op.path.to_string_lossy().into_owned())
                    .collect(),
                id: entry.changeset.id.to_string(),
            });
            Ok(changes.collect())
        }))
    }

    fn recent_items<'a>(
        &'a self,
        session: &'a SessionId,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<Value>, String>> {
        Box::pin(async move {
            let actor = self.session(session).await?;
            let page = actor
                .session
                .snapshot_page(None, None, limit)
                .map_err(|error| format!("Không đọc được lịch sử phiên: {:?}", error.code()))?;
            let items = page.items.into_iter();
            Ok(items
                .map(|item| serde_json::to_value(item).unwrap_or_else(|_| json!({})))
                .collect())
        })
    }

    fn delegate<'a>(
        &'a self,
        session: &'a SessionId,
        prompt: String,
    ) -> BoxFuture<'a, Result<TurnId, String>> {
        Box::pin(async move {
            let host = self.host()?;
            let actor = self.session(session).await?;
            if let Some(hooks) = host.hooks() {
                hooks.turn_starting(actor.session.id());
            }
            let content = vec![ContentBlock::Text { text: prompt }];
            let turn_id = actor.session.prompt(content, None).await.map_err(|error| {
                format!("Không gửi được yêu cầu sang WindAgent: {:?}", error.code())
            })?;
            if let Some(workspace) = host.workspace(&actor.workspace_id) {
                workspace.begin_turn(&turn_id).await;
            }
            actor.index_now().await;
            host.run_turn(&actor, &turn_id);
            Ok(turn_id)
        })
    }
}
