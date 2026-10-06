//! P3.4 — identity the *caller* states about one logical model request.
//!
//! The router can already see what it called (provider, model, instance, and the
//! revision a provider reported) and how the call went (latency, outcome,
//! usage). What it cannot see is **who** called: the agent build, the tool
//! contract and the task classification live in the layer that issued the
//! request, and there is no honest way to reconstruct them here. A guessed agent
//! version is worse than an absent one, because an inferred value reads exactly
//! like a reported one — `SampleIdentity` splits populations on that field
//! (`routing/model_profile/identity.rs`), so a fabricated component would create
//! a record that looks populated and describes traffic nobody ran.
//!
//! So this type is the only door identity enters through, and it is carried
//! **beside** the canonical [`super::request::ModelRequest`] rather than inside
//! it. `ModelRequest` is the frozen provider-facing protocol: `src/schema.rs`
//! generates `schemas/model-protocol.schema.json` and `tests/model_schema_drift.rs`
//! fails when the two disagree. Adding an optional field there would renegotiate
//! that wire contract for a diagnostic, so provenance travels as a separate
//! argument to
//! [`crate::application::ModelGatewayService::stream_with_provenance`] and
//! nothing about the request's serialized shape changes.
//!
//! # What a caller may state, and what it may not
//!
//! Every field is an explicit claim by the caller, optional, and never derived
//! from another field, from the model id, or from a previous call. Provenance
//! carries **names, not payloads**: no prompt text, no message content, no
//! reasoning, no tool arguments. A raw-fact store that also held the prompt would
//! be a different (and worse) artifact; this one only answers "who issued this".
//!
//! Components the router owns are deliberately absent. `provider`, `model_id`,
//! `instance_id` and the provider-reported `model_revision` are facts of the
//! route, and a caller that could state them would be able to attribute a call to
//! a model that never served it.

use serde::{Deserialize, Serialize};

/// Identity a caller states about the work behind one logical model request.
///
/// Every field defaults to absent, so a request that carries provenance with
/// nothing set in it is the same request as one that carries none at all. A
/// blank or whitespace-only value is not an identity and is recorded as absent
/// rather than stored as an empty string that later renders as "agent version
/// `""`" — see [`CallerProvenance::normalized`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallerProvenance {
    /// Build of the agent that issued the request, e.g. `wind-agent/0.1.0`.
    #[serde(default)]
    pub agent_version: Option<String>,
    /// Tool contract in force when the request was issued, e.g. `tools/3`.
    #[serde(default)]
    pub tool_schema_version: Option<String>,
    /// Classification of the work, e.g. `coding`.
    #[serde(default)]
    pub task_class: Option<String>,
    /// Workflow the request belongs to, e.g. `coding_loop`.
    #[serde(default)]
    pub workflow: Option<String>,
    /// Version of the prompt/contract the request was assembled from.
    #[serde(default)]
    pub prompt_version: Option<String>,
}

impl CallerProvenance {
    /// Provenance that states nothing. Identical to leaving provenance off the
    /// call entirely.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_agent_version(mut self, value: impl Into<String>) -> Self {
        self.agent_version = stated(value);
        self
    }

    pub fn with_tool_schema_version(mut self, value: impl Into<String>) -> Self {
        self.tool_schema_version = stated(value);
        self
    }

    pub fn with_task_class(mut self, value: impl Into<String>) -> Self {
        self.task_class = stated(value);
        self
    }

    pub fn with_workflow(mut self, value: impl Into<String>) -> Self {
        self.workflow = stated(value);
        self
    }

    pub fn with_prompt_version(mut self, value: impl Into<String>) -> Self {
        self.prompt_version = stated(value);
        self
    }

    /// The same provenance with every blank claim dropped.
    ///
    /// Applied where provenance is stamped onto a raw attempt, so a caller that
    /// built the struct by hand with `Some(String::new())` cannot smuggle an
    /// empty identity past the builder methods. Dropping is the fail-closed
    /// direction: an absent claim reads as absent, while a stored empty string
    /// would read as a version that exists and is blank.
    pub fn normalized(mut self) -> Self {
        self.agent_version = keep(self.agent_version);
        self.tool_schema_version = keep(self.tool_schema_version);
        self.task_class = keep(self.task_class);
        self.workflow = keep(self.workflow);
        self.prompt_version = keep(self.prompt_version);
        self
    }

    /// Whether the caller stated nothing at all, so the whole struct is
    /// equivalent to omitting it.
    pub fn is_empty(&self) -> bool {
        self.agent_version.is_none()
            && self.tool_schema_version.is_none()
            && self.task_class.is_none()
            && self.workflow.is_none()
            && self.prompt_version.is_none()
    }
}

/// Accept a builder argument only when it actually names something.
fn stated(value: impl Into<String>) -> Option<String> {
    let value = value.into();
    keep(Some(value))
}

/// Drop a value that names nothing, without touching one that does.
fn keep(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_claim_is_never_stored_as_an_identity() {
        let blank = CallerProvenance::new()
            .with_agent_version("   ")
            .with_tool_schema_version("")
            .with_task_class("\t")
            .with_workflow(" coding_loop ")
            .with_prompt_version("prompt/9");

        assert_eq!(blank.agent_version, None);
        assert_eq!(blank.tool_schema_version, None);
        assert_eq!(blank.task_class, None);
        assert_eq!(
            blank.workflow.as_deref(),
            Some(" coding_loop "),
            "a stated value is kept verbatim; trimming it would rewrite the caller's claim"
        );
        assert_eq!(blank.prompt_version.as_deref(), Some("prompt/9"));
        assert!(
            !blank.is_empty(),
            "one real claim keeps the provenance meaningful"
        );
    }

    #[test]
    fn normalization_drops_blank_fields_built_by_hand() {
        let hand_built = CallerProvenance {
            agent_version: Some(String::new()),
            tool_schema_version: None,
            task_class: Some("  ".to_string()),
            workflow: Some("coding_loop".to_string()),
            prompt_version: None,
        };

        let normalized = hand_built.normalized();
        assert_eq!(normalized.agent_version, None);
        assert_eq!(normalized.task_class, None);
        assert_eq!(normalized.workflow.as_deref(), Some("coding_loop"));
        assert!(
            !normalized.is_empty(),
            "the one real claim survives, so this is not silently discarded"
        );

        // Everything blank collapses onto the same reading as no provenance.
        assert!(CallerProvenance::default()
            .with_agent_version("")
            .normalized()
            .is_empty());
    }

    #[test]
    fn every_field_is_optional_so_an_omitted_one_parses_as_absent() {
        let parsed: CallerProvenance =
            serde_json::from_str(r#"{"agent_version":"wind-agent/0.1.0"}"#).expect("parses");
        assert_eq!(parsed.agent_version.as_deref(), Some("wind-agent/0.1.0"));
        assert_eq!(parsed.tool_schema_version, None);
        assert_eq!(parsed.task_class, None);
        assert_eq!(parsed.workflow, None);
        assert_eq!(parsed.prompt_version, None);

        assert_eq!(
            serde_json::from_str::<CallerProvenance>("{}").expect("empty object"),
            CallerProvenance::default()
        );
    }

    #[test]
    fn an_unknown_field_is_rejected_rather_than_silently_dropped() {
        // A typo in a caller's key would otherwise become a silently absent
        // identity, which reads exactly like a caller that said nothing.
        assert!(serde_json::from_str::<CallerProvenance>(r#"{"agentversion":"x"}"#).is_err());
    }
}
