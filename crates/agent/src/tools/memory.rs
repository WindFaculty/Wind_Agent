//! `memory`: persistent cross-session memory tool (`view`, `add`, `update`, `remove`)
//! (DES-G5-014, DES-G5-205, SEC-G5-006).

use std::path::PathBuf;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_memory::{
    add_entry, delete_entry, find_entry_scope, list_memories, list_scope_entries, update_entry,
};
use windagent_memory_api::{MemoryAction, MemoryScope, MemorySource};
use windagent_policy::Action;
use windagent_session_api::{ContentBlock, SessionUpdate, ToolKind};
use windagent_store::ProfileRoot;
use windagent_types::ErrorCode;
use windagent_workspace::Workspace;

use crate::item::Item;
use crate::tool_api::ToolSession;
use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryToolAction {
    View,
    Add,
    Update,
    Remove,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryToolParams {
    /// Action to perform: `view`, `add`, `update`, or `remove`.
    pub action: MemoryToolAction,
    /// Target memory scope: `workspace` (default for `add`) or `user` (global across workspaces).
    #[serde(default)]
    pub scope: Option<MemoryScope>,
    /// Target memory entry ULID (required for `update` and `remove`, optional filter for `view`).
    #[serde(default)]
    pub memory_id: Option<String>,
    /// Concise durable preference, convention, or correction text (required for `add` and `update`).
    #[serde(default)]
    pub text: Option<String>,
}

pub struct MemoryTool;

/// The folder that holds what is remembered in this scope.
#[must_use]
pub fn scope_memory_dir(workspace: &Workspace, scope: MemoryScope) -> PathBuf {
    match scope {
        MemoryScope::User => workspace.profile().memory_dir(),
        MemoryScope::Workspace => ProfileRoot::workspace_local(workspace.root()).memory_dir(),
    }
}

impl Tool for MemoryTool {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "memory".to_string(),
            description: "Read or manage persistent memory entries ({action: \"view\"|\"add\"|\"update\"|\"remove\", scope?: \"workspace\"|\"user\", memory_id?, text?}). `view` is read-only and allowed in plan/spec mode; `add`/`update`/`remove` write memory (workspace scope auto-allows; user scope asks permission; secrets are filtered).".to_string(),
            parameters: params_schema::<MemoryToolParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: MemoryToolParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        match params.action {
            MemoryToolAction::View => Ok(vec![Action::Other]),
            MemoryToolAction::Add => {
                let text = params.text.as_deref().map(str::trim).unwrap_or("");
                if text.is_empty() {
                    return Err("Thiếu nội dung memory (`text`) cho action `add`.".to_string());
                }
                let scope = params.scope.unwrap_or(MemoryScope::Workspace);
                Ok(vec![Action::MemoryWrite { scope }])
            }
            MemoryToolAction::Update => {
                let id = params.memory_id.as_deref().map(str::trim).unwrap_or("");
                if id.is_empty() {
                    return Err("Thiếu `memory_id` cho action `update`.".to_string());
                }
                let text = params.text.as_deref().map(str::trim).unwrap_or("");
                if text.is_empty() {
                    return Err("Thiếu nội dung memory (`text`) cho action `update`.".to_string());
                }
                let scope = resolve_target_scope(ctx, params.scope, id);
                Ok(vec![Action::MemoryWrite { scope }])
            }
            MemoryToolAction::Remove => {
                let id = params.memory_id.as_deref().map(str::trim).unwrap_or("");
                if id.is_empty() {
                    return Err("Thiếu `memory_id` cho action `remove`.".to_string());
                }
                let scope = resolve_target_scope(ctx, params.scope, id);
                Ok(vec![Action::MemoryWrite { scope }])
            }
        }
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: MemoryToolParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Tham số không hợp lệ: {error}"));
                }
            };
            let ws_dir = scope_memory_dir(&ctx.workspace, MemoryScope::Workspace);
            let user_dir = scope_memory_dir(&ctx.workspace, MemoryScope::User);

            match params.action {
                MemoryToolAction::View => {
                    let entries = match params.scope {
                        Some(MemoryScope::Workspace) => list_scope_entries(&ws_dir),
                        Some(MemoryScope::User) => list_scope_entries(&user_dir),
                        None => list_memories(&user_dir, Some(&ws_dir), false),
                    };
                    let mut entries = match entries {
                        Ok(entries) => entries,
                        Err(error) => return ToolOutcome::error(error),
                    };
                    if let Some(id) = params
                        .memory_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        entries.retain(|entry| entry.id == id);
                        if entries.is_empty() {
                            return ToolOutcome::error(format!("Không tìm thấy memory `{id}`."));
                        }
                    }
                    ToolOutcome::ok(json!({ "entries": entries }).to_string())
                }
                MemoryToolAction::Add => {
                    let text = params.text.as_deref().map(str::trim).unwrap_or("");
                    let scope = params.scope.unwrap_or(MemoryScope::Workspace);
                    let dir = scope_memory_dir(&ctx.workspace, scope);
                    let evidence = latest_user_message_text(ctx.session.as_ref());
                    match add_entry(
                        &dir,
                        scope,
                        text,
                        evidence.as_deref(),
                        MemorySource::Tool,
                        true,
                    ) {
                        Ok((entry, action)) => {
                            ctx.emit(SessionUpdate::MemoryUpdated {
                                memory_id: entry.id.clone(),
                                scope,
                                action,
                                is_new: true,
                                batch_id: None,
                            })
                            .await;
                            ToolOutcome::ok(
                                json!({
                                    "memory_id": entry.id,
                                    "scope": entry.scope,
                                    "action": action,
                                    "text": entry.text,
                                })
                                .to_string(),
                            )
                        }
                        Err(ErrorCode::InvalidParams) => ToolOutcome::error(
                            "Nội dung memory rỗng hoặc chỉ chứa thông tin bí mật đã bị lọc."
                                .to_string(),
                        ),
                        Err(code) => ToolOutcome::error(format!(
                            "Không thể lưu memory: {}",
                            code.default_message()
                        )),
                    }
                }
                MemoryToolAction::Update => {
                    let id = params.memory_id.as_deref().map(str::trim).unwrap_or("");
                    let text = params.text.as_deref().map(str::trim).unwrap_or("");
                    let scope = resolve_target_scope(ctx, params.scope, id);
                    let dir = scope_memory_dir(&ctx.workspace, scope);
                    match update_entry(&dir, scope, id, text, MemorySource::Tool, false) {
                        Ok(entry) => {
                            ctx.emit(SessionUpdate::MemoryUpdated {
                                memory_id: entry.id.clone(),
                                scope,
                                action: MemoryAction::Updated,
                                is_new: false,
                                batch_id: None,
                            })
                            .await;
                            ToolOutcome::ok(
                                json!({
                                    "memory_id": entry.id,
                                    "scope": entry.scope,
                                    "text": entry.text,
                                })
                                .to_string(),
                            )
                        }
                        Err(ErrorCode::NotFound) => {
                            ToolOutcome::error(format!("Không tìm thấy memory `{id}`."))
                        }
                        Err(ErrorCode::InvalidParams) => ToolOutcome::error(
                            "Nội dung memory rỗng hoặc chỉ chứa thông tin bí mật đã bị lọc."
                                .to_string(),
                        ),
                        Err(code) => ToolOutcome::error(format!(
                            "Không thể cập nhật memory: {}",
                            code.default_message()
                        )),
                    }
                }
                MemoryToolAction::Remove => {
                    let id = params.memory_id.as_deref().map(str::trim).unwrap_or("");
                    let scope = resolve_target_scope(ctx, params.scope, id);
                    let dir = scope_memory_dir(&ctx.workspace, scope);
                    match delete_entry(&dir, scope, id) {
                        Ok(()) => {
                            ctx.emit(SessionUpdate::MemoryUpdated {
                                memory_id: id.to_string(),
                                scope,
                                action: MemoryAction::Deleted,
                                is_new: false,
                                batch_id: None,
                            })
                            .await;
                            ToolOutcome::ok(
                                json!({
                                    "memory_id": id,
                                    "scope": scope,
                                    "deleted": true,
                                })
                                .to_string(),
                            )
                        }
                        Err(ErrorCode::NotFound) => {
                            ToolOutcome::error(format!("Không tìm thấy memory `{id}`."))
                        }
                        Err(code) => ToolOutcome::error(format!(
                            "Không thể xóa memory: {}",
                            code.default_message()
                        )),
                    }
                }
            }
        })
    }
}

fn resolve_target_scope(
    ctx: &ToolContext,
    explicit: Option<MemoryScope>,
    memory_id: &str,
) -> MemoryScope {
    if let Some(scope) = explicit {
        return scope;
    }
    let ws_dir = scope_memory_dir(&ctx.workspace, MemoryScope::Workspace);
    let user_dir = scope_memory_dir(&ctx.workspace, MemoryScope::User);
    find_entry_scope(&ws_dir, &user_dir, memory_id).unwrap_or(MemoryScope::Workspace)
}

fn latest_user_message_text(session: &dyn ToolSession) -> Option<String> {
    let items = session.items().ok()?;
    items.iter().rev().find_map(|(_, item)| match item {
        Item::UserMessage {
            content,
            system: false,
            ..
        } => {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    })
}
