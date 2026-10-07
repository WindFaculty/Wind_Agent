//! Local Decision Model commands (V1). Owners: Wave C
//! (`desktop/13-local-model-runtime-contract` first).
//!
//! The engine is deliberately not locked: the contract is engine-agnostic and
//! the runtime is chosen after the `desktop/14` benchmark
//! (llama.cpp vs custom Rust/CUDA).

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

stub!(decision_status_get);
stub!(decision_records_list, query);
stub!(decision_logs_list, query);
stub!(decision_metrics_get);
stub!(decision_runtime_get);
stub!(decision_runtime_load, query);
stub!(decision_runtime_unload);
stub!(decision_benchmarks_list);
