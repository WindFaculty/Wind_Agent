//! The other domains a session stands on.

use std::sync::Arc;

use windagent_extension_api::Skills;
use windagent_memory_api::Memories;
use windagent_policy_api::Policy;
use windagent_session_api::log::EventLogs;

use crate::tool::Toolset;

/// What a session needs of other domains, whatever tools it has.
#[derive(Clone)]
pub struct SessionServices {
    pub policy: Arc<dyn Policy>,
    pub skills: Arc<dyn Skills>,
    pub memories: Arc<dyn Memories>,
    pub logs: Arc<dyn EventLogs>,
    pub tools: Arc<dyn Toolset>,
}
