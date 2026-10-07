//! Final output catalog commands (V1). Owner: `desktop/04-projects`.
//!
//! Projects manages final outputs only — not intermediate renders.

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

stub!(projects_outputs_list);
stub!(projects_output_get, query);
stub!(projects_open_folder, query);
stub!(projects_export, query);
