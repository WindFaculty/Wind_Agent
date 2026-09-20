//! `wind-integration-meshy` — WP09 Meshy v2 text-to-3d integration.
//!
//! Turns a 3D asset brief into a provenance-carrying, reusable artifact
//! without ever paying twice by accident:
//!
//! * task lifecycle (`Submitted`, `Polling`, `Succeeded`, `Failed`,
//!   `NeedsAttention`) with persisted external ids;
//! * **AC19** — a submit timeout before a `task_id` is never retried; it is
//!   marked `NeedsAttention`, and a persisted id is only ever resumed;
//! * `AssetManifest` with per-file sha256, credits, rights/provenance and
//!   revision history;
//! * expired-URL recovery from task status (never re-render);
//! * cache/reuse keyed by `(prompt_digest, art_style, topology)` or `asset_id`;
//! * `MeshyBudget`, a credit ledger separate from the LLM token budget;
//! * typed 401/402/429/timeout mappings with no retry loop.
//!
//! The live reqwest transport is an adapter behind [`transport::MeshyTransport`];
//! the deterministic [`fixture`] doubles drive CI with no network or credits.

#![forbid(unsafe_code)]

pub mod budget;
pub mod cache;
pub mod client;
pub mod download;
pub mod error;
pub mod fixture;
pub mod hash;
pub mod manifest;
pub mod orchestrator;
pub mod request;
pub mod task;
pub mod tool;
pub mod transport;

pub use budget::MeshyBudget;
pub use cache::AssetCache;
pub use client::{
    parse_http_error, parse_submit_response, parse_task_status, submit_body, MeshyApiKey,
    DEFAULT_MESHY_ENDPOINT, MESHY_API_KEY_ENV,
};
pub use download::{AssetDownloader, DownloadOutcome};
pub use error::MeshyError;
pub use fixture::{FetchOutcome, FixtureFetcher, FixtureTransport};
pub use hash::sha256_hex;
pub use manifest::{
    redact_secrets, AssetFile, AssetFileRole, AssetManifest, RevisionRecord, RightsEvidence,
    ASSET_MANIFEST_SCHEMA_VERSION,
};
pub use orchestrator::{MeshyOrchestrator, RunOutcome, SubmitOutcome};
pub use request::{
    AssetBrief, AssetKey, MeshyMode, MeshyRequest, MESHY_API_VERSION, MESHY_MODEL_VERSION,
    PREVIEW_CREDIT_ESTIMATE,
};
pub use task::{
    now_ms, FileTaskStore, MemoryTaskStore, MeshyTaskRecord, MeshyTaskState, MeshyTaskStore,
};
pub use tool::{
    handshake, text_to_3d_definition, validate_definition, MESHY_GENERATE_PERMISSION,
    MESHY_TOOL_NAME, MESHY_TOOL_VERSION,
};
pub use transport::{
    AssetFetcher, AssetUrl, FetchError, MeshyTransport, RemoteTaskState, SubmitReceipt,
    TaskStatus,
};
