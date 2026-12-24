//! Điều khiển phiên trình duyệt và ánh xạ lỗi sang `ErrorCode`.

use windagent_browser::{BrowserError, BrowserManager};
use windagent_protocol::v3::ErrorCode;

fn map_browser_error(error: BrowserError) -> ErrorCode {
    use windagent_browser::BrowserError;
    match error {
        BrowserError::EdgeNotInstalled
        | BrowserError::RunNotFound(_)
        | BrowserError::RunStopped(_) => ErrorCode::NotFound,
        BrowserError::ProfileBusy(path) => ErrorCode::FileLocked { path },
        BrowserError::InvalidUrl(_)
        | BrowserError::InvalidTab(_)
        | BrowserError::StaleRef { .. }
        | BrowserError::UnknownRef { .. }
        | BrowserError::NoSnapshot => ErrorCode::InvalidParams,
        BrowserError::Timeout(_) => ErrorCode::Timeout,
        BrowserError::Cancelled => ErrorCode::Cancelled,
        BrowserError::DownloadDenied { .. } => ErrorCode::PolicyDenied,
        BrowserError::Cdp(_) | BrowserError::Platform(_) | BrowserError::Io(_) => {
            ErrorCode::Internal
        }
    }
}

pub(crate) async fn open_profile(browser: &BrowserManager) -> Result<(), ErrorCode> {
    browser.open_profile().await.map_err(map_browser_error)
}

pub(crate) async fn takeover(browser: &BrowserManager, run_id: &str) -> Result<(), ErrorCode> {
    browser.takeover(run_id).await.map_err(map_browser_error)
}

pub(crate) async fn resume(browser: &BrowserManager, run_id: &str) -> Result<(), ErrorCode> {
    browser.resume(run_id).await.map_err(map_browser_error)
}

pub(crate) async fn stop(browser: &BrowserManager, run_id: &str) -> Result<(), ErrorCode> {
    browser.stop(run_id).await.map_err(map_browser_error)
}
