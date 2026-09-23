//! Deterministic crash injection for the integration gate (P03).
//!
//! Crash tests spawn the production host with
//! `WIND_INTEGRATION_FAULT_POINT=<name>`; the host aborts exactly at the named
//! boundary. Injection is inert unless the variable is set, so production
//! dispatch carries no behaviour change. The plugin-side fault vocabulary lives
//! in the plugin itself (`WIND_BLENDER_FAULT_POINT`), never in the host.

/// The environment variable read by the host process.
pub const INTEGRATION_FAULT_ENV: &str = "WIND_INTEGRATION_FAULT_POINT";

/// Named integration crash boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationFaultPoint {
    /// The plugin produced (and persisted) its effect, but the durable receipt
    /// has not been written yet. A restart must reconcile by output/hash and
    /// must never blindly re-run the effect.
    AfterEffectBeforeReceipt,
}

impl IntegrationFaultPoint {
    pub const fn name(self) -> &'static str {
        match self {
            IntegrationFaultPoint::AfterEffectBeforeReceipt => "after_integration_effect",
        }
    }
}

/// Return the configured fault point, if any.
pub fn configured_fault_point() -> Option<String> {
    std::env::var(INTEGRATION_FAULT_ENV)
        .ok()
        .filter(|value| !value.is_empty())
}

/// Abort the process when the configured fault point matches.
pub fn crash_if(point: IntegrationFaultPoint) {
    if configured_fault_point().as_deref() == Some(point.name()) {
        eprintln!(
            "wind integration fault injection: aborting at {}",
            point.name()
        );
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_names_are_stable() {
        assert_eq!(
            IntegrationFaultPoint::AfterEffectBeforeReceipt.name(),
            "after_integration_effect"
        );
    }
}
