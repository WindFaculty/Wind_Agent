use std::sync::Arc;
use wind_model::application::{
    ModelAttemptEvent, ModelAttemptSink, ModelAttemptSinkError, ModelProfileInstrumentation,
    NoAttemptSink,
};
use wind_model::routing::model_profile::{ModelOutcome, ToolEmission};

#[derive(Debug)]
struct Sink {
    refuse: bool,
}
impl ModelAttemptSink for Sink {
    fn persist(&self, _: &ModelAttemptEvent) -> Result<(), ModelAttemptSinkError> {
        if self.refuse {
            Err(ModelAttemptSinkError::Unavailable("fixture".into()))
        } else {
            Ok(())
        }
    }
}

fn record(instrument: &ModelProfileInstrumentation, id: &str) {
    instrument.record_attempt(
        id,
        1,
        1,
        "model",
        "provider",
        "instance",
        ModelOutcome::Failure,
        ToolEmission::NoToolCall,
        12,
        false,
        false,
        Some("timeout".into()),
        None,
        None,
        100,
    );
}

#[test]
fn absent_or_discarding_sink_is_not_successful_persistence() {
    for instrument in [
        ModelProfileInstrumentation::new(),
        ModelProfileInstrumentation::new().with_sink(Arc::new(NoAttemptSink)),
    ] {
        record(&instrument, "one");
        let snapshot = instrument.observability_snapshot();
        assert_eq!(snapshot.observed_attempts, 1);
        assert_eq!(snapshot.unconfigured_attempts, 1);
        assert_eq!(snapshot.persisted_attempts, 0);
        assert_eq!(snapshot.refused_attempts, 0);
        assert!(!snapshot.durable_sink);
        assert!(instrument.events()[0].usage.is_none());
    }
}

#[test]
fn refusal_and_success_partition_observed_attempts() {
    for refuse in [false, true] {
        let instrument = ModelProfileInstrumentation::new().with_sink(Arc::new(Sink { refuse }));
        record(&instrument, "one");
        record(&instrument.clone(), "two");
        let snapshot = instrument.observability_snapshot();
        assert!(snapshot.durable_sink);
        assert_eq!(snapshot.observed_attempts, 2);
        assert_eq!(snapshot.refused_attempts, if refuse { 2 } else { 0 });
        assert_eq!(snapshot.persisted_attempts, if refuse { 0 } else { 2 });
        assert_eq!(snapshot.unconfigured_attempts, 0);
        assert_eq!(instrument.snapshot("model").unwrap().sample_count, 2);
    }
}

#[test]
fn bounded_tail_eviction_does_not_erase_sink_acknowledgements() {
    let instrument = ModelProfileInstrumentation::new()
        .with_capacity(1)
        .with_sink(Arc::new(Sink { refuse: false }));
    record(&instrument, "one");
    record(&instrument, "two");
    let snapshot = instrument.observability_snapshot();
    assert_eq!(snapshot.persisted_attempts, 2);
    assert_eq!(snapshot.tail_evictions, 1);
    assert_eq!(snapshot.retained_tail_events, 1);
    assert_eq!(instrument.events()[0].request_id, "two");
}

#[test]
fn no_attempts_do_not_certify_sink_health() {
    let instrument = ModelProfileInstrumentation::new().with_sink(Arc::new(Sink { refuse: true }));
    let snapshot = instrument.observability_snapshot();
    assert_eq!(snapshot.observed_attempts, 0);
    assert_eq!(snapshot.refused_attempts, 0);
    assert!(snapshot.durable_sink);
    assert!(instrument.snapshots().is_empty());
}
