//! Host wrapper type for the code service's language-server manager.
//!
//! The connector in `ports::code` implements its constructors and host/agent
//! traits; this file only names the type so sessions can hold it without a
//! module cycle back through `ports`.

use std::sync::Arc;

pub(crate) struct LspManager {
    pub(crate) core: Arc<windagent_code::lsp::LspManager>,
    #[cfg(test)]
    pub(crate) supervisor: Arc<windagent_platform::supervisor::ProcessSupervisor>,
}
