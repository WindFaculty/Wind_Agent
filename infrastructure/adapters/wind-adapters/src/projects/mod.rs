//! Final-output catalog (`wind_agent_v1.md` mục 13).
//!
//! Projects manages final outputs only — never intermediate renders. One
//! workspace owns one catalog: `projects_outputs` metadata in SQLite, the
//! delivered files on disk (named by `output_location` / `video_path` /
//! `poster_path`). No bytes ever land in the database.
//!
//! There is no producer in this branch: the render/edit pipeline (Wave B)
//! registers rows through [`OutputCatalog::register`]. Until then the catalog
//! is honestly empty and the UI renders its EMPTY state.

pub mod catalog;
pub mod error;
pub mod repository;
pub mod views;

pub use catalog::{
    FolderOpener, OutputCatalog, OutputListQuery, SystemFolderOpener, OUTPUT_CONTAINERS,
    OUTPUT_STATUSES,
};
pub use error::ProjectError;
pub use repository::{OutputRepository, OutputRow};
pub use views::{ExportReport, OpenReport, OutputDetailView, OutputSummaryView};
