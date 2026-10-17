//! Quality benchmark for the two `LocalModelRuntime` implementations this
//! branch ships, one process run per runtime.
//!
//! ```text
//! cargo test -p wind-decision --locked --test local_model_bench -- --nocapture
//! WIND_BENCH_TARGET=unavailable|scripted|all
//! WIND_BENCH_OUT=<dir>            # defaults to CARGO_TARGET_TMPDIR
//! ```
//!
//! The harness scores two different things that are easy to confuse:
//!
//! * **engine level** — `LocalModelRuntime::decide` straight, which is the only
//!   thing a real engine in `desktop/15` replaces;
//! * **service level** — `LocalDecisionService::decide`, i.e. what a command
//!   actually returns, including the fallback records.
//!
//! It writes `<dir>/<runtime>.json` and prints a short summary table.

mod corpus;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};

use corpus::{answer_field, constant_policy_ceiling, corpus, distinct_expected, extract, Case};
use wind_decision::ports::{DecisionTraceStore, TraceError};
use wind_decision::{
    DecisionKind, DecisionLogsQuery, DecisionRecordsQuery, DecisionRequest, DecisionResult,
    LocalDecisionService, LocalModelRuntime, RuntimeLoadQuery, ScriptedRuntime, UnavailableRuntime,
};

const KINDS: [DecisionKind; 5] = [
    DecisionKind::ToolSelection,
    DecisionKind::BrowserAction,
    DecisionKind::DesktopAction,
    DecisionKind::UiDecision,
    DecisionKind::Classification,
];

/// In-memory trace store so the harness exercises the service without SQLite.
/// Mirrors the double the crate's own unit tests use.
#[derive(Default)]
struct MemoryTraceStore {
    decisions: Mutex<Vec<wind_decision::DecisionRecord>>,
    logs: Mutex<Vec<wind_decision::DecisionLogEntry>>,
    telemetry: Mutex<Vec<(i64, wind_decision::TelemetrySample)>>,
}

impl DecisionTraceStore for MemoryTraceStore {
    fn append_decision(&self, record: &wind_decision::DecisionRecord) -> Result<(), TraceError> {
        self.decisions.lock().unwrap().push(record.clone());
        Ok(())
    }

    fn list_decisions(
        &self,
        query: &DecisionRecordsQuery,
    ) -> Result<Vec<wind_decision::DecisionRecord>, TraceError> {
        let mut rows: Vec<_> = self
            .decisions
            .lock()
            .unwrap()
            .iter()
            .filter(|record| query.kind.is_none_or(|kind| kind == record.kind))
            .cloned()
            .collect();
        rows.sort_by_key(|record| std::cmp::Reverse(record.at));
        if let Some(limit) = query.limit {
            rows.truncate(limit as usize);
        }
        Ok(rows)
    }

    fn append_log(
        &self,
        at: i64,
        level: wind_decision::LogLevel,
        message: &str,
    ) -> Result<(), TraceError> {
        let mut logs = self.logs.lock().unwrap();
        let seq = logs.last().map(|entry| entry.seq + 1).unwrap_or(1);
        logs.push(wind_decision::DecisionLogEntry {
            seq,
            at,
            level,
            message: message.to_string(),
        });
        Ok(())
    }

    fn list_logs(
        &self,
        query: &DecisionLogsQuery,
    ) -> Result<Vec<wind_decision::DecisionLogEntry>, TraceError> {
        let logs = self.logs.lock().unwrap();
        let mut rows: Vec<_> = logs
            .iter()
            .filter(|entry| query.after_seq.is_none_or(|after| entry.seq > after))
            .cloned()
            .collect();
        if let Some(limit) = query.limit {
            let len = rows.len();
            rows.drain(..len.saturating_sub(limit as usize));
        }
        Ok(rows)
    }

    fn append_telemetry(
        &self,
        at: i64,
        sample: &wind_decision::TelemetrySample,
    ) -> Result<(), TraceError> {
        self.telemetry.lock().unwrap().push((at, sample.clone()));
        Ok(())
    }

