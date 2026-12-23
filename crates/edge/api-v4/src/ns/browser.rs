//! Browser runs over the installed Edge profile.

use windagent_api_macros::dto;

use crate::value::{BrowserRunId, Empty, SessionId, Watermark};

crate::methods! {
    group C;
    /// Reads whether Edge and its profile exist, and the runs in progress.
    query "browser.status" BrowserStatus(Empty) -> BrowserStatusResult, v3 ["browser/status"];
    /// Opens the browser profile with its own window.
    command "browser.profile.open" BrowserProfileOpen(Empty) -> BrowserStatusResult, v3 ["browser/open_profile"];
    /// Lets the owner take over a running browser run.
    command "browser.takeover" BrowserTakeover(BrowserRunParams) -> BrowserRun, v3 ["browser/takeover"];
    /// Gives a taken-over browser run back to the agent.
    command "browser.resume" BrowserResume(BrowserRunParams) -> BrowserRun, v3 ["browser/resume"];
    /// Stops a browser run and closes its tab.
    command "browser.stop" BrowserStop(BrowserRunParams) -> BrowserRun, v3 ["browser/stop"];
}

crate::topics! {
    /// Browser runs starting, changing state or closing.
    single "browser" BrowserTopic => BrowserEvent;
}

#[dto]
pub enum BrowserRunState {
    Running,
    /// Taken over by the owner; continue with `browser.resume`.
    WaitingOwner,
    Paused,
    Closed,
}

#[dto]
pub struct BrowserRun {
    pub browser_run_id: BrowserRunId,
    pub session_id: SessionId,
    pub url: Option<String>,
    pub title: Option<String>,
    pub state: BrowserRunState,
}

#[dto]
pub struct BrowserStatusResult {
    /// Microsoft Edge is installed on the host.
    pub installed: bool,
    /// Path of the Edge executable.
    pub edge_path: Option<String>,
    pub profile_exists: bool,
    /// The browser process is running.
    pub running: bool,
    pub runs: Vec<BrowserRun>,
    /// Position in topic `browser`.
    pub watermark: Watermark,
}

#[dto]
pub struct BrowserRunParams {
    pub browser_run_id: BrowserRunId,
}

#[dto(tag = "type", content = "data")]
pub enum BrowserEvent {
    #[serde(rename = "run.updated")]
    RunUpdated(BrowserRun),
}
