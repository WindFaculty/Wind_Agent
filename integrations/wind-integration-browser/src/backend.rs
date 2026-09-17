//! Browser backend port and vocabulary.
//!
//! A real backend (CDP/Playwright) is an adapter; the fixture backend ships
//! here so the vertical slice is deterministic and testable offline. Selectors
//! are scoped to a document/frame identity so a navigation cannot silently
//! reuse a stale selector.

use serde_json::Value;
use thiserror::Error;

use wind_integration_sdk::ArtifactRef;

/// A selector bound to the document and frame it was observed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    pub css: String,
    pub frame_id: String,
    pub document_revision: u64,
}

impl Selector {
    pub fn new(css: impl Into<String>, frame_id: impl Into<String>, document_revision: u64) -> Self {
        Self {
            css: css.into(),
            frame_id: frame_id.into(),
            document_revision,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractAction {
    Click,
    Focus,
    Type,
    Submit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitRecord {
    pub external_operation_id: String,
    pub form_selector: String,
}

/// Server-side state oracle used to reconcile a lost submit response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleState {
    Unknown,
    Committed {
        external_operation_id: String,
        revision: u64,
    },
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserError {
    #[error("not attached to a browser context")]
    NotAttached,
    #[error("navigation failed: {0}")]
    Navigation(String),
    #[error("selector {selector:?} is stale (document revision {found}, expected {expected})")]
    StaleSelector {
        selector: String,
        expected: u64,
        found: u64,
    },
    #[error("interaction failed: {0}")]
    Interaction(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("submit failed: {0}")]
    Submit(String),
    #[error("browser protocol error: {0}")]
    Protocol(String),
}

/// The mechanics a browser adapter needs.
pub trait BrowserBackend {
    fn navigate(&mut self, url: &str) -> Result<crate::observation::Observation, BrowserError>;
    fn observe(&mut self) -> Result<crate::observation::Observation, BrowserError>;
    fn interact(
        &mut self,
        selector: &Selector,
        action: InteractAction,
    ) -> Result<crate::observation::Observation, BrowserError>;
    fn download(&mut self, url: &str, dest: &str) -> Result<ArtifactRef, BrowserError>;

    /// Submit a form. A backend may commit the submit and then lose the
    /// response; the caller must reconcile by `external_operation_id`.
    fn submit(
        &mut self,
        form_selector: &Selector,
        fields: &Value,
        external_operation_id: &str,
    ) -> Result<(), BrowserError>;

    fn oracle(&self, external_operation_id: &str) -> OracleState;
}
