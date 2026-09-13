//! Effective timeout resolution (moved from the gateway at P05).
//!
//! Request-level timeouts override instance-level defaults; the gateway then
//! applies its configured floor/caps.

use crate::application::config::ProviderInstanceConfig;
use crate::domain::{ModelRequest, RequestTimeouts};

pub fn effective_timeouts(
    request: &ModelRequest,
    instance: &ProviderInstanceConfig,
) -> RequestTimeouts {
    RequestTimeouts {
        connect_timeout_ms: request
            .timeouts
            .connect_timeout_ms
            .or(instance.timeouts.connect_timeout_ms),
        first_token_timeout_ms: request
            .timeouts
            .first_token_timeout_ms
            .or(instance.timeouts.first_token_timeout_ms),
        idle_timeout_ms: request
            .timeouts
            .idle_timeout_ms
            .or(instance.timeouts.idle_timeout_ms),
        overall_timeout_ms: request
            .timeouts
            .overall_timeout_ms
            .or(instance.timeouts.overall_timeout_ms),
    }
}
