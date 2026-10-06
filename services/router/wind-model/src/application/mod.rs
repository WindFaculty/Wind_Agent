//! Gateway application layer: configuration, bounded concurrency, metrics,
//! attempt execution and the single production model entry point.

pub mod attempt;
pub mod config;
pub mod dispatch;
pub mod error;
pub mod gateway;
pub mod limits;
pub mod metrics;
pub mod profile_instrumentation;
pub mod timeout_gate;
pub mod worker_support;

pub use config::{GatewayConfig, GatewayLimits, ProviderInstanceConfig, RetryPolicy};
pub use error::{preflight_error, AttemptRecord, FailurePhase, GatewayError};
pub use gateway::{ConsumeOutcome, GatewayConsumer, GatewayOutcome, ModelGatewayService};
pub use limits::{BoundedSemaphore, Permit};
pub use metrics::GatewayMetrics;
pub use profile_instrumentation::{
    ModelAttemptEvent, ModelAttemptSink, ModelAttemptSinkError, ModelObservabilitySnapshot,
    ModelProfileInstrumentation, NoAttemptSink,
};
