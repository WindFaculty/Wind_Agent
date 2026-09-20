//! Deterministic Blender double for CI and the system gate.
//!
//! [`FixtureBlender`] implements the same shape as [`crate::scripting::BlenderScriptRunner`]
//! but returns scripted outcomes instead of launching a process. It records
//! every invocation so a test can assert exactly which scripts ran, and it can
//! simulate timeout and cancellation. Nothing here touches the filesystem or
//! spawns a process.

use std::cell::RefCell;
use std::collections::VecDeque;

use crate::error::BlenderError;
use crate::scripting::{BpyScript, ScriptOutcome};

/// One scripted response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureScript {
    /// Return this successful outcome.
    Outcome(ScriptOutcome),
    /// Fail with this typed error.
    Error(BlenderError),
}

impl FixtureScript {
    /// A successful outcome carrying one JSON result payload.
    pub fn ok(result: serde_json::Value) -> Self {
        FixtureScript::Outcome(ScriptOutcome {
            stdout: vec![format!(
                "{}{}",
                crate::scripting::RESULT_MARKER,
                result
            )],
            stderr: Vec::new(),
            result: Some(result),
            elapsed_ms: 1,
        })
    }
}

#[derive(Debug, Default)]
struct ScriptState {
    queue: VecDeque<FixtureScript>,
    calls: Vec<String>,
    cancelled: bool,
}

/// A scripted Blender runner.
#[derive(Debug, Default)]
pub struct FixtureBlender {
    state: RefCell<ScriptState>,
}

impl FixtureBlender {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one response.
    pub fn push(&self, script: FixtureScript) {
        self.state.borrow_mut().queue.push_back(script);
    }

    /// Queue a successful JSON result.
    pub fn push_ok(&self, result: serde_json::Value) {
        self.push(FixtureScript::ok(result));
    }

    /// Queue a typed failure.
    pub fn push_error(&self, error: BlenderError) {
        self.push(FixtureScript::Error(error));
    }

    /// How many scripts were run.
    pub fn calls(&self) -> usize {
        self.state.borrow().calls.len()
    }

    /// The source of every script that ran, in order.
    pub fn invoked_sources(&self) -> Vec<String> {
        self.state.borrow().calls.clone()
    }

    /// Whether a script whose source contains `needle` ran.
    pub fn ran_script_containing(&self, needle: &str) -> bool {
        self.state
            .borrow()
            .calls
            .iter()
            .any(|source| source.contains(needle))
    }

    /// Simulate a cancellation request.
    pub fn cancel(&self) {
        self.state.borrow_mut().cancelled = true;
    }

    /// Run one script, consuming the next queued response.
    pub fn run(&self, script: &BpyScript) -> Result<ScriptOutcome, BlenderError> {
        let mut state = self.state.borrow_mut();
        state.calls.push(script.source().to_string());
        if state.cancelled {
            return Err(BlenderError::Cancelled);
        }
        match state.queue.pop_front() {
            Some(FixtureScript::Outcome(outcome)) => Ok(outcome),
            Some(FixtureScript::Error(error)) => Err(error),
            None => Err(BlenderError::ProcessFailed {
                code: 1,
                stderr: "fixture has no scripted response".to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_recorded_and_results_returned() {
        let blender = FixtureBlender::new();
        blender.push_ok(serde_json::json!({"objects": []}));
        let script = BpyScript::new("print('hello')");
        let outcome = blender.run(&script).unwrap();
        assert_eq!(outcome.result.unwrap()["objects"], serde_json::json!([]));
        assert!(blender.ran_script_containing("hello"));
        assert_eq!(blender.calls(), 1);
    }

    #[test]
    fn cancellation_is_reported() {
        let blender = FixtureBlender::new();
        blender.cancel();
        let error = blender.run(&BpyScript::new("noop")).unwrap_err();
        assert_eq!(error.code(), "BLENDER_CANCELLED");
    }
}
