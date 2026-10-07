//! Agent commands (V1). Owner: `desktop/01-agent-runtime`.
//!
//! These expose the existing agent runtime over the control plane: sessions,
//! messages, streaming events, tools, todos, sub-agent hierarchy, usage and
//! logs. They are stubs until the backend branch lands; the renderer runs on
//! the mock transport until then.

macro_rules! stub {
    ($name:ident) => {
        #[tauri::command]
        pub fn $name() -> Result<serde_json::Value, String> {
            Err(super::not_implemented(stringify!($name)))
        }
    };
    ($name:ident, query) => {
        #[tauri::command]
        pub fn $name(query: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
            let _ = query;
            Err(super::not_implemented(stringify!($name)))
        }
    };
}

stub!(agent_sessions_list);
stub!(agent_session_create, query);
stub!(agent_session_get, query);
stub!(agent_session_delete, query);
stub!(agent_messages_list, query);
stub!(agent_message_send, query);
stub!(agent_turn_cancel, query);
stub!(agent_subagents_list, query);
stub!(agent_subagent_get, query);
stub!(agent_todos_list, query);
stub!(agent_tools_list, query);
stub!(agent_logs_list, query);
stub!(agent_usage_get, query);
stub!(agent_events_poll, query);
