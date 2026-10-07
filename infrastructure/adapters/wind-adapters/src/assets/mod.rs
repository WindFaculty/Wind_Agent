//! Global Asset Library (`wind_agent_v1.md` mục 11 and 28).
//!
//! One workspace owns one library: `assets` metadata in SQLite, bytes under
//! `<runtime_root>/assets`. Films and projects never copy a file; they hold an
//! `asset_refs` row naming the version they were built against.

pub mod error;
pub mod library;
pub mod repository;
pub mod views;

pub use error::AssetError;
pub use library::{
    AssetImportRequest, AssetLibrary, AssetListQuery, ASSET_TYPES,
};
pub use repository::{AssetRefRow, AssetRepository, AssetRow, AssetVersionRow};
pub use views::{
    AssetDeleteReport, AssetDetailView, AssetFormatView, AssetPinView, AssetSummaryView,
    AssetUsageView, AssetVersionView, DimensionsView,
};
