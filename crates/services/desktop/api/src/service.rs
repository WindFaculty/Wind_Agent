//! The contracts between the desktop service and its host.
//!
//! [`BrowserWire`] and [`ControlWire`] are what the service answers,
//! [`DesktopHost`] is what it asks of the host.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_service::{CallError, service};
use windagent_types::{ContentRef, SessionId};

use crate::{
    ActionPageResult, AxSnapshot, BrowserError, BrowserRunInfo, BrowserSearchItem,
    BrowserStatusResult, BrowserTargetFacts, BrowserUpdate, Bytes, CaptureTarget, CapturedFrame,
    CompletedDownload, DownloadRetrigger, InputEvent, MouseButton, RunWaitOutcome,
    ScreenshotResult, SnapshotResult, TabCommand, TabsResult, WindowInfo,
};

/// Why something on the desktop did not happen, as a sentence for people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopFault(pub String);

impl DesktopFault {
    pub const LOST: &str = "Dịch vụ điều khiển máy dừng giữa chừng. Thao tác có thể đã được thực hiện. Hãy kiểm tra trước khi làm tiếp.";
}

impl From<CallError> for DesktopFault {
    fn from(error: CallError) -> Self {
        eprintln!("windagent-desktop: {error}");
        Self(
            match error {
                CallError::Unavailable(_) => {
                    "Dịch vụ điều khiển máy chưa chạy được; chưa có thao tác nào được thực hiện."
                }
                CallError::Lost(_) => Self::LOST,
                CallError::Broken(_) => "Không nói chuyện được với dịch vụ điều khiển máy.",
            }
            .to_string(),
        )
    }
}

service! {
    /// The browser. A dropped call is a cancelled step; research tabs carry a
    /// number the host chose.
    pub trait BrowserWire, client BrowserClient, handler BrowserHandler {
        calls {
            fn status(&self) -> Result<BrowserStatusResult, BrowserError>;
            fn open_profile(&self) -> Result<(), BrowserError>;
            fn takeover(&self, run_id: String) -> Result<(), BrowserError>;
            fn resume(&self, run_id: String) -> Result<(), BrowserError>;
            fn stop(&self, run_id: String) -> Result<(), BrowserError>;
            fn discard_session(&self, session_id: SessionId) -> Result<(), BrowserError>;
            fn stop_session(&self, session_id: SessionId) -> Result<(), BrowserError>;
            fn set_waiting_owner(&self, session_id: SessionId, waiting: bool)
                -> Result<(), BrowserError>;
            fn wait_if_paused(&self, session_id: SessionId)
                -> Result<RunWaitOutcome, BrowserError>;
            fn current_run_info(&self, session_id: SessionId)
                -> Result<Option<BrowserRunInfo>, BrowserError>;
            fn next_step(&self, session_id: SessionId) -> Result<(String, u64), BrowserError>;
            fn open_url(&self, session_id: SessionId, url: String)
                -> Result<ActionPageResult, BrowserError>;
            fn snapshot(&self, session_id: SessionId, max_chars: Option<usize>)
                -> Result<SnapshotResult, BrowserError>;
            fn extract_search_results(&self, session_id: SessionId, max_results: usize)
                -> Result<Vec<BrowserSearchItem>, BrowserError>;
            fn classify_ref(&self, session_id: SessionId, element_ref: String)
                -> Result<(i64, BrowserTargetFacts), BrowserError>;
            fn classify_active(&self, session_id: SessionId)
                -> Result<BrowserTargetFacts, BrowserError>;
            fn click(&self, session_id: SessionId, element_ref: String)
                -> Result<ActionPageResult, BrowserError>;
            fn type_text(
                &self,
                session_id: SessionId,
                element_ref: String,
                text: String,
                submit: bool,
            ) -> Result<ActionPageResult, BrowserError>;
            fn press_key(&self, session_id: SessionId, key: String)
                -> Result<ActionPageResult, BrowserError>;
            fn select(&self, session_id: SessionId, element_ref: String, value: String)
                -> Result<ActionPageResult, BrowserError>;
            fn scroll(&self, session_id: SessionId, up: bool, amount: u64)
                -> Result<ActionPageResult, BrowserError>;
            fn back(&self, session_id: SessionId) -> Result<ActionPageResult, BrowserError>;
            fn screenshot(&self, session_id: SessionId)
                -> Result<ScreenshotResult, BrowserError>;
            fn tabs(&self, session_id: SessionId, command: TabCommand)
                -> Result<TabsResult, BrowserError>;
            fn complete_approved_download(
                &self,
                session_id: SessionId,
                downloads_dir: PathBuf,
                retrigger: DownloadRetrigger,
            ) -> Result<CompletedDownload, BrowserError>;
            fn research_open(&self, tab: u64) -> Result<(), BrowserError>;
            fn research_navigate(&self, tab: u64, url: String) -> Result<(), BrowserError>;
            fn research_search_results(&self, tab: u64) -> Result<Value, BrowserError>;
            fn research_page_content(&self, tab: u64) -> Result<Value, BrowserError>;
            fn research_close(&self, tab: u64) -> Result<(), BrowserError>;
            fn shutdown(&self) -> Result<(), BrowserError>;
        }
        posts {
            /// The tab is no longer wanted and nobody waits for it to close.
            fn research_drop(&self, tab: u64);
        }
    }
}

