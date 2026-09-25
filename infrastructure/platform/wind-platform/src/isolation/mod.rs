//! Isolation mechanics for the beta zone (WA09.P1).
//!
//! * [`trust`]: the deny-by-default access matrix across `Stable`, `Beta`,
//!   `Evaluator` and `Supervisor`, plus a protected-path registry whose digests
//!   a denied write cannot change;
//! * [`profile`]: an honest [`profile::IsolationProfile`] — same-user separation
//!   is never advertised as an OS boundary, and only a strong profile admits
//!   autonomous arbitrary-code execution;
//! * [`broker`]: scoped, budgeted, expiring credential grants; key rotation can
//!   never raise the budget.
//!
//! OS/ACL/AppContainer probes stay behind these decisions; this module is the
//! policy the enforcement must satisfy.

pub mod broker;
pub mod channel;
pub mod profile;
pub mod trust;

pub use broker::{BrokerDecision, CredentialBroker, CredentialGrant};
pub use channel::{ChannelKind, ChannelLayout, ChannelSeparation, SharedLimits};
pub use profile::{IsolationAdmission, IsolationProfile, IsolationStrength};
pub use trust::{
    authorize, AccessDecision, AccessResource, ProtectedPath, ProtectedPathRegistry, TrustZone,
    WriteOutcome,
};
