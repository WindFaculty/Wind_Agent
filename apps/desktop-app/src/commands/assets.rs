//! Global asset library commands (V1). Owner: `desktop/02-assets`.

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

stub!(assets_list, query);
stub!(assets_get, query);
stub!(assets_import, query);
stub!(assets_update, query);
stub!(assets_delete, query);
stub!(assets_usage_get, query);
stub!(assets_versions_list, query);
