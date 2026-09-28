//! Injectable seams of the router service.
//!
//! Both traits are pure vocabulary: they carry no state and name the two
//! extension points the service is built around — how a physical attempt is
//! dispatched, and how the effective policy is reloaded. The production
//! implementations live in [`crate::production`]; tests inject deterministic
//! backends.

use wind_model::application::{GatewayConsumer, GatewayError, GatewayOutcome, ModelGatewayService};
use wind_model::domain::{CancelToken, ModelRequest};

/// Dispatch seam: production uses the `wind-model` gateway; tests inject
/// deterministic backends.
pub trait RouterBackend: Send + Sync {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError>;

    /// Phase 3 dispatch with the credential pool's selection. The default
    /// ignores the selection and delegates to [`RouterBackend::run`], so Phase
    /// 1/2 backends keep working unchanged; a credential-aware backend can
    /// resolve the key from the `credential_id` reference.
    fn run_with_credential(
        &self,
        _credential_id: Option<&str>,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.run(request, consumer, cancel)
    }
}

impl RouterBackend for ModelGatewayService {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.stream(request, consumer, cancel)
    }
}

/// Reload hook for the effective policy (P02 item 8). The production
/// implementation re-reads the router configuration file, revalidates it and
/// applies the reloadable knobs (quota, budget cap/in-flight) for future
/// admissions; it returns the new revision. It returns `Err` when the file
/// carries a change the hook cannot apply, so a reload never reports success
/// for a configuration that was not taken up. In-flight requests keep the
/// revision they were admitted under.
pub trait PolicyReload: Send + Sync {
    fn reload(&self) -> Result<u64, String>;
}