service! {
    /// The desktop of the machine, see [`crate::DesktopControl`]. Opening an
    /// app is not here: the host does that itself, so that what it opens does
    /// not end with the service.
    pub trait ControlWire, client ControlClient, handler ControlHandler {
        calls {
            fn capture(&self, target: CaptureTarget, max_width: u32)
                -> Result<CapturedFrame, DesktopFault>;
            fn cursor(&self) -> Result<Option<(i32, i32)>, DesktopFault>;
            fn foreground_window(&self) -> Result<Option<WindowInfo>, DesktopFault>;
            fn windows(&self) -> Result<Vec<WindowInfo>, DesktopFault>;
            fn window(&self, window_id: String) -> Result<WindowInfo, DesktopFault>;
            fn focus_window(&self, window_id: String) -> Result<(), DesktopFault>;
            fn process_path(&self, pid: u32) -> Result<Option<String>, DesktopFault>;
            fn hosted_pid(&self, hwnd: usize) -> Result<Option<u32>, DesktopFault>;
            fn read_ax(&self, window_id: String, max_elements: usize)
                -> Result<AxSnapshot, DesktopFault>;
            fn invoke(&self, snapshot_id: String, index: u32) -> Result<String, DesktopFault>;
            fn set_value(&self, snapshot_id: String, index: u32, text: String)
                -> Result<String, DesktopFault>;
            fn focus_element(&self, snapshot_id: String, index: u32)
                -> Result<String, DesktopFault>;
            fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopFault>;
            fn click(&self, x: i32, y: i32, button: MouseButton, count: u32)
                -> Result<(), DesktopFault>;
            fn drag(&self, from: (i32, i32), to: (i32, i32), button: MouseButton)
                -> Result<(), DesktopFault>;
            fn scroll(&self, x: i32, y: i32, dx: i32, dy: i32) -> Result<(), DesktopFault>;
            fn type_text(&self, text: String) -> Result<(), DesktopFault>;
            fn press(&self, chord: String) -> Result<(), DesktopFault>;
            fn key_down(&self, key: String) -> Result<(), DesktopFault>;
            fn key_up(&self, key: String) -> Result<(), DesktopFault>;
            fn mouse_down(&self, button: MouseButton) -> Result<(), DesktopFault>;
            fn mouse_up(&self, button: MouseButton) -> Result<(), DesktopFault>;
        }
        streams {
            /// What the person does. The first item, `None`, says that the
            /// keyboard and the mouse are watched; dropping the stream stops it.
            fn input(&self) -> Result<Option<InputEvent>, DesktopFault>;
        }
    }
}

service! {
    /// What the host does for the desktop service.
    pub trait DesktopHost, client DesktopHostClient, handler DesktopHostHandler {
        calls {
            /// Asks the guard of a research tab about one document request.
            fn research_allows(&self, tab: u64, url: String) -> Result<bool, DesktopFault>;
            fn frame_put(&self, frame: Bytes) -> Result<Option<ContentRef>, DesktopFault>;
        }
        posts {
            fn frame_remove(&self, content: ContentRef);
            fn browser_update(&self, update: BrowserUpdate);
        }
    }
}