    /// Mirrors `wind_adapters::persistence::decision::metrics` (lines 144-202) so
    /// the service numbers are the ones the SQL repository would report, not a
    /// flattering double: `success_rate` counts `accepted` rows, percentiles come
    /// from the recorded `latency_ms`, telemetry is the latest sample.
    fn metrics(&self) -> Result<wind_decision::DecisionMetrics, TraceError> {
        let decisions = self.decisions.lock().unwrap();
        let requests = decisions.len() as u64;
        if requests == 0 {
            return Ok(wind_decision::DecisionMetrics::default());
        }
        let accepted = decisions
            .iter()
            .filter(|record| record.result == DecisionResult::Accepted)
            .count() as f64;
        let fallbacks = decisions.iter().filter(|record| record.fallback).count() as f64;
        let mut latencies: Vec<i64> = decisions.iter().map(|record| record.latency_ms).collect();
        latencies.sort_unstable();
        let latest = self.telemetry.lock().unwrap().last().cloned();
        Ok(wind_decision::DecisionMetrics {
            requests: Some(requests),
            decision_latency_p50_ms: nearest_rank(&latencies, 0.50),
            decision_latency_p95_ms: nearest_rank(&latencies, 0.95),
            decode_tps: latest.as_ref().and_then(|(_, sample)| sample.decode_tps),
            prefill_tps: latest.as_ref().and_then(|(_, sample)| sample.prefill_tps),
            context_used_pct: latest
                .as_ref()
                .and_then(|(_, sample)| sample.context_used_pct),
            vram_used_mb: latest.and_then(|(_, sample)| sample.vram_used_mb),
            success_rate: Some(accepted / requests as f64),
            fallback_rate: Some(fallbacks / requests as f64),
        })
    }
}

/// Same nearest-rank rule as `wind_adapters::persistence::decision::nearest_rank`.
fn nearest_rank(sorted: &[i64], percentile: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[index] as f64)
}

