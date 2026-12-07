//! todo_write: the model's visible task list.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::{SessionUpdate, TodoItem, ToolKind};

use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoEntry {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoWriteParams {
    /// The complete task list after this update.
    pub items: Vec<TodoEntry>,
}

pub struct TodoWrite;

impl Tool for TodoWrite {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "todo_write".to_string(),
            description: "Replace the visible task list. Send the full list every time; use it for multi-step work.".to_string(),
            parameters: params_schema::<TodoWriteParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: TodoWriteParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            if params.items.len() > 100 {
                return ToolOutcome::error("todo_write nhận tối đa 100 việc.");
            }
            let items: Vec<TodoItem> = params
                .items
                .iter()
                .map(|entry| TodoItem {
                    text: entry.text.clone(),
                    done: matches!(entry.status, TodoStatus::Completed),
                })
                .collect();
            let count = items.len();
            ctx.emit(SessionUpdate::TodoUpdated { items }).await;
            ToolOutcome::ok(format!("Đã cập nhật {count} việc."))
        })
    }
}
