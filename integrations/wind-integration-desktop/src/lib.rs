//! `wind-integration-desktop` — WA05 Windows desktop vertical slice.

pub mod adapter;
pub mod bridge;
pub mod fallback;
pub mod fixture;
pub mod lease;
pub mod observation;

pub use adapter::DesktopAdapter;
pub use bridge::{
    require_fresh_target, AppIdentity, Bounds, BridgeError, Control, DesktopBridge, WindowIdentity,
};
pub use fallback::{plan_fallback, FallbackDecision};
pub use fixture::{FixtureDesktopBridge, SharedDesktop};
pub use lease::{InteractionLease, LeaseError, SingleInteractionLeaseManager};
pub use observation::{DesktopObservation, VisualFallback};
