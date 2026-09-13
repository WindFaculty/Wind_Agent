//! Compatibility bridge (P05): the model gateway moved to `wind-model`
//! (`core/model/wind-model/src/application`).
//!
//! Explicit re-exports only; the gateway pipeline, routing, streaming and
//! attempt execution live in `wind-model`. Removed at P13.

pub use wind_model::application::{
    AttemptRecord, BoundedSemaphore, ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayError,
    GatewayLimits, GatewayMetrics, GatewayOutcome, ModelGatewayService, Permit,
    ProviderInstanceConfig, RetryPolicy,
};
pub use wind_model::streaming::StreamAssembler;
