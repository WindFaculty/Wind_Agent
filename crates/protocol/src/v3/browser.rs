//! Browser runs over the installed Edge profile (ADR-G4-005).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use windagent_desktop_api::{
    BrowserRunInfo, BrowserRunState, BrowserStatusResult, BrowserUpdate,
};

pub const BROWSER_STATUS: &str = "browser/status";
pub const BROWSER_OPEN_PROFILE: &str = "browser/open_profile";
pub const BROWSER_TAKEOVER: &str = "browser/takeover";
pub const BROWSER_RESUME: &str = "browser/resume";
pub const BROWSER_STOP: &str = "browser/stop";
pub const BROWSER_UPDATE: &str = "browser/update";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserOpenProfileParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserOpenProfileResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserRunParams {
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserRunResult {}
