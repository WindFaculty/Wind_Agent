//! Thư viện dùng chung cho binary `windagent-guest-runtime` và kiểm thử tích hợp.

pub mod export;
pub mod journal;
pub mod rpc;
pub mod runtime;
pub mod transport;
pub mod worker;

use std::sync::Arc;

/// The rules, skills and memory every session here works with.
#[must_use]
pub fn session_services() -> windagent_agent::SessionServices {
    windagent_agent::SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(windagent_agent::tool_registry::Builtin),
    }
}