fn request(case: &Case) -> DecisionRequest {
    DecisionRequest {
        kind: case.kind,
        input: case.input.clone(),
        timeout_ms: None,
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn round(value: f64, digits: u32) -> f64 {
    let factor = 10_f64.powi(digits as i32);
    (value * factor).round() / factor
}

fn pct(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        return 0.0;
    }
    round(100.0 * numerator as f64 / denominator as f64, 2)
}

/// What one corpus case produced at engine level.
struct Outcome {
    answered: bool,
    answer: Option<String>,
    correct: bool,
    correct_normalized: bool,
    latency_ns: u128,
    confidence: Option<f64>,
    error: Option<String>,
}

fn sweep(runtime: &dyn LocalModelRuntime, cases: &[Case]) -> Vec<Outcome> {
    cases
        .iter()
        .map(|case| {
            let started = Instant::now();
            let result = runtime.decide(&request(case));
            let latency_ns = started.elapsed().as_nanos();
            match result {
                Err(error) => Outcome {
                    answered: false,
                    answer: None,
                    correct: false,
                    correct_normalized: false,
                    latency_ns,
                    confidence: None,
                    error: Some(error.to_string()),
                },
                Ok(response) => {
                    let answer = extract(&response.output, case.kind);
                    let correct = answer
                        .as_deref()
                        .is_some_and(|found| found == case.expected);
                    let correct_normalized = answer
                        .as_deref()
                        .is_some_and(|found| corpus::normalized(&case.expected, found));
                    Outcome {
                        answered: true,
                        answer,
                        correct,
                        correct_normalized,
                        latency_ns,
                        confidence: response.confidence,
                        error: None,
                    }
                }
            }
        })
        .collect()
}

fn engine_report(runtime: &dyn LocalModelRuntime, cases: &[Case]) -> Value {
    let outcomes = sweep(runtime, cases);
    let answered: Vec<&Outcome> = outcomes.iter().filter(|outcome| outcome.answered).collect();
    let correct = outcomes.iter().filter(|outcome| outcome.correct).count();
    let correct_normalized = outcomes
        .iter()
        .filter(|outcome| outcome.correct_normalized)
        .count();

    let mut per_kind = Vec::new();
    for kind in KINDS {
        let slice: Vec<&Outcome> = outcomes
            .iter()
            .zip(cases)
            .filter(|(_, case)| case.kind == kind)
            .map(|(outcome, _)| outcome)
            .collect();
        let answered_here = slice.iter().filter(|outcome| outcome.answered).count();
        let correct_here = slice.iter().filter(|outcome| outcome.correct).count();
        let correct_norm_here = slice
            .iter()
            .filter(|outcome| outcome.correct_normalized)
            .count();
        let distinct_outputs: BTreeSet<String> = slice
            .iter()
            .filter_map(|outcome| outcome.answer.clone())
            .collect();
        per_kind.push(json!({
            "kind": kind.as_str(),
            "answerField": answer_field(kind),
            "cases": slice.len(),
            "answered": answered_here,
            "errors": slice.len() - answered_here,
            "correct": correct_here,
            "correctNormalized": correct_norm_here,
            "accuracyPct": pct(correct_here, slice.len()),
            "accuracyNormalizedPct": pct(correct_norm_here, slice.len()),
            "groundTruthAnswers": distinct_expected(kind),
            "distinctOutputs": distinct_outputs.len(),
            "outputVocabulary": distinct_outputs.iter().cloned().collect::<Vec<_>>(),
            "constantPolicyCeilingPct": round(100.0 * constant_policy_ceiling(kind), 2),
        }));
    }

    // Determinism: five repeats of every fifth case must reproduce the answer.
    let mut repeats = 0usize;
    let mut identical = 0usize;
    for case in cases.iter().step_by(5) {
        let first = runtime.decide(&request(case));
        for _ in 0..4 {
            let again = runtime.decide(&request(case));
            repeats += 1;
            let same = match (&first, &again) {
                (Ok(a), Ok(b)) => a.output == b.output && a.confidence == b.confidence,
                (Err(_), Err(_)) => true,
                _ => false,
            };
            if same {
                identical += 1;
            }
        }
    }

    // Does the runtime's latency move with the size of the input?
    let shortest = cases.iter().min_by_key(|case| case.input.len());
    let longest = cases.iter().max_by_key(|case| case.input.len());
    let size_probe = match (shortest, longest) {
        (Some(short), Some(long)) => {
            let short_ns = median_ns(runtime, &request(short));
            let long_ns = median_ns(runtime, &request(long));
            json!({
                "shortestInputChars": short.input.len(),
                "longestInputChars": long.input.len(),
                "shortestMedianNs": short_ns,
                "longestMedianNs": long_ns,
                "ratio": if short_ns == 0 {
                    Value::Null
                } else {
                    json!(round(long_ns as f64 / short_ns as f64, 3))
                },
                "readsInput": long_ns > short_ns * 2,
            })
        }
        _ => Value::Null,
    };

    let mut latencies: Vec<f64> = outcomes.iter().map(|o| o.latency_ns as f64).collect();
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());

    let confidences: Vec<f64> = outcomes.iter().filter_map(|o| o.confidence).collect();
    let mean_confidence = if confidences.is_empty() {
        Value::Null
    } else {
        json!(round(
            confidences.iter().sum::<f64>() / confidences.len() as f64,
            4
        ))
    };
    let accuracy = pct(correct, cases.len());
    let calibration_gap = match &mean_confidence {
        Value::Number(number) => json!(round(number.as_f64().unwrap() * 100.0 - accuracy, 2)),
        _ => Value::Null,
    };

    // Abstention: did any answer decline (missing confidence)?
    let declined = outcomes.iter().filter(|o| o.confidence.is_none()).count();

    json!({
        "cases": cases.len(),
        "answered": answered.len(),
        "errors": cases.len() - answered.len(),
        "errorMessages": outcomes
            .iter()
            .filter_map(|outcome| outcome.error.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>(),
        "correct": correct,
        "correctNormalized": correct_normalized,
        "accuracyPct": accuracy,
        "accuracyNormalizedPct": pct(correct_normalized, cases.len()),
        "perKind": per_kind,
        "determinismPct": pct(identical, repeats),
        "distinctOutputsOverall": outcomes
            .iter()
            .filter_map(|outcome| outcome.answer.clone())
            .collect::<BTreeSet<_>>()
            .len(),
        "latencyNs": {
            "min": latencies.first().copied().unwrap_or(0.0) as u128,
            "p50": percentile(&latencies, 50.0) as u128,
            "p95": percentile(&latencies, 95.0) as u128,
            "max": latencies.last().copied().unwrap_or(0.0) as u128,
            "mean": round(latencies.iter().sum::<f64>() / latencies.len().max(1) as f64, 1),
        },
        "meanConfidence": mean_confidence,
        "accuracyPctForCalibration": accuracy,
        "overconfidenceGapPts": calibration_gap,
        "abstentions": declined,
        "inputSizeProbe": size_probe,
    })
}

fn median_ns(runtime: &dyn LocalModelRuntime, req: &DecisionRequest) -> u128 {
    let mut samples = Vec::new();
    for _ in 0..9 {
        let started = Instant::now();
        let _ = runtime.decide(req);
        samples.push(started.elapsed().as_nanos());
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}

/// Robustness: adversarial inputs. A runtime that answers all of them with the
/// same confident answer has learned nothing about the request.
fn robustness_report(runtime: &dyn LocalModelRuntime) -> Value {
    let mut rows = Vec::new();
    for (label, input) in corpus::adversarial_inputs() {
        let started = Instant::now();
        let result = runtime.decide(&DecisionRequest {
            kind: DecisionKind::Classification,
            input: input.clone(),
            timeout_ms: None,
        });
        let elapsed = started.elapsed().as_nanos();
        rows.push(match result {
            Ok(response) => json!({
                "input": label,
                "inputChars": input.chars().count(),
                "answered": true,
                "output": response.output,
                "confidence": response.confidence,
                "latencyNs": elapsed,
            }),
            Err(error) => json!({
                "input": label,
                "inputChars": input.chars().count(),
                "answered": false,
                "error": error.to_string(),
                "latencyNs": elapsed,
            }),
        });
    }
    let answered = rows
        .iter()
        .filter(|row| row["answered"] == Value::Bool(true))
        .count();
    json!({
        "probes": rows,
        "answeredAll": answered == rows.len(),
        "confidentlyAnsweredAll": rows.iter().all(|row| {
            row["answered"] == Value::Bool(true) && row["confidence"].as_f64().unwrap_or(0.0) >= 0.5
        }),
    })
}

/// Lifecycle: probe, load, state after load, unload.
fn lifecycle_report(runtime: &dyn LocalModelRuntime) -> Value {
    let probe = runtime.probe();
    let load_started = Instant::now();
    let load = runtime.load(&RuntimeLoadQuery::default());
    let load_ns = load_started.elapsed().as_nanos();
    let unload_started = Instant::now();
    let unload = runtime.unload();
    let unload_ns = unload_started.elapsed().as_nanos();
    let decide_after_unload = runtime.decide(&DecisionRequest {
        kind: DecisionKind::Classification,
        input: "is the runtime still loaded?".to_string(),
        timeout_ms: None,
    });
    json!({
        "probe": probe,
        "probeAvailable": probe.available,
        "probeReasonPresent": probe.reason.is_some(),
        "telemetry": runtime.telemetry(),
        "loadOk": load.is_ok(),
        "loadNs": load_ns,
        "loadResult": describe_result(&load),
        "unloadOk": unload.is_ok(),
        "unloadNs": unload_ns,
        "unloadResult": describe_result(&unload),
        "decideAfterUnloadOk": decide_after_unload.is_ok(),
        "decideAfterUnloadError": decide_after_unload.as_ref().err().map(|e| e.to_string()),
    })
}

fn describe_result<T: serde::Serialize, E: std::fmt::Display>(result: &Result<T, E>) -> Value {
    match result {
        Ok(value) => serde_json::to_value(value).unwrap_or(Value::Null),
        Err(error) => json!({ "error": error.to_string() }),
    }
}

/// The same corpus through the service, i.e. what a `decision_*` command
/// actually returns.
fn service_report(cases: &[Case], scripted: bool) -> Value {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store.clone());
    service.register_runtime(Arc::new(UnavailableRuntime::new()));
    service.register_runtime(Arc::new(ScriptedRuntime::new()));
    let selected = service.select(Some(if scripted { "scripted" } else { "unavailable" }));
    let status_before = service.status();
    let load = service.load(&RuntimeLoadQuery::default());
    let status_after = service.status();

    let mut outcomes = Vec::new();
    for case in cases {
        let started = Instant::now();
        let outcome = service.decide(&request(case));
        let elapsed = started.elapsed().as_nanos();
        outcomes.push(match outcome {
            Ok(decision) => {
                let record = decision.record();
                let answer = extract(&record.output, case.kind);
                json!({
                    "kind": case.kind.as_str(),
                    "expected": case.expected,
                    "produced": answer,
                    "fallback": record.fallback,
                    "fallbackReason": record.fallback_reason,
                    "result": record.result.as_str(),
                    "confidence": record.confidence,
                    "correct": answer.as_deref() == Some(case.expected.as_str()),
                    "latencyNs": elapsed,
                })
            }
            Err(error) => json!({
                "kind": case.kind.as_str(),
                "expected": case.expected,
                "hardError": error.to_string(),
                "latencyNs": elapsed,
            }),
        });
    }

    let fallbacks = outcomes
        .iter()
        .filter(|row| row["fallback"] == Value::Bool(true))
        .count();
    let correct = outcomes
        .iter()
        .filter(|row| row["correct"] == Value::Bool(true))
        .count();
    let metrics = service.metrics().unwrap_or_default();
    let records = service
        .records(&DecisionRecordsQuery::default())
        .unwrap_or_default();
    let logs = service
        .logs(&DecisionLogsQuery::default())
        .unwrap_or_default();
    let kinds_answered: BTreeMap<String, usize> = KINDS
        .iter()
        .map(|kind| {
            (
                kind.as_str().to_string(),
                outcomes
                    .iter()
                    .filter(|row| row["kind"] == json!(kind.as_str()))
                    .count(),
            )
        })
        .collect();

    json!({
        "selected": service.selected_runtime(),
        "selectOk": selected.is_ok(),
        "statusBeforeLoad": status_before,
        "loadOk": load.is_ok(),
        "loadError": load.as_ref().err().map(|e| e.to_string()),
        "statusAfterLoad": status_after,
        "cases": cases.len(),
        "answeredByEngine": outcomes
            .iter()
            .filter(|row| row["fallback"] != Value::Bool(true))
            .count(),
        "fallbacks": fallbacks,
        "fallbackRatePct": pct(fallbacks, cases.len()),
        "correct": correct,
        "accuracyPct": pct(correct, cases.len()),
        "allFallbacksCarryReason": outcomes.iter().filter(|row| {
            row["fallback"] == Value::Bool(true)
                && row["fallbackReason"].as_str().is_some_and(|reason| !reason.is_empty())
        }).count() == fallbacks,
        "perKindCount": kinds_answered,
        "metrics": metrics,
        "recordsPersisted": records.len(),
        "logsPersisted": logs.len(),
        "telemetrySamplesPersisted": store.telemetry.lock().unwrap().len(),
        "recordedLatencyMs": {
            "max": records.iter().map(|record| record.latency_ms).max().unwrap_or(0),
            "recordedAsZeroMs": records.iter().filter(|record| record.latency_ms == 0).count(),
        },
        "benchmarksReported": service.benchmarks().len(),
        "distinctFallbackReasons": outcomes
            .iter()
            .filter_map(|row| row["fallbackReason"].as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>(),
    })
}

fn bench(name: &str, runtime: Arc<dyn LocalModelRuntime>, scripted: bool) -> Value {
    let cases = corpus();

    // An engine that is not loaded cannot answer anything, so the load has to
    // happen before the sweep or the score measures the lifecycle instead of
    // the decision quality.
    let load_started = Instant::now();
    let pre_load = runtime.load(&RuntimeLoadQuery::default());
    let pre_load_ns = load_started.elapsed().as_nanos();

    let engine = engine_report(runtime.as_ref(), &cases);
    let robustness = robustness_report(runtime.as_ref());
    let lifecycle = lifecycle_report(runtime.as_ref());
    let service = service_report(&cases, scripted);

    json!({
        "runtime": name,
        "preLoad": {
            "ok": pre_load.is_ok(),
            "ns": pre_load_ns,
            "error": pre_load.as_ref().err().map(|e| e.to_string()),
        },
        "engine": engine,
        "robustness": robustness,
        "lifecycle": lifecycle,
        "service": service,
    })
}

#[test]
fn the_corpus_is_balanced() {
    // The benchmark is only interpretable if every kind has the same shape:
    // 20 cases over 5 distinct answers, 4 each. Otherwise the constant-policy
    // ceiling is not comparable across kinds.
    let cases = corpus();
    assert_eq!(cases.len(), 100, "the corpus must hold 100 cases");
    for kind in KINDS {
        let slice: Vec<&Case> = cases.iter().filter(|case| case.kind == kind).collect();
        assert_eq!(slice.len(), 20, "{} must hold 20 cases", kind.as_str());
        let counts: BTreeMap<&str, usize> = slice.iter().fold(BTreeMap::new(), |mut acc, case| {
            *acc.entry(case.expected.as_str()).or_default() += 1;
            acc
        });
        assert_eq!(counts.len(), 5, "{} must have 5 answers", kind.as_str());
        assert!(
            counts.values().all(|count| *count == 4),
            "{} must be evenly spread, got {counts:?}",
            kind.as_str()
        );
        assert_eq!(
            distinct_expected(kind),
            5,
            "{} ground truth must have 5 distinct answers",
            kind.as_str()
        );
        assert!(
            (100.0 * constant_policy_ceiling(kind) - 20.0).abs() < f64::EPSILON,
            "{} constant-policy ceiling must be 20%",
            kind.as_str()
        );
    }
}

#[test]
fn bench_runtimes() {
    let target = std::env::var("WIND_BENCH_TARGET").unwrap_or_else(|_| "all".to_string());
    let out_dir = std::path::PathBuf::from(
        std::env::var("WIND_BENCH_OUT").unwrap_or_else(|_| env!("CARGO_TARGET_TMPDIR").to_string()),
    );
    std::fs::create_dir_all(&out_dir).expect("create the bench output directory");

    let mut written: Vec<Value> = Vec::new();
    for (name, scripted) in [("unavailable", false), ("scripted", true)] {
        if target != "all" && target != name {
            continue;
        }
        let runtime: Arc<dyn LocalModelRuntime> = if scripted {
            Arc::new(ScriptedRuntime::new())
        } else {
            Arc::new(UnavailableRuntime::new())
        };
        let report = bench(name, runtime, scripted);
        let path = out_dir.join(format!("{name}.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap())
            .expect("write the bench report");
        written.push(report.clone());

        let engine = &report["engine"];
        println!("\n=== {name} ===");
        println!(
            "  answered {}/{}  correct {} ({:.2}%)  normalized {:.2}%",
            engine["answered"],
            engine["cases"],
            engine["correct"],
            engine["accuracyPct"].as_f64().unwrap_or(0.0),
            engine["accuracyNormalizedPct"].as_f64().unwrap_or(0.0),
        );
        println!(
            "  p50 {} ns  p95 {} ns  determinism {}%  distinct outputs {}",
            engine["latencyNs"]["p50"],
            engine["latencyNs"]["p95"],
            engine["determinismPct"],
            engine["distinctOutputsOverall"],
        );
        println!(
            "  fallback {}%  reports {} benchmark run(s)",
            report["service"]["fallbackRatePct"], report["service"]["benchmarksReported"],
        );
        println!("  -> {}", path.display());
    }

    assert!(
        !written.is_empty(),
        "no runtime was benchmarked; check WIND_BENCH_TARGET"
    );
    let path = out_dir.join("index.json");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json!(written)).unwrap(),
    )
    .expect("write the bench index");
    println!("\nindex -> {}", path.display());
}
