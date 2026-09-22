//! `wind-integration-host` — WA05 single execution gate and plugin host.

pub mod fault;
pub mod gate;
pub mod host;
pub mod launcher;
pub mod plugin;
pub mod process_plugin;
pub mod rpc;
pub mod store;
pub mod transport;

pub use fault::{configured_fault_point, IntegrationFaultPoint, INTEGRATION_FAULT_ENV};
pub use gate::{
    ExecutionGate, GateContext, GateError, GateOutcome, GatePhase, GateRequest,
};
pub use host::{HostError, IntegrationHost, ReconcileReport};
pub use launcher::{
    PluginHandshake, PluginLaunchSpec, PluginProcess, PluginProcessLauncher,
};
pub use plugin::{PluginError, PluginManifest, PluginRegistry, PluginSpec, PluginState, ResourceLimits};
pub use process_plugin::{ProcessPlugin, ProcessPluginError, PluginHealth};
pub use rpc::PluginRpcClient;
pub use store::{GateStore, MemoryGateStore, OperationRecord, StoreError};
pub use transport::{
    decode_frame, encode_frame, Frame, FramedTransport, MemoryTransport, TransportError,
    MAX_FRAME_BYTES, MAX_QUEUE_DEPTH,
};
