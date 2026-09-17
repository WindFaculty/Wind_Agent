//! `wind-integration-host` — WA05 single execution gate and plugin host.

pub mod gate;
pub mod host;
pub mod plugin;
pub mod store;
pub mod transport;

pub use gate::{
    ExecutionGate, GateContext, GateError, GateOutcome, GatePhase, GateRequest,
};
pub use host::{HostError, IntegrationHost};
pub use plugin::{PluginError, PluginManifest, PluginRegistry, PluginSpec, PluginState, ResourceLimits};
pub use store::{GateStore, MemoryGateStore, OperationRecord};
pub use transport::{
    decode_frame, encode_frame, Frame, FramedTransport, MemoryTransport, TransportError,
    MAX_FRAME_BYTES, MAX_QUEUE_DEPTH,
};
