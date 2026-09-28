//! Typed capability vocabulary (Plan_v1 §PHASE 03.1).
//!
//! The agent requests an abstract capability — `file.read`, `process.run_typed`,
//! `network.provider_request`, ... — never a Win32 call, a raw file handle or an
//! unconstrained subprocess. The broker translates the capability into a
//! concrete effect only after the policy engine has decided.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::broker::decision::CapabilityDecision;
use crate::broker::error::BrokerError;
use crate::broker::sha256_hex;

/// The complete capability surface the agent may name. The wire name is the
/// dotted form (`file.read`) because that is what the agent and the audit log
/// speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "file.read")]
    FileRead,
    #[serde(rename = "file.write")]
    FileWrite,
    #[serde(rename = "process.run_typed")]
    ProcessRunTyped,
    #[serde(rename = "network.provider_request")]
    NetworkProviderRequest,
    #[serde(rename = "browser.action")]
    BrowserAction,
    #[serde(rename = "desktop.action")]
    DesktopAction,
    #[serde(rename = "screen.capture")]
    ScreenCapture,
    #[serde(rename = "audio.capture")]
    AudioCapture,
    #[serde(rename = "remote.publish")]
    RemotePublish,
}

impl Capability {
    pub const ALL: [Capability; 9] = [
        Capability::FileRead,
        Capability::FileWrite,
        Capability::ProcessRunTyped,
        Capability::NetworkProviderRequest,
        Capability::BrowserAction,
        Capability::DesktopAction,
        Capability::ScreenCapture,
        Capability::AudioCapture,
        Capability::RemotePublish,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Capability::FileRead => "file.read",
            Capability::FileWrite => "file.write",
            Capability::ProcessRunTyped => "process.run_typed",
            Capability::NetworkProviderRequest => "network.provider_request",
            Capability::BrowserAction => "browser.action",
            Capability::DesktopAction => "desktop.action",
            Capability::ScreenCapture => "screen.capture",
            Capability::AudioCapture => "audio.capture",
            Capability::RemotePublish => "remote.publish",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cap| cap.as_str() == value)
    }
}

/// Desktop control, screen capture and microphone capture all read or move the
/// user's machine, so all three are approval-gated by the same rule: an explicit,
/// scope-checked user approval token, never an inference. `approval_token` is
/// the token as supplied by the caller; `verified` is whether the broker's
/// approval store accepted it for this exact request.
///
/// Split out of `broker/mod.rs` so three security-sensitive arms do not bloat
/// that file past the file-size ceiling, and so the rule exists once.
pub(crate) fn approval_gated_decision(
    capability: Capability,
    approval_token: Option<&str>,
    verified: bool,
    resource: &str,
) -> CapabilityDecision {
    let (allow, deny, ask, noun) = match capability {
        Capability::DesktopAction => (
            "allow.desktop.approved",
            "deny.desktop.unverified_approval",
            "ask.desktop.action",
            "desktop action",
        ),
        Capability::ScreenCapture => (
            "allow.capture.approved",
            "deny.capture.unverified_approval",
            "ask.screen.capture",
            "screen capture",
        ),
        _ => (
            "allow.capture.approved",
            "deny.capture.unverified_approval",
            "ask.audio.capture",
            "audio capture",
        ),
    };
    let why = format!("{noun} requires explicit user approval");
    let resource = resource.to_string();
    match (approval_token, verified) {
        (Some(token), true) => CapabilityDecision::allow(
            capability,
            resource,
            allow,
            format!("{noun} approved with verified token {token}"),
            RiskLevel::High,
        ),
        (Some(token), false) => CapabilityDecision::deny(
            capability,
            resource.clone(),
            deny,
            format!(
                "approval token '{token}' is unverified, expired, or not granted for {resource}"
            ),
            RiskLevel::High,
        ),
        (None, _) => CapabilityDecision::require_approval(
            capability,
            resource,
            ask,
            &why,
            RiskLevel::High,
            ApprovalRequirement::User,
        ),
    }
}

/// How dangerous the effect is; surfaced on every decision and audit record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl RiskLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            RiskLevel::Low => "LOW",
            RiskLevel::Medium => "MEDIUM",
            RiskLevel::High => "HIGH",
            RiskLevel::Critical => "CRITICAL",
        }
    }
}

