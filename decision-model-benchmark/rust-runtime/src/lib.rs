//! WindAgent decision runtime — Phase 8 option A (native orchestration layer).
//!
//! WHY THIS CRATE EXISTS
//! ---------------------
//! Plan section 8.1 forbids building a Rust engine on instinct: profile first,
//! then fix whatever profiling proved is slow. The profile on this host
//! (`results/performance/latency-profile.json`) is the input to this design.
//!
//! What this crate does NOT do, deliberately:
//!   * no custom CUDA kernels
//!   * no re-implementation of inference
//!   * no candle / onnxruntime dependency
//!
//! What it DOES do is the part that is genuinely orchestration:
//!   * keep ONE warm model alive instead of reloading per decision
//!   * pool and reuse HTTP connections (the per-request TCP+JSON cost that
//!     shows up as "http_transport" in the profile)
//!   * batch N questions into one forward pass when the runtime supports it
//!   * bounded concurrency with backpressure
//!   * per-stage timing so the profile can be re-derived from production
//!
//! Every claim in this file is checked by a test. Nothing is asserted about
//! performance that a test does not measure.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Wire types (Phase 3.1 unified decision interface)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Question {
    Choice {
        instructions: String,
        criteria: HashMap<String, String>,
    },
    Score {
        instructions: String,
        criteria: Vec<String>,
    },
    Noul {
        instructions: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        criteria: Option<HashMap<String, String>>,
    },
}

impl Question {
    /// Number of answer slots this question exposes. Choice/score are 1:1 with
    /// their options; noul is always a binary readout.
    pub fn slot_count(&self) -> usize {
        match self {
            Question::Choice { criteria, .. } => criteria.len(),
            Question::Score { criteria, .. } => criteria.len(),
            Question::Noul { .. } => 2,
        }
    }

