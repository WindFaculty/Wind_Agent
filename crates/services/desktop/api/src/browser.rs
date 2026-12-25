use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ContentRef, Event, SessionId, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BrowserRunState {
    Running,
    WaitingOwner,
    Paused,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserRunInfo {
    pub run_id: String,
    pub session_id: SessionId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub url: Option<String>,
    pub state: BrowserRunState,
}

/// One streamed browser frame for a session; `frame` is a CAS blob id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserUpdate {
    pub session_id: SessionId,
    pub run_id: String,
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub frame: Option<ContentRef>,
    pub state: BrowserRunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserStatusResult {
    pub installed: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub edge_path: Option<String>,
    pub profile_exists: bool,
    pub running: bool,
    pub runs: Vec<BrowserRunInfo>,
}

impl Event for BrowserUpdate {}

/// What the page says about the control an action aims at.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BrowserTargetFacts {
    pub origin: String,
    pub tag: String,
    pub role: String,
    pub text: String,
    pub is_password_or_otp: bool,
    pub form_has_password: bool,
    pub is_submit_control: bool,
    /// The page and where its link or form leads.
    pub urls: Vec<String>,
    pub is_button_or_link: bool,
    pub form_submit_text: String,
}
