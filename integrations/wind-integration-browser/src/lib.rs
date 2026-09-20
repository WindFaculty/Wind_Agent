//! `wind-integration-browser` — WA05 browser vertical slice.

pub mod adapter;
pub mod backend;
pub mod download;
pub mod fixture;
pub mod observation;
pub mod profile;
pub mod reconcile;
pub mod security;

pub use adapter::BrowserAdapter;
pub use backend::{
    BrowserBackend, BrowserError, Download, InteractAction, OracleState, Selector, SubmitRecord,
};
pub use download::{DownloadPolicy, DownloadPolicyError, DownloadReceipt, DownloadStatus};
pub use fixture::{FixtureBrowser, SharedBrowser};
pub use observation::{Observation, SelectorScope};
pub use profile::{EdgeProfile, ProfileError, SessionState};
pub use reconcile::reconcile_submit;
pub use security::{redact_secrets, sanitize_page_text, Trust};