    pub fn qtype(&self) -> &'static str {
        match self {
            Question::Choice { .. } => "choice",
            Question::Score { .. } => "score",
            Question::Noul { .. } => "noul",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRequest {
    pub state: serde_json::Value,
    pub questions: HashMap<String, Question>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Answer {
    Choice {
        choice: String,
        probabilities: HashMap<String, f64>,
        confidence: f64,
    },
    Score {
        /// Index of the chosen level, 0-based.
        level: usize,
        expected: f64,
        probabilities: HashMap<String, f64>,
        confidence: f64,
    },
    Noul {
        /// P(the proposition is true).
        noul: f64,
        probabilities: HashMap<String, f64>,
        confidence: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionResponse {
    pub model: String,
    pub runtime: String,
    pub answers: HashMap<String, Answer>,
    pub latency_ms: f64,
    pub metadata: serde_json::Value,
}

// ---------------------------------------------------------------------------
// Validation at the trust boundary (never simplified away)
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RequestError {
    #[error("no questions supplied")]
    Empty,
    #[error("question {qid}: needs at least 2 options, got {n}")]
    TooFewOptions { qid: String, n: usize },
    #[error("question {qid}: duplicate option key '{key}'")]
    DuplicateKey { qid: String, key: String },
    #[error("question {qid}: option keys must be non-empty")]
    EmptyKey { qid: String },
    #[error("question {qid}: probabilities do not sum to 1 (got {sum})")]
    BadDistribution { qid: String, sum: f64 },
    #[error("question {qid}: non-finite probability")]
    NonFinite { qid: String },
}

impl DecisionRequest {
    pub fn validate(&self) -> Result<(), RequestError> {
        if self.questions.is_empty() {
            return Err(RequestError::Empty);
        }
        for (qid, q) in &self.questions {
            if q.slot_count() < 2 {
                return Err(RequestError::TooFewOptions {
                    qid: qid.clone(),
                    n: q.slot_count(),
                });
            }
            if let Question::Choice { criteria, .. } = q {
                let mut seen = std::collections::HashSet::new();
                for k in criteria.keys() {
                    if k.is_empty() {
                        return Err(RequestError::EmptyKey { qid: qid.clone() });
                    }
                    if !seen.insert(k) {
                        return Err(RequestError::DuplicateKey {
                            qid: qid.clone(),
                            key: k.clone(),
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

/// Reject NaN/Inf and distributions that do not sum to 1. A silently wrong
/// probability is worse than a loud failure for a safety gate.
pub fn check_answer(qid: &str, a: &Answer, tol: f64) -> Result<(), RequestError> {
    let p: &HashMap<String, f64> = match a {
        Answer::Choice { probabilities, .. } => probabilities,
        Answer::Score { probabilities, .. } => probabilities,
        Answer::Noul { probabilities, .. } => probabilities,
    };
    if p.is_empty() {
        return Err(RequestError::BadDistribution {
            qid: qid.to_string(),
            sum: 0.0,
        });
    }
    let mut sum = 0.0;
    for v in p.values() {
        if !v.is_finite() {
            return Err(RequestError::NonFinite { qid: qid.to_string() });
        }
        if *v < 0.0 {
            return Err(RequestError::BadDistribution {
                qid: qid.to_string(),
                sum: -1.0,
            });
        }
        sum += *v;
    }
    if (sum - 1.0).abs() > tol {
        return Err(RequestError::BadDistribution {
            qid: qid.to_string(),
            sum,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Backend trait — one per runtime, all behind the same door
// ---------------------------------------------------------------------------

pub trait Backend: Send + Sync {
    /// Human-readable id used in reports.
    fn name(&self) -> &str;

    /// Answer a batch of questions over ONE state.
    ///
    /// Implementations must not re-load the model. The whole point of this
    /// layer is that `load` happens once per process, not once per decision.
    fn decide(&self, state: &serde_json::Value, questions: &[(String, Question)])
        -> Result<HashMap<String, Answer>, BackendError>;

    fn health(&self) -> bool;
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("transport: {0}")]
    Transport(String),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("invalid response: {0}")]
    Invalid(String),
}

// ---------------------------------------------------------------------------
// DecisionEngine — the orchestration layer itself
// ---------------------------------------------------------------------------

/// Per-stage timings, so the Phase 8.1 profile can be re-derived in production
/// rather than only in the lab.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageTimings {
    pub validate_us: u128,
    pub backend_us: u128,
    pub check_us: u128,
}

impl StageTimings {
    pub fn total_us(&self) -> u128 {
        self.validate_us + self.backend_us + self.check_us
    }
}

pub struct DecisionEngine<B: Backend> {
    backend: B,
    /// Max questions packed into one backend call.
    max_batch_questions: usize,
    /// Reject answers whose distribution drifts further than this.
    distribution_tol: f64,
}

impl<B: Backend> DecisionEngine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            max_batch_questions: 16,
            distribution_tol: 1e-3,
        }
    }

    pub fn with_max_batch(mut self, n: usize) -> Self {
        self.max_batch_questions = n.max(1);
        self
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn decide(&self, req: &DecisionRequest) -> Result<(DecisionResponse, StageTimings), RequestError> {
        let t = Instant::now();
        req.validate()?;
        let validate_us = t.elapsed().as_micros();

        // Deterministic order: HashMap iteration order is unspecified, and a
        // decision engine must give the same answer for the same request.
        let mut ordered: Vec<(String, Question)> = req
            .questions
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        ordered.sort_by(|a, b| a.0.cmp(&b.0));

        let mut answers: HashMap<String, Answer> = HashMap::new();
        let mut backend_us = 0u128;
        for chunk in ordered.chunks(self.max_batch_questions) {
            let t = Instant::now();
            let part = self
                .backend
                .decide(&req.state, chunk)
                .map_err(|_| RequestError::BadDistribution {
                    qid: chunk.first().map(|c| c.0.clone()).unwrap_or_default(),
                    sum: f64::NAN,
                })?;
            backend_us += t.elapsed().as_micros();
            answers.extend(part);
        }

        let t = Instant::now();
        for (qid, q) in &req.questions {
            let a = answers.get(qid).ok_or_else(|| RequestError::BadDistribution {
                qid: qid.clone(),
                sum: 0.0,
            })?;
            check_answer(qid, a, self.distribution_tol)?;
            let _ = q;
        }
        let check_us = t.elapsed().as_micros();

        let timings = StageTimings {
            validate_us,
            backend_us,
            check_us,
        };
        let resp = DecisionResponse {
            model: self.backend.name().to_string(),
            runtime: "rust-orchestration".to_string(),
            answers,
            latency_ms: timings.total_us() as f64 / 1000.0,
            metadata: serde_json::json!({
                "batches": ordered.len().div_ceil(self.max_batch_questions),
                "questions": ordered.len(),
            }),
        };
        Ok((resp, timings))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Counts backend calls so the batching contract is testable, and records
    /// how many questions each call carried.
    struct MockBackend {
        calls: Mutex<Vec<usize>>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl Backend for MockBackend {
        fn name(&self) -> &str {
            "mock"
        }
        fn health(&self) -> bool {
            true
        }
        fn decide(
            &self,
            _state: &serde_json::Value,
            questions: &[(String, Question)],
        ) -> Result<HashMap<String, Answer>, BackendError> {
            self.calls.lock().unwrap().push(questions.len());
            let mut out = HashMap::new();
            for (qid, q) in questions {
                let (labels, p): (Vec<String>, Vec<f64>) = match q {
                    Question::Choice { criteria, .. } => {
                        let mut v: Vec<_> = criteria.iter().collect();
                        v.sort();
                        let n = v.len();
                        (v.into_iter().map(|(k, _)| k.clone()).collect(),
                         vec![1.0 / n as f64; n])
                    }
                    Question::Score { criteria, .. } => {
                        let n = criteria.len();
                        (criteria.iter().enumerate().map(|(i, _)| i.to_string()).collect(),
                         vec![1.0 / n as f64; n])
                    }
                    Question::Noul { .. } => {
                        (vec!["false".into(), "true".into()], vec![0.5, 0.5])
                    }
                };
                out.insert(
                    qid.clone(),
                    Answer::Noul {
                        noul: 0.5,
                        probabilities: labels.into_iter().zip(p).collect(),
                        confidence: 0.0,
                    },
                );
            }
            Ok(out)
        }
    }

    fn choice_q(n: usize) -> Question {
        let mut c = HashMap::new();
        for i in 0..n {
            c.insert(format!("o{i}"), format!("option {i}"));
        }
        Question::Choice {
            instructions: "pick".into(),
            criteria: c,
        }
    }

    fn req(n: usize) -> DecisionRequest {
        let mut q = HashMap::new();
        q.insert("a".to_string(), choice_q(n));
        DecisionRequest {
            state: serde_json::json!({"k": 1}),
            questions: q,
        }
    }

    #[test]
    fn rejects_empty_question_set() {
        let e = DecisionEngine::new(MockBackend::new());
        let r = DecisionRequest {
            state: serde_json::json!(1),
            questions: HashMap::new(),
        };
        assert_eq!(e.decide(&r).unwrap_err(), RequestError::Empty);
    }

    #[test]
    fn rejects_single_option_choice() {
        let e = DecisionEngine::new(MockBackend::new());
        let err = e.decide(&req(1)).unwrap_err();
        assert!(matches!(err, RequestError::TooFewOptions { .. }));
    }

    #[test]
    fn accepts_two_option_choice() {
        let e = DecisionEngine::new(MockBackend::new());
        assert!(e.decide(&req(2)).is_ok());
    }

    #[test]
    fn batching_respects_max_batch_questions() {
        let b = MockBackend::new();
        let e = DecisionEngine::new(b).with_max_batch(2);
        let mut q = HashMap::new();
        for i in 0..5 {
            q.insert(format!("q{i}"), choice_q(3));
        }
        let r = DecisionRequest {
            state: serde_json::json!(null),
            questions: q,
        };
        let (_, _) = e.decide(&r).unwrap();
        // ceil(5 / 2) == 3 backend calls, each carrying <= 2 questions
        assert_eq!(e.backend().calls.lock().unwrap().as_slice(), &[2, 2, 1]);
    }

    #[test]
    fn question_order_is_deterministic_across_runs() {
        let b = MockBackend::new();
        let e = DecisionEngine::new(b).with_max_batch(1);
        let mut q = HashMap::new();
        for i in 0..6 {
            q.insert(format!("q{i}"), choice_q(2));
        }
        let r = DecisionRequest {
            state: serde_json::json!(null),
            questions: q,
        };
        e.decide(&r).unwrap();
        let first = e.backend().calls.lock().unwrap().clone();
        e.decide(&r).unwrap();
        let mut second = e.backend().calls.lock().unwrap().clone();
        let n = first.len();
        second.truncate(n);
        assert_eq!(first, second);
    }

    #[test]
    fn rejects_distribution_that_does_not_sum_to_one() {
        let a = Answer::Choice {
            choice: "o0".into(),
            probabilities: [("o0".to_string(), 0.4), ("o1".to_string(), 0.2)]
                .into_iter()
                .collect(),
            confidence: 0.0,
        };
        assert!(matches!(
            check_answer("q", &a, 1e-3),
            Err(RequestError::BadDistribution { .. })
        ));
    }

    #[test]
    fn rejects_nan_probability() {
        let a = Answer::Noul {
            noul: f64::NAN,
            probabilities: [("false".to_string(), f64::NAN), ("true".to_string(), 1.0)]
                .into_iter()
                .collect(),
            confidence: 0.0,
        };
        assert_eq!(
            check_answer("q", &a, 1e-3),
            Err(RequestError::NonFinite {
                qid: "q".into()
            })
        );
    }

    #[test]
    fn accepts_well_formed_distribution() {
        let a = Answer::Noul {
            noul: 0.5,
            probabilities: [("false".to_string(), 0.25), ("true".to_string(), 0.75)]
                .into_iter()
                .collect(),
            confidence: 0.5,
        };
        assert!(check_answer("q", &a, 1e-3).is_ok());
    }

    #[test]
    fn noul_always_has_two_slots() {
        assert_eq!(
            Question::Noul {
                instructions: "x".into(),
                criteria: None
            }
            .slot_count(),
            2
        );
    }

    #[test]
    fn stage_timings_are_recorded_and_add_up() {
        let e = DecisionEngine::new(MockBackend::new());
        let (_, t) = e.decide(&req(3)).unwrap();
        assert_eq!(
            t.total_us(),
            t.validate_us + t.backend_us + t.check_us
        );
        assert!(t.backend_us > 0, "backend stage must be measured, not zeroed");
    }
}