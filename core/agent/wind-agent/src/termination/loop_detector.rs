//! P15.2 loop detection.
//!
//! The detector watches the *identity* of model steps, not their count:
//!
//! ```text
//! A -> A -> A            repeated identical tool step
//! A -> B -> A -> B       alternating cycle (for example read -> failing test)
//! ```
//!
//! Step identity comes from canonical tool-call fingerprints, so a productive
//! `edit -> test -> edit -> test` cycle with different edits is never a loop.
//! Empty, reasoning-only and truncated responses are not observed as cycles:
//! the bounded unusable-output recovery in the execution loop owns those.

use crate::execution::duplicate_calls::ToolCallFingerprint;
use std::collections::VecDeque;

/// One model step, reduced to what decides a loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepSignature {
    /// The response proposed tool calls (canonical fingerprints, in order).
    ToolCalls(Vec<ToolCallFingerprint>),
    /// The response carried final text; the turn leaves the tool loop.
    FinalText,
    /// The response carried no usable output (empty/reasoning-only/truncated).
    Unusable,
}

/// The repeating shape that was detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopPattern {
    RepeatedStep,
    AlternatingCycle,
}

impl LoopPattern {
    pub fn as_str(&self) -> &'static str {
        match self {
            LoopPattern::RepeatedStep => "repeated step",
            LoopPattern::AlternatingCycle => "alternating cycle",
        }
    }
}

/// A detected loop plus the evidence to show the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopSignal {
    pub pattern: LoopPattern,
    pub detail: String,
}

impl LoopSignal {
    /// Failed-turn reason. Deterministic and specific so operators can tell a
    /// loop apart from a budget exhaustion.
    pub fn reason(&self) -> String {
        format!("loop detected ({}): {}", self.pattern.as_str(), self.detail)
    }
}

/// Sliding-window detector over model steps.
#[derive(Debug)]
pub struct LoopDetector {
    capacity: usize,
    repeat_threshold: usize,
    steps: VecDeque<StepSignature>,
}

impl LoopDetector {
    pub fn new(capacity: usize, repeat_threshold: usize) -> Self {
        Self {
            capacity: capacity.max(4),
            repeat_threshold: repeat_threshold.max(2),
            steps: VecDeque::new(),
        }
    }

    pub fn observe_step(&mut self, signature: StepSignature) -> Option<LoopSignal> {
        self.steps.push_back(signature);
        while self.steps.len() > self.capacity {
            self.steps.pop_front();
        }
        self.detect()
    }

    fn detect(&self) -> Option<LoopSignal> {
        if let Some(signal) = self.detect_repeated_step() {
            return Some(signal);
        }
        self.detect_alternating_cycle()
    }

    fn detect_repeated_step(&self) -> Option<LoopSignal> {
        let last = self.steps.back()?;
        let StepSignature::ToolCalls(fingerprints) = last else {
            return None;
        };
        let repeats = self
            .steps
            .iter()
            .rev()
            .take_while(|signature| *signature == last)
            .count();
        if repeats < self.repeat_threshold {
            return None;
        }
        Some(LoopSignal {
            pattern: LoopPattern::RepeatedStep,
            detail: format!(
                "the same tool step repeated {repeats} times: {}",
                describe_calls(fingerprints)
            ),
        })
    }

    fn detect_alternating_cycle(&self) -> Option<LoopSignal> {
        if self.steps.len() < 4 {
            return None;
        }
        let window: Vec<&StepSignature> = self.steps.iter().rev().take(4).collect();
        // `window[0]` is the newest step; a cycle is A -> B -> A -> B, so the
        // oldest pair (A, B) repeats in the last two steps.
        let (newest, previous, older, oldest) = (window[0], window[1], window[2], window[3]);
        let StepSignature::ToolCalls(first) = oldest else {
            return None;
        };
        let StepSignature::ToolCalls(second) = older else {
            return None;
        };
        if previous != oldest || newest != older || oldest == older {
            return None;
        }
        Some(LoopSignal {
            pattern: LoopPattern::AlternatingCycle,
            detail: format!(
                "the cycle {} -> {} repeated",
                describe_calls(first),
                describe_calls(second)
            ),
        })
    }
}

fn describe_calls(fingerprints: &[ToolCallFingerprint]) -> String {
    let mut parts = Vec::new();
    for fingerprint in fingerprints.iter().take(3) {
        let arguments = fingerprint.canonical_arguments();
        let arguments = if arguments.len() > 60 {
            format!("{}...", &arguments[..60])
        } else {
            arguments.to_string()
        };
        parts.push(format!("{}({arguments})", fingerprint.tool_name()));
    }
    if fingerprints.len() > 3 {
        parts.push(format!("+{} more", fingerprints.len() - 3));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(path: &str) -> StepSignature {
        StepSignature::ToolCalls(vec![ToolCallFingerprint::new(
            "read_file",
            &json!({"path": path}),
        )])
    }

    fn exec(command: &str) -> StepSignature {
        StepSignature::ToolCalls(vec![ToolCallFingerprint::new(
            "exec",
            &json!({"executable": command}),
        )])
    }

    #[test]
    fn repeated_identical_step_signals_at_threshold() {
        let mut detector = LoopDetector::new(8, 3);
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(read("a.rs")).is_none());
        let signal = detector
            .observe_step(read("a.rs"))
            .expect("third repeat is a loop");
        assert_eq!(signal.pattern, LoopPattern::RepeatedStep);
        assert!(signal.reason().contains("read_file"));
    }

    #[test]
    fn different_steps_are_not_a_loop() {
        let mut detector = LoopDetector::new(8, 3);
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(read("b.rs")).is_none());
        assert!(detector.observe_step(read("c.rs")).is_none());
        assert!(detector.observe_step(exec("cargo test")).is_none());
    }

    #[test]
    fn alternating_cycle_signals_on_the_fourth_step() {
        let mut detector = LoopDetector::new(8, 3);
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(exec("cargo test")).is_none());
        assert!(detector.observe_step(read("a.rs")).is_none());
        let signal = detector
            .observe_step(exec("cargo test"))
            .expect("A -> B -> A -> B is a cycle");
        assert_eq!(signal.pattern, LoopPattern::AlternatingCycle);
    }

    #[test]
    fn final_text_and_unusable_break_runs() {
        let mut detector = LoopDetector::new(8, 3);
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(StepSignature::FinalText).is_none());
        assert!(detector.observe_step(read("a.rs")).is_none());
        assert!(detector.observe_step(read("a.rs")).is_none());
    }
}
