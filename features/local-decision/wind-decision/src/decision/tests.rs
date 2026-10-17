//! Service contract tests over an in-memory trace store. The SQL
//! implementation is tested in `wind-adapters`.

use std::sync::Mutex;

use super::*;
use crate::domain::{DecisionKind, DecisionLogEntry, DecisionLogsQuery, DecisionRecordsQuery};
use crate::ports::{DecisionTraceStore, TelemetrySample, TraceError};
use crate::runtimes::{ScriptedRuntime, UnavailableRuntime};

#[derive(Default)]
struct MemoryTraceStore {
    decisions: Mutex<Vec<DecisionRecord>>,
    logs: Mutex<Vec<DecisionLogEntry>>,
    telemetry: Mutex<Vec<(i64, TelemetrySample)>>,
}

impl DecisionTraceStore for MemoryTraceStore {
    fn append_decision(&self, record: &DecisionRecord) -> Result<(), TraceError> {
        self.decisions.lock().unwrap().push(record.clone());
        Ok(())
    }

    fn list_decisions(
        &self,
        query: &DecisionRecordsQuery,
    ) -> Result<Vec<DecisionRecord>, TraceError> {
        let mut rows: Vec<DecisionRecord> = self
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

    fn append_log(&self, at: i64, level: LogLevel, message: &str) -> Result<(), TraceError> {
        let mut logs = self.logs.lock().unwrap();
        let seq = logs.last().map(|entry| entry.seq + 1).unwrap_or(1);
        logs.push(DecisionLogEntry {
            seq,
            at,
            level,
            message: message.to_string(),
        });
        Ok(())
    }

    fn list_logs(&self, query: &DecisionLogsQuery) -> Result<Vec<DecisionLogEntry>, TraceError> {
        let logs = self.logs.lock().unwrap();
        let mut rows: Vec<DecisionLogEntry> = logs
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

    fn append_telemetry(&self, at: i64, sample: &TelemetrySample) -> Result<(), TraceError> {
        self.telemetry.lock().unwrap().push((at, sample.clone()));
        Ok(())
    }

    fn metrics(&self) -> Result<DecisionMetrics, TraceError> {
        let decisions = self.decisions.lock().unwrap();
        let requests = decisions.len() as u64;
        if requests == 0 {
            return Ok(DecisionMetrics::default());
        }
        let rejected = decisions
            .iter()
            .filter(|record| record.result == DecisionResult::Rejected)
            .count() as f64;
        let fallback = decisions.iter().filter(|record| record.fallback).count() as f64;
        let latest = self.telemetry.lock().unwrap().last().cloned();
        Ok(DecisionMetrics {
            requests: Some(requests),
            decision_latency_p50_ms: None,
            decision_latency_p95_ms: None,
            decode_tps: latest.as_ref().and_then(|(_, sample)| sample.decode_tps),
            prefill_tps: latest.as_ref().and_then(|(_, sample)| sample.prefill_tps),
            context_used_pct: latest
                .as_ref()
                .and_then(|(_, sample)| sample.context_used_pct),
            vram_used_mb: latest.and_then(|(_, sample)| sample.vram_used_mb),
            success_rate: Some((requests as f64 - rejected) / requests as f64),
            fallback_rate: Some(fallback / requests as f64),
        })
    }
}

fn scripted_service() -> (Arc<MemoryTraceStore>, LocalDecisionService) {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store.clone());
    service.register_runtime(Arc::new(UnavailableRuntime::new()));
    service.register_runtime(Arc::new(ScriptedRuntime::new()));
    service.select(Some("scripted")).unwrap();
    (store, service)
}

fn request(kind: DecisionKind) -> DecisionRequest {
    DecisionRequest {
        kind,
        input: r#"{"intent":"test"}"#.to_string(),
        timeout_ms: None,
    }
}

#[test]
fn no_selection_is_an_honest_not_configured_state() {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store);
    let status = service.status();
    assert!(!status.configured);
    assert_eq!(status.state, LocalRuntimeState::NotConfigured);
    assert!(status.runtime.is_none());
    assert!(
        status.reason.is_some(),
        "not-configured must carry a reason"
    );

    let info = service.runtime_info();
    assert_eq!(info.status, LocalRuntimeState::NotConfigured);
    assert!(info.loaded_model.is_none());
    assert!(info.message.is_some());

    let error = service.load(&RuntimeLoadQuery::default()).unwrap_err();
    assert!(matches!(error, DecisionError::NotConfigured { .. }));
}