/// What an approval must satisfy before a `REQUIRE_APPROVAL` effect may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ApprovalRequirement {
    None,
    User,
    Administrator,
}

/// One typed capability invocation. `request_digest` binds the exact request so
/// an approval can never be replayed for different arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityRequest {
    pub actor: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    pub capability: Capability,
    /// Canonical resource the capability acts on: a path, a typed tool id or a
    /// provider domain.
    pub resource: String,
    /// Capability-specific arguments (e.g. `{"args": [...], "cwd": "..."}`).
    #[serde(default)]
    pub arguments: Value,
    /// SHA-256 binding the `actor`, session, task, capability, canonical
    /// `resource`, canonical `arguments` and (when present) the payload.
    pub request_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload_digest: Option<String>,
}

impl CapabilityRequest {
    /// Build a request and bind its canonical digest. Arguments are serialized
    /// with sorted keys, so equal requests always hash equal.
    pub fn new(
        actor: impl Into<String>,
        capability: Capability,
        resource: impl Into<String>,
        arguments: Value,
    ) -> Self {
        let actor = actor.into();
        let resource = resource.into();
        let request_digest =
            Self::digest(&actor, None, None, capability, &resource, &arguments, None);
        Self {
            actor,
            session: None,
            task: None,
            capability,
            resource,
            arguments,
            request_digest,
            payload_digest: None,
        }
    }

    /// Bind a payload (the exact bytes of a `file.write`) into the digest. A
    /// request that carries a payload must be built with this method; the broker
    /// re-derives the digest from the bytes it is asked to write.
    pub fn with_payload(mut self, payload: &[u8]) -> Self {
        self.payload_digest = Some(sha256_hex(payload));
        self.rebind_digest();
        self
    }

    pub fn with_session(mut self, session: impl Into<String>) -> Self {
        self.session = Some(session.into());
        self.rebind_digest();
        self
    }

    pub fn with_task(mut self, task: impl Into<String>) -> Self {
        self.task = Some(task.into());
        self.rebind_digest();
        self
    }

    /// Recompute the canonical digest and compare it with the carried one. A
    /// deserialized or mutated request that no longer matches its digest is
    /// rejected before any policy evaluation or effect.
    pub fn validate_digest(&self, payload: Option<&[u8]>) -> Result<(), BrokerError> {
        if let Some(payload) = payload {
            if self.payload_digest.as_deref() != Some(sha256_hex(payload).as_str()) {
                return Err(BrokerError::Effect(
                    "request payload does not match its digest".to_string(),
                ));
            }
        }
        let expected = Self::digest(
            &self.actor,
            self.session.as_deref(),
            self.task.as_deref(),
            self.capability,
            &self.resource,
            &self.arguments,
            self.payload_digest.as_deref(),
        );
        if self.request_digest == expected {
            Ok(())
        } else {
            Err(BrokerError::Effect(
                "invalid or tampered request digest".to_string(),
            ))
        }
    }

    fn rebind_digest(&mut self) {
        self.request_digest = Self::digest(
            &self.actor,
            self.session.as_deref(),
            self.task.as_deref(),
            self.capability,
            &self.resource,
            &self.arguments,
            self.payload_digest.as_deref(),
        );
    }

    /// `sha256(actor || 0x00 || session || 0x00 || task || 0x00 || capability
    /// || 0x00 || resource || 0x00 || canonical_arguments || 0x00 || payload_hash)`.
    fn digest(
        actor: &str,
        session: Option<&str>,
        task: Option<&str>,
        capability: Capability,
        resource: &str,
        arguments: &Value,
        payload_digest: Option<&str>,
    ) -> String {
        let canonical = serde_json::to_string(arguments).unwrap_or_default();
        sha256_hex(
            format!(
                "{actor}\u{0}{}\u{0}{}\u{0}{}\u{0}{resource}\u{0}{canonical}\u{0}{}",
                session.unwrap_or_default(),
                task.unwrap_or_default(),
                capability.as_str(),
                payload_digest.unwrap_or_default(),
            )
            .as_bytes(),
        )
    }
}
