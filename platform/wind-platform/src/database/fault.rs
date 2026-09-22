//! Deterministic crash injection points (G02-13).
//!
//! Crash tests spawn helper processes with `WIND_FAULT_POINT=<name>`; the
//! runtime aborts exactly at the named boundary. Injection is inert unless the
//! environment variable is set, so production paths carry no behaviour change.

/// Named transaction/artifact crash boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    /// Before `BEGIN IMMEDIATE` (A1).
    BeforeBegin,
    /// After the authoritative mutation, before the durable event append (A2).
    AfterMutation,
    /// After the durable event append, before `COMMIT` (A3).
    AfterEvent,
    /// Immediately after `COMMIT`, before the command response (A4).
    AfterCommit,
    /// Artifact: after the temp file was created.
    AfterArtifactTemp,
    /// Artifact: after bytes were written and flushed, before the rename.
    AfterArtifactWrite,
    /// Artifact: after the rename, before metadata commit.
    AfterArtifactRename,
    /// G03 crash A: model request persisted, before provider dispatch.
    AfterModelRequest,
    /// G03 crash B: first visible model token observed, stream still active.
    AfterFirstModelToken,
    /// G03 crash C: provider completed, before the final result commit.
    AfterProviderCompleted,
    /// Tool side effect returned, before the durable result receipt.
    AfterToolEffect,
    /// P01: control execution accepted in memory, before the acceptance
    /// transaction commits (no queue row exists yet).
    BeforeAcceptCommit,
    /// P01: acceptance transaction committed, before the client ACK.
    AfterAcceptCommit,
    /// P01: coding turn finished (verifier ran), before the execution's
    /// terminal delivery commits.
    AfterVerifyBeforeTerminal,
}

impl FaultPoint {
    pub const fn name(self) -> &'static str {
        match self {
            FaultPoint::BeforeBegin => "before_begin",
            FaultPoint::AfterMutation => "after_mutation",
            FaultPoint::AfterEvent => "after_event",
            FaultPoint::AfterCommit => "after_commit",
            FaultPoint::AfterArtifactTemp => "after_artifact_temp",
            FaultPoint::AfterArtifactWrite => "after_artifact_write",
            FaultPoint::AfterArtifactRename => "after_artifact_rename",
            FaultPoint::AfterModelRequest => "after_model_request",
            FaultPoint::AfterFirstModelToken => "after_first_model_token",
            FaultPoint::AfterProviderCompleted => "after_provider_completed",
            FaultPoint::AfterToolEffect => "after_tool_effect",
            FaultPoint::BeforeAcceptCommit => "before_accept_commit",
            FaultPoint::AfterAcceptCommit => "after_accept_commit",
            FaultPoint::AfterVerifyBeforeTerminal => "after_verify_before_terminal",
        }
    }
}

/// The environment variable read by helper processes.
pub const FAULT_ENV: &str = "WIND_FAULT_POINT";

/// Return the configured fault point, if any.
pub fn configured_fault_point() -> Option<String> {
    std::env::var(FAULT_ENV).ok().filter(|v| !v.is_empty())
}

/// Abort the process when the configured fault point matches.
///
/// This is deliberately `abort` (no unwinding, no cleanup) so crash tests
/// exercise the same recovery path as a killed process.
pub fn crash_if(point: FaultPoint) {
    if configured_fault_point().as_deref() == Some(point.name()) {
        eprintln!("wind fault injection: aborting at {}", point.name());
        std::process::abort();
    }
}