#[test]
fn unavailable_runtime_refuses_load_with_the_typed_error_and_records_it() {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store.clone());
    service.register_runtime(Arc::new(UnavailableRuntime::new()));
    service.select(Some("unavailable")).unwrap();

    let status = service.status();
    assert!(
        !status.configured,
        "an unavailable engine is not configured"
    );
    assert!(!status.runtime_available);
    assert_eq!(status.state, LocalRuntimeState::NotConfigured);
    assert!(status.reason.is_some());

    let error = service.load(&RuntimeLoadQuery::default()).unwrap_err();
    match error {
        DecisionError::NotConfigured { reason } => assert!(!reason.is_empty()),
        other => panic!("expected NotConfigured, got {other:?}"),
    }
    assert_eq!(
        service.runtime_info().status,
        LocalRuntimeState::NotConfigured,
        "a refused load must not pretend to be unloaded/ready"
    );
    let logs = service.logs(&DecisionLogsQuery::default()).unwrap();
    assert!(
        logs.iter()
            .any(|entry| entry.message.starts_with("load refused")),
        "the refusal is durable evidence, got {logs:?}"
    );
}

#[test]
fn unavailable_runtime_decisions_are_recorded_as_fallbacks() {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store);
    service.register_runtime(Arc::new(UnavailableRuntime::new()));
    service.select(Some("unavailable")).unwrap();

    let outcome = service
        .decide(&request(DecisionKind::ToolSelection))
        .unwrap();
    assert!(outcome.is_fallback());
    let record = outcome.record();
    assert!(record.fallback);
    assert!(record.fallback_reason.is_some());
    assert_eq!(record.result, DecisionResult::Unknown);
    assert!(record.confidence.is_none());
    let persisted = service.records(&DecisionRecordsQuery::default()).unwrap();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].id, record.id);
}

#[test]
fn scripted_lifecycle_transitions_loading_to_ready_with_timestamps() {
    let (_, mut service) = scripted_service();
    assert_eq!(service.runtime_info().status, LocalRuntimeState::Unloaded);
    assert_eq!(service.status().state, LocalRuntimeState::Unloaded);

    let before = now_ms();
    let loaded = service.load(&RuntimeLoadQuery::default()).unwrap();
    assert_eq!(loaded.status, LocalRuntimeState::Ready);
    assert_eq!(loaded.loaded_model.as_deref(), Some("scripted-model"));
    assert!(
        loaded.last_loaded_at.is_some_and(|at| at >= before),
        "ready must carry a load timestamp"
    );
    assert_eq!(service.status().state, LocalRuntimeState::Ready);
    assert!(service.status().configured);

    let logs = service.logs(&DecisionLogsQuery::default()).unwrap();
    let loading = logs
        .iter()
        .position(|entry| entry.message.starts_with("loading model"))
        .expect("loading line");
    let ready = logs
        .iter()
        .position(|entry| entry.message.starts_with("model loaded"))
        .expect("loaded line");
    assert!(
        loading < ready,
        "loading must be recorded before ready: {logs:?}"
    );

    let unloaded = service.unload().unwrap();
    assert_eq!(unloaded.status, LocalRuntimeState::Unloaded);
    assert!(unloaded.loaded_model.is_none());
    assert_eq!(service.status().state, LocalRuntimeState::Unloaded);
}

#[test]
fn scripted_decision_is_accepted_and_carries_telemetry_into_metrics() {
    let (store, mut service) = scripted_service();
    service.load(&RuntimeLoadQuery::default()).unwrap();

    let outcome = service
        .decide(&request(DecisionKind::Classification))
        .unwrap();
    let DecisionOutcome::Decided(record) = outcome else {
        panic!("a loaded scripted runtime must decide, not fall back");
    };
    assert!(!record.fallback);
    assert_eq!(record.result, DecisionResult::Accepted);
    assert!(record.confidence.is_some());
    assert!(!record.output.is_empty());

    assert_eq!(store.decisions.lock().unwrap().len(), 1);
    assert_eq!(store.telemetry.lock().unwrap().len(), 1);
    let metrics = service.metrics().unwrap();
    assert_eq!(metrics.requests, Some(1));
    assert_eq!(metrics.fallback_rate, Some(0.0));
    assert_eq!(metrics.decode_tps, Some(42.0));
}

#[test]
fn decision_after_unload_falls_back_with_a_not_loaded_reason() {
    let (_, mut service) = scripted_service();
    service.load(&RuntimeLoadQuery::default()).unwrap();
    service.unload().unwrap();

    let outcome = service
        .decide(&request(DecisionKind::BrowserAction))
        .unwrap();
    let record = outcome.record();
    assert!(record.fallback);
    let reason = record.fallback_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("not loaded"),
        "the fallback reason must name the state, got {reason:?}"
    );
    assert_eq!(record.result, DecisionResult::Unknown);
}

#[test]
fn unknown_runtime_name_is_refused() {
    let store = Arc::new(MemoryTraceStore::default());
    let mut service = LocalDecisionService::new(store);
    service.register_runtime(Arc::new(ScriptedRuntime::new()));
    let error = service.select(Some("does-not-exist")).unwrap_err();
    assert!(matches!(error, DecisionError::UnknownRuntime { .. }));
}

#[test]
fn benchmarks_are_honestly_empty_until_the_benchmark_branch() {
    let (_, service) = scripted_service();
    assert!(service.benchmarks().is_empty());
}
