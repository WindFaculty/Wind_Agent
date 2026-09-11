//! Static model catalog (G03-01/G03-03).
//!
//! Distinguishes `Provider`, `ProviderInstance` (configured by the application
//! layer), `Model` and `ModelAlias`. Pricing that is not verified stays
//! `None`/UNKNOWN: a missing price is never treated as `0 USD`.

pub mod catalog;
pub mod error;
pub mod pricing;

pub use catalog::{
    ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
pub use error::CatalogError;
pub use pricing::{CostEstimate, Pricing};
