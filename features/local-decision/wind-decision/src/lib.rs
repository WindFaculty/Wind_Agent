//! Local Decision Model contract (Desktop V1, `wind_agent_v1.md` sections 15
//! and 26).
//!
//! This is **not** a Router provider and **not** the main reasoning LLM: the
//! local model makes fast tool/browser/desktop/UI decisions, the cloud LLM
//! keeps main reasoning. The engine is deliberately **not locked** — llama.cpp
//! vs a custom Rust/CUDA runtime is decided by the Wave C benchmark — so this
//! crate defines the port ([`ports::LocalModelRuntime`]) and the decision
//! service ([`decision::LocalDecisionService`]) with no inference engine at
//! all. Engines implement the port; the durable trace is implemented by the
//! persistence adapters over [`ports::DecisionTraceStore`].
//!
//! Dependency direction: this crate is a leaf (serde + thiserror only). It
//! never imports SQLite, HTTP, process or platform infrastructure, so both an
//! engine crate and the SQL repository can depend on it.

pub mod decision;
pub mod domain;
pub mod ports;
pub mod runtimes;

pub use decision::{DecisionOutcome, LocalDecisionService};
pub use domain::{
    BenchmarkRun, DecisionKind, DecisionLogEntry, DecisionLogsQuery, DecisionMetrics,
    DecisionRecord, DecisionRecordsQuery, DecisionResult, LocalModelStatus, LocalRuntimeInfo,
    LocalRuntimeState, LogLevel, RuntimeLoadQuery,
};
pub use ports::{
    DecisionError, DecisionRequest, DecisionResponse, DecisionTraceStore, LocalModelRuntime,
    RuntimeProbe, TelemetrySample, TraceError,
};
pub use runtimes::{ScriptedRuntime, UnavailableRuntime};
