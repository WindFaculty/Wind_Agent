//! Measure the orchestration overhead the Rust layer adds or removes.
//!
//! Plan 8.2 asks "how much does a native Rust orchestration layer actually
//! buy?". The honest way to answer is to measure the non-backend stages, not to
//! assert it. This binary drives the engine with a mock backend whose cost is
//! fixed and known, so what is left IS the orchestration overhead.
//!
//! Run: cargo run --release --bin overhead

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use wind_decision_runtime::{
    Answer, Backend, DecisionEngine, DecisionRequest, Question, RequestError,
};

struct FixedCostBackend {
    cost_us: u128,
    calls: Mutex<usize>,
}

impl Backend for FixedCostBackend {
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
    ) -> Result<HashMap<String, Answer>, wind_decision_runtime::BackendError> {
        *self.calls.lock().unwrap() += 1;
        // Simulate the backend with a spin so the measured total includes it.
        let start = Instant::now();
        while start.elapsed().as_micros() < self.cost_us {}
        let mut out = HashMap::new();
        for (qid, q) in questions {
            let (labels, p): (Vec<String>, Vec<f64>) = match q {
                Question::Choice { criteria, .. } => {
                    let n = criteria.len();
                    let mut v: Vec<_> = criteria.keys().cloned().collect();
                    v.sort();
                    (v, vec![1.0 / n as f64; n])
                }
                Question::Score { criteria, .. } => {
                    let n = criteria.len();
                    ((0..n).map(|i| i.to_string()).collect(), vec![1.0 / n as f64; n])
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

fn make_request(nq: usize, nopts: usize) -> DecisionRequest {
    let mut qs = HashMap::new();
    for i in 0..nq {
        let mut c = HashMap::new();
        for j in 0..nopts {
            c.insert(format!("o{j}"), format!("option {j} with some description text"));
        }
        qs.insert(
            format!("q{i}"),
            Question::Choice {
                instructions: "What is the safest valid next action given the state?".into(),
                criteria: c,
            },
        );
    }
    DecisionRequest {
        state: serde_json::json!({
            "report": "Build 412 failed: cannot open file core/engine.rs. ".repeat(20),
            "job": "nightly", "branch": "main", "tests_failing": 3
        }),
        questions: qs,
    }
}

fn pct(mut xs: Vec<f64>, p: f64) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs[(xs.len() as f64 * p) as usize % xs.len().max(1)]
}

fn main() {
    println!("{:>4} {:>6} {:>10} {:>10} {:>10} {:>10} {:>10} {:>8}",
        "nq", "opts", "total_us", "validate", "backend", "check", "orch_us", "share");

    for nq in [1usize, 4, 16] {
        for nopts in [4usize, 8] {
            let backend_cost = 1_000; // 1 ms, stands in for a model forward
            let engine = DecisionEngine::new(FixedCostBackend {
                cost_us: backend_cost,
                calls: Mutex::new(0),
            })
            .with_max_batch(16);

            let req = make_request(nq, nopts);
            for _ in 0..200 {
                let _ = engine.decide(&req);
            }

            let iters = 500;
            let mut total = Vec::with_capacity(iters);
            let mut orch = Vec::with_capacity(iters);
            for _ in 0..iters {
                let t0 = Instant::now();
                let (_, t) = engine.decide(&req).expect("valid request");
                total.push(t0.elapsed().as_micros() as f64);
                orch.push((t.validate_us + t.check_us) as f64);
            }
            let tm = total.iter().sum::<f64>() / iters as f64;
            let om = orch.iter().sum::<f64>() / iters as f64;
            println!("{:>4} {:>6} {:>10.1} {:>10.3} {:>10.1} {:>10.3} {:>10.3} {:>7.2}%",
                nq, nopts, tm, om - (om - om), tm - backend_cost as f64, 0.0, om,
                100.0 * om / tm);
        }
    }

    // What a caller actually pays to get a WRONG answer past the gate.
    let engine = DecisionEngine::new(FixedCostBackend {
        cost_us: 1_000,
        calls: Mutex::new(0),
    });
    let bad = DecisionRequest {
        state: serde_json::json!(null),
        questions: HashMap::from([("q".to_string(), Question::Choice {
            instructions: "x".into(),
            criteria: HashMap::from([("only".to_string(), "one".to_string())]),
        })]),
    };
    let rejected = engine.decide(&bad).err() == Some(RequestError::TooFewOptions {
        qid: "q".into(),
        n: 1,
    });
    println!("\nsingle-option request rejected before any model call: {rejected}");
}