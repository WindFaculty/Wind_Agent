//! Compatibility bridge (P05): the static model catalog moved to
//! `wind-model` (`core/model/wind-model/src/catalog`).
//!
//! Explicit re-exports only; no owner logic lives here. Removed at P13.

pub use wind_model::catalog::{
    CatalogError, ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
pub use wind_model::domain::{CostEstimate, Pricing};
