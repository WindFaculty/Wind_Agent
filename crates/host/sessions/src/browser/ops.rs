//! Điều khiển phiên trình duyệt và ánh xạ lỗi sang `ErrorCode`.

use windagent_desktop_api::{Browser, BrowserError};
use windagent_types::ErrorCode;

fn map_browser_error(error: BrowserError) -> ErrorCode {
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
        BrowserError::Service(_) => ErrorCode::ServiceUnavailable,
        BrowserError::DownloadDenied { .. } => ErrorCode::PolicyDenied,
        BrowserError::Cdp(_) | BrowserError::Platform(_) | BrowserError::Io(_) => {
            ErrorCode::Internal
        }
    }
}

pub async fn open_profile(browser: &dyn Browser) -> Result<(), ErrorCode> {
    browser.open_profile().await.map_err(map_browser_error)
}

pub async fn takeover(browser: &dyn Browser, run_id: &str) -> Result<(), ErrorCode> {
    browser.takeover(run_id).await.map_err(map_browser_error)
}

pub async fn resume(browser: &dyn Browser, run_id: &str) -> Result<(), ErrorCode> {
    browser.resume(run_id).await.map_err(map_browser_error)
}

pub async fn stop(browser: &dyn Browser, run_id: &str) -> Result<(), ErrorCode> {
    browser.stop(run_id).await.map_err(map_browser_error)
}
