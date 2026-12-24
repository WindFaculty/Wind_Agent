//! Host wrapper type for the code service's language-server manager.
//!
//! The connector in `ports::code` implements its constructors and host/agent
//! traits; this file only names the type so sessions can hold it without a
//! module cycle back through `ports`.

use std::sync::Arc;

use windagent_code_api::{LspInstallResult, LspInstalledEntry, LspLanguage};
use windagent_types::{ErrorCode, Failure};

use windagent_host_base::base::Base;

pub struct LspManager {
    pub core: Arc<windagent_code::lsp::LspManager>,
    #[cfg(test)]
    pub supervisor: Arc<windagent_platform::supervisor::ProcessSupervisor>,
}

/// Downloads a server when none is found. Only the user starts this: tools and
/// discovery never download anything.
pub async fn install(
    state: &Base,
    servers: &LspManager,
    language: LspLanguage,
) -> Result<LspInstallResult, Failure> {
    let result = servers
        .install(language)
        .await
        .map_err(|error| Failure::new(*error.code, error.message))?;
    let _lock = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    let lsp = settings.lsp.get_or_insert_with(Default::default);
    lsp.installed
        .retain(|entry| entry.language != result.language);
    lsp.installed.push(LspInstalledEntry {
        language: result.language,
        path: result.path.clone(),
        version: result.version.clone(),
        artifacts: result.artifacts.clone(),
    });
    let mut saved = state.settings.write().map_err(|_| ErrorCode::Internal)?;
    windagent_host_base::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    *saved = settings;
    Ok(result)
}
