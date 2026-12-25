//! The browser a session drives.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_types::SessionId;

use crate::{BrowserError, BrowserRunInfo, BrowserStatusResult, BrowserTargetFacts};

/// `quiet` or `cap`. Behind a name, so that serde does not take it for text
/// borrowed from the message.
pub type SettleReason = &'static str;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettleReport {
    #[serde(deserialize_with = "settle_reason")]
    pub why: SettleReason,
    pub elapsed: Duration,
    pub pending: usize,
    pub net_events: u64,
    pub dom_events: u64,
}

/// The reasons are a fixed set, kept as constants.
fn settle_reason<'de, D: Deserializer<'de>>(from: D) -> Result<SettleReason, D::Error> {
    Ok(match String::deserialize(from)?.as_str() {
        "quiet" => "quiet",
        "cap" => "cap",
        _ => "other",
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollInfo {
    pub scroll_x: f64,
    pub scroll_y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub seq: u64,
    pub guid: String,
    pub url: String,
    pub suggested_filename: String,
    pub state: String,
    pub received_bytes: f64,
    pub total_bytes: f64,
}

/// Outcome of checking whether a run was paused by `browser/takeover`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunWaitOutcome {
    Active,
    ResumedAfterPause,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapEntry {
    pub label: String,
    pub role: String,
    pub name: String,
    pub backend: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub text: String,
    pub refs: HashMap<String, i64>,
    pub entries: Vec<SnapEntry>,
    pub total_nodes: usize,
    pub emitted_nodes: usize,
    pub chars_before: usize,
    pub chars_after: usize,
    pub ax_ms: u128,
    pub build_ms: u128,
}

impl Snapshot {
    #[must_use]
    pub fn find(&self, role: &str, name_contains: &str) -> Option<&SnapEntry> {
        let needle = name_contains.to_lowercase();
        self.entries.iter().find(|entry| {
            (role.is_empty() || entry.role.eq_ignore_ascii_case(role))
                && entry.name.to_lowercase().contains(&needle)
        })
    }

    #[must_use]
    pub fn resolve_ref(&self, element_ref: &str) -> Option<&SnapEntry> {
        let normalized = element_ref
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        self.entries.iter().find(|entry| entry.label == normalized)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionPageResult {
    pub run_id: String,
    pub url: String,
    pub title: String,
    pub settle: SettleReport,
    pub downloads: Vec<DownloadRecord>,
    pub scroll: Option<ScrollInfo>,
    pub selected: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotResult {
    pub run_id: String,
    pub url: String,
    pub title: String,
    pub snapshot: Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotResult {
    pub run_id: String,
    pub url: String,
    pub title: String,
    #[serde(with = "crate::bytes")]
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabCommand {
    List,
    New,
    Close(Option<usize>),
    Switch(usize),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserSearchItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSummary {
    pub index: usize,
    pub active: bool,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabsResult {
    pub run_id: String,
    pub message: String,
    pub tabs: Vec<TabSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DownloadRetrigger {
    Click { element_ref: String },
    OpenUrl { url: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletedDownload {
    pub run_id: String,
    pub guid: String,
    pub url: String,
    pub suggested_filename: String,
    pub saved_path: PathBuf,
    pub state: String,
    pub total_bytes: f64,
}

/// Decides whether the research tab may send one document request.
pub type RequestGuard = Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>;

/// A tab in the background that reads pages for a search. It closes when it is
/// dropped.
pub trait ResearchTab: Send + Sync {
    fn navigate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), BrowserError>>;
    /// Addresses the guard refused since the last navigation.
    fn blocked(&self) -> Vec<String>;
    /// The organic results of a search page.
    fn search_results(&self) -> BoxFuture<'_, Result<Value, BrowserError>>;
    /// The main text of an article.
    fn page_content(&self) -> BoxFuture<'_, Result<Value, BrowserError>>;
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// One browser for the whole program; each session has a run of its own in it.
pub trait Browser: Send + Sync {
    fn status(&self) -> BoxFuture<'_, Result<BrowserStatusResult, BrowserError>>;

    fn open_profile<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserError>>;

    fn takeover<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>>;

    fn resume<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>>;

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>>;

    /// Removes the run owned by `session_id` and its session mapping so
    /// `status` no longer lists it. Used only by the ephemeral browser
    /// search backend after the run has been stopped.
    fn discard_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()>;

    /// Stops any active browser run owned by `session_id` (e.g. when a session closes).
    fn stop_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()>;

    fn set_waiting_owner<'a>(
        &'a self,
        session_id: &'a SessionId,
        waiting: bool,
    ) -> BoxFuture<'a, ()>;

    /// Waits if the session's run is currently paused due to `browser/takeover`,
    /// returning whether a pause occurred before resuming.
    fn wait_if_paused_for_session<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RunWaitOutcome, BrowserError>>;

    fn run_cancel_token<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<CancellationToken>>;

    fn current_run_info<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<BrowserRunInfo>>;

    fn next_step<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, (String, u64)>;

    fn open_url<'a>(
        &'a self,
        session_id: &'a SessionId,
        url: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn snapshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_chars: Option<usize>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SnapshotResult, BrowserError>>;

    fn extract_search_results<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_results: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<BrowserSearchItem>, BrowserError>>;

    fn classify_ref<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(i64, BrowserTargetFacts), BrowserError>>;

    fn classify_active<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<BrowserTargetFacts, BrowserError>>;

    fn click<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn type_text<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        text: &'a str,
        submit: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn press_key<'a>(
        &'a self,
        session_id: &'a SessionId,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn select<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        value: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn scroll<'a>(
        &'a self,
        session_id: &'a SessionId,
        up: bool,
        amount: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn back<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>>;

    fn screenshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ScreenshotResult, BrowserError>>;

    fn tabs<'a>(
        &'a self,
        session_id: &'a SessionId,
        command: TabCommand,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<TabsResult, BrowserError>>;

    /// Temporarily allows a user-approved download into `downloads_dir`,
    /// re-triggers it, waits for completion, and restores `behavior=deny`.
    fn complete_approved_download<'a>(
        &'a self,
        session_id: &'a SessionId,
        downloads_dir: &'a Path,
        retrigger: DownloadRetrigger,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CompletedDownload, BrowserError>>;

    /// Closes the browser for good.
    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()>;

    /// Opens a tab without taking the focus. `guard` decides on every document
    /// it asks for, redirects included.
    fn open_research_tab(
        &self,
        guard: RequestGuard,
    ) -> BoxFuture<'_, Result<Box<dyn ResearchTab>, BrowserError>>;
}
