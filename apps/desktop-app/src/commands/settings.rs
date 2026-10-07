//! Settings commands (V1). Owner: `desktop/07-settings`.
//!
//! Every setting carries scope / source-of-truth / requires-restart /
//! hot-reload / owner metadata so "UI says saved but the runtime never sees
//! it" cannot recur (wind_agent_v1.md section 36).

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

stub!(settings_catalog_get);
stub!(settings_value_set, query);
stub!(settings_reset_section, query);
stub!(settings_storage_get);
stub!(settings_updates_get);
stub!(settings_about_get);
