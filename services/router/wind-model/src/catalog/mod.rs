//! Static model catalog (G03-01/G03-03; moved from `wind-model-catalog` at P05).
//!
//! Distinguishes `Provider`, `ProviderInstance` (configured by the application
//! layer) and `Model`/model alias. Pricing that is not verified stays
//! `None`/UNKNOWN: a missing price is never treated as `0 USD`.

pub mod error;
pub mod static_catalog;

pub use error::CatalogError;
pub use static_catalog::{
    ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
