//! Transport and asset-fetch ports.
//!
//! The live reqwest implementation is an adapter concern; the domain only
//! depends on these traits, which the deterministic fixtures also implement.

use crate::error::MeshyError;
use crate::request::MeshyRequest;

/// A create acknowledgement: Meshy returns the external task id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitReceipt {
    pub task_id: String,
}

/// Remote task state as reported by `GET /v2/text-to-3d/{task_id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTaskState {
    InProgress,
    Succeeded,
    Failed,
}

/// One downloadable output URL and its role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetUrl {
    /// `model`, `texture` or `thumbnail`.
    pub role: String,
    pub url: String,
}

impl AssetUrl {
    pub fn new(role: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            url: url.into(),
        }
    }
}

/// A polled task snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStatus {
    pub task_id: String,
    pub state: RemoteTaskState,
    pub progress: u8,
    /// GLB/FBX/OBJ download URLs (in stable order).
    pub model_urls: Vec<String>,
    pub texture_urls: Vec<String>,
    pub thumbnail_url: Option<String>,
    /// Credits the provider reports as consumed, when known.
    pub credits_charged: Option<u32>,
    pub model_version: String,
    pub api_version: String,
    pub failure_reason: Option<String>,
}

impl TaskStatus {
    pub fn in_progress(task_id: impl Into<String>, progress: u8) -> Self {
        Self {
            task_id: task_id.into(),
            state: RemoteTaskState::InProgress,
            progress,
            model_urls: Vec::new(),
            texture_urls: Vec::new(),
            thumbnail_url: None,
            credits_charged: None,
            model_version: crate::request::MESHY_MODEL_VERSION.to_string(),
            api_version: crate::request::MESHY_API_VERSION.to_string(),
            failure_reason: None,
        }
    }

    /// Every downloadable output with its role, in a stable order.
    pub fn download_urls(&self) -> Vec<AssetUrl> {
        let mut urls = Vec::new();
        for (index, url) in self.model_urls.iter().enumerate() {
            urls.push(AssetUrl::new(format!("model_{index}"), url.clone()));
        }
        for (index, url) in self.texture_urls.iter().enumerate() {
            urls.push(AssetUrl::new(format!("texture_{index}"), url.clone()));
        }
        if let Some(thumbnail) = &self.thumbnail_url {
            urls.push(AssetUrl::new("thumbnail", thumbnail.clone()));
        }
        urls
    }
}

/// The Meshy HTTP transport port.
pub trait MeshyTransport {
    /// `POST /v2/text-to-3d`. Must return within the adapter's submit timeout;
    /// on timeout the implementation returns
    /// [`MeshyError::SubmitOutcomeUnknown`].
    fn submit(&self, request: &MeshyRequest) -> Result<SubmitReceipt, MeshyError>;

    /// `GET /v2/text-to-3d/{task_id}`.
    fn poll(&self, task_id: &str) -> Result<TaskStatus, MeshyError>;
}

/// A failed asset fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The signed CDN URL expired (HTTP 403/410).
    Expired { status: u16 },
    /// The object does not exist (HTTP 404).
    NotFound,
    /// A transport-level failure.
    Transport { message: String },
}

impl FetchError {
    pub fn is_expired(&self) -> bool {
        matches!(self, FetchError::Expired { .. })
    }
}

/// Downloads asset bytes from a URL. The manifest sha256 is computed over the
/// returned bytes.
pub trait AssetFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, FetchError>;
}
