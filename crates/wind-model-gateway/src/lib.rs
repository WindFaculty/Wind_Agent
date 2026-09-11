//! Model Gateway (G03-05/G03-08/G03-09/G03-10).
//!
//! The single production path for model requests: validate, resolve, gate
//! capabilities/budget, reserve concurrency, resolve credentials, dispatch to
//! a provider adapter, normalize the stream and reconcile usage. Retry and
//! fallback are bounded and only possible before stream commitment.

// Gateway errors deliberately carry attempt history (provenance).
#![allow(clippy::result_large_err)]

pub mod assembler;
pub mod config;
pub mod error;
pub mod limits;
pub mod metrics;
pub mod service;

pub use assembler::StreamAssembler;
pub use config::{GatewayConfig, GatewayLimits, ProviderInstanceConfig, RetryPolicy};
pub use error::{AttemptRecord, GatewayError};
pub use limits::{BoundedSemaphore, Permit};
pub use metrics::GatewayMetrics;
pub use service::{ConsumeOutcome, GatewayConsumer, GatewayOutcome, ModelGatewayService};
