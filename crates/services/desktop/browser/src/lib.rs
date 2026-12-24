//! Native CDP browser control over Microsoft Edge (DES-G4-052..056,
//! ADR-G4-005, SEC-G4-002..004).

#![forbid(unsafe_code)]

pub mod actions;
pub mod activity;
pub mod error;
pub mod manager;
pub mod process;
pub mod research;
pub mod screencast;
mod service;
pub mod snapshot;
pub mod update;

pub use actions::ACTION_TIMEOUT;
pub use activity::{DOM_QUIET, NET_QUIET, ReadyInfo, SETTLE_CAP};
pub use error::BrowserError;
pub use manager::{
    ActionPageResult, BrowserManager, BrowserSearchItem, CompletedDownload, DEFAULT_IDLE_TIMEOUT,
    DownloadRecord, DownloadRetrigger, RunWaitOutcome, ScreenshotResult, SnapshotResult,
    TabCommand, TabSummary, TabsResult,
};
pub use process::{
    LaunchOptions, build_cdp_launch_args, build_open_profile_args, profile_looks_live,
    resolve_plain_profile_dir,
};
pub use research::{RequestGuard, ResearchTab, page_content_script, search_results_script};
pub use screencast::{
    FRAME_TTL, FrameStore, MAX_FRAMES_PER_RUN, MAX_SCREENCAST_FPS, MIN_FRAME_INTERVAL,
    MemoryFrameStore, NoopFrameStore, SCREENCAST_MAX_WIDTH, StoreFrameStore,
};
pub use snapshot::{DEFAULT_MAX_SNAPSHOT_CHARS, SnapEntry, Snapshot, cap_text};
pub use update::{BrowserUpdateSink, NoopBrowserUpdateSink};
pub use windagent_desktop_api::{ScrollInfo, SettleReport};
