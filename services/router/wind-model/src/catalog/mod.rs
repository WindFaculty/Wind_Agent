//! Static model catalog (G03-01/G03-03; moved from `wind-model-catalog` at P05).
//!
//! Distinguishes `Provider`, `ProviderInstance` (configured by the application
//! layer) and `Model`/model alias. Pricing that is not verified stays
//! `None`/UNKNOWN: a missing price is never treated as `0 USD`.

pub mod error;
pub mod google_quota;
pub mod static_catalog;
pub mod target_models;

pub use error::CatalogError;
pub use google_quota::{
    google_quota_snapshot, GoogleModelQuota, GoogleQuotaSnapshot, QuotaCeiling,
};
pub use static_catalog::{
    ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
pub use target_models::{
    google_provider, target_model_records, unverified_role_capabilities, xkiro_provider,
    TARGET_MODEL_IDS,
};
