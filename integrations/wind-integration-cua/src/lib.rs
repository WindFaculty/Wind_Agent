//! Pinned Cua Driver protocol boundary.
//!
//! WindAgent owns policy and target selection. This crate translates to the
//! local Driver daemon wire format at Cua SHA
//! `912a4550b72a770f3a21e1f3453961a9eca9de08`; it does not embed Cua
//! source or authorize a computer action. Host-side lifecycle ownership and
//! desktop/browser mechanics adapters are separate integration steps.

mod protocol;
mod translate;
mod transport;

pub use protocol::{
    CuaClient, CuaError, DaemonMetadata, DaemonRequest, DaemonResponse, DriverOperation,
};
pub use translate::{bind_exact_window, click_bound_element, TargetProof};
pub use transport::{DriverTransport, NamedPipeTransport};
