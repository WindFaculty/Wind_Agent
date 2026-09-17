//! Resource grants (WA04.P3.T4).

pub mod contract;

pub use contract::{
    check, revalidate, EffectAuthorization, GrantDecision, GrantRequirement, GrantScope,
    GrantSet, ResourceGrant, Revalidation, RevocationReceipt,
};
