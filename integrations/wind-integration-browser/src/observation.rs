//! Browser observations: page text is untrusted; secrets never leave the host.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use wind_kernel::Timestamp;

use crate::security::Trust;

/// A page observation with revision markers and a frame-scoped selector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub url: String,
    pub title: String,
    pub document_revision: u64,
    pub layout_revision: u64,
    pub frame_id: String,
    pub dom_snapshot: Value,
    /// Page text with secrets redacted. Always untrusted.
    pub text: String,
    pub screenshot_ref: String,
    pub trust: Trust,
    /// `true` when the page text contains instruction-like content.
    pub contains_untrusted_instructions: bool,
    pub observed_at: Timestamp,
}

impl Observation {
    /// Neutral payload handed to a model: no secrets, trust explicitly marked.
    pub fn to_payload(&self) -> Value {
        json!({
            "url": self.url,
            "title": self.title,
            "document_revision": self.document_revision,
            "layout_revision": self.layout_revision,
            "frame_id": self.frame_id,
            "text": self.text,
            "screenshot_ref": self.screenshot_ref,
            "trust": self.trust,
            "contains_untrusted_instructions": self.contains_untrusted_instructions,
        })
    }

    pub fn scope(&self) -> SelectorScope {
        SelectorScope {
            frame_id: self.frame_id.clone(),
            document_revision: self.document_revision,
        }
    }
}

/// Identity a selector must still match before an interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorScope {
    pub frame_id: String,
    pub document_revision: u64,
}

impl SelectorScope {
    pub fn matches(&self, observation: &Observation) -> bool {
        self.frame_id == observation.frame_id
            && self.document_revision == observation.document_revision
    }
}
