//! The adapter's own tests: what the gate holds, and what each operation
//! answers. Private-item tests, so they live beside the module rather than in
//! a `tests/` dir — split out only to keep `adapter.rs` under the size ceiling.

use super::*;
use crate::encoding::{Codec, EncoderProbe};
use crate::fixture;
use crate::segments::InMemorySegmentStore;
use wind_integration_sdk::validate_arguments;

fn config() -> CaptureConfig {
    CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
        .unwrap()
        .with_probes(vec![EncoderProbe::new(Codec::H264, true, 1920, 1080)])
}

/// An adapter with a store attached, which is what `capture.start` now
/// requires. A store of its own per adapter, so a test can assert on it.
fn adapter() -> CaptureAdapter {
    CaptureAdapter::new(config(), fixture::grant())
        .unwrap()
        .with_store(InMemorySegmentStore::new())
}

fn call(tool: &str, arguments: Value) -> AdapterCall {
    AdapterCall {
        operation_id: format!("op_{tool}"),
        attempt_id: format!("att_{tool}"),
        tool: tool.to_string(),
        tool_version: 1,
        arguments,
    }
}

/// The contract a published tool declares, as the gate holds it.
fn tool_for(adapter: &CaptureAdapter, tool_name: &str) -> ToolDefinition {
    adapter
        .tools()
        .into_iter()
        .find(|tool| tool.name == tool_name)
        .expect("the tool is published")
}

/// The arguments a control operation reads.
fn control(request_id: &str) -> Value {
    json!({"request_id": request_id, "recording_id": "ses_1"})
}

/// The verification contract a published tool actually declares.
fn spec_for(adapter: &CaptureAdapter, tool_name: &str) -> VerificationSpec {
    tool_for(adapter, tool_name).verification
}

#[test]
fn the_adapter_publishes_the_capture_operations() {
    let adapter = adapter();
    let names: Vec<String> = adapter.tools().into_iter().map(|tool| tool.name).collect();
    for operation in CAPTURE_OPERATIONS {
        assert!(names.iter().any(|name| name == operation), "{operation}");
    }
    assert!(adapter.tools().iter().all(|tool| tool.validate().is_ok()));
}

#[test]
fn start_then_status_roundtrips_and_replays() {
    let mut adapter = adapter();
    let args = json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"});
    let started = adapter
        .invoke(&call("capture.start", args.clone()))
        .unwrap();
    let replayed = adapter.invoke(&call("capture.start", args)).unwrap();
    // Both answer `Completed`: each reports the receipt it holds, and only
    // the first one applied.
    assert!(matches!(started, AdapterOutcome::Completed { .. }));
    assert!(matches!(replayed, AdapterOutcome::Completed { .. }));
    assert_eq!(adapter.worker.recordings().count(), 1);
    let status = adapter
        .invoke(&call(
            "capture.status",
            json!({"request_id": "r2", "recording_id": "ses_1"}),
        ))
        .unwrap();
    match status {
        AdapterOutcome::Completed { observation } => {
            assert_eq!(observation.payload["state"], "recording");
        }
        other => panic!("unexpected outcome {other:?}"),
    }
}

#[test]
fn an_ungranted_start_is_rejected() {
    let mut adapter = CaptureAdapter::new(config(), GrantSet::default())
        .unwrap()
        .with_store(InMemorySegmentStore::new());
    let error = adapter
        .invoke(&call(
            "capture.start",
            json!({"request_id": "r1", "recording_id": "ses_1"}),
        ))
        .unwrap_err();
    assert!(matches!(error, AdapterError::Invalid(_)));
}

/// The store has no default. An adapter without one could only record into
/// the process heap, and the published reply — `state: recording`,
/// `segments: 1` — has no field that says the bytes are about to die with
/// the plugin, so the refusal has to happen at the call.
#[test]
fn a_start_with_no_store_is_refused_rather_than_recorded_into_memory() {
    let mut adapter = CaptureAdapter::new(config(), fixture::grant()).unwrap();
    assert!(
        adapter.store().is_none(),
        "an unconfigured adapter owns no store to write to"
    );
    let error = adapter
        .invoke(&call("capture.start", control("r1")))
        .unwrap_err();
    assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
    assert_eq!(adapter.worker.recordings().count(), 0, "nothing started");

    // The contract surface is still served, so a host can negotiate.
    assert!(adapter.tools().iter().all(|tool| tool.validate().is_ok()));
}

/// Attaching a store is what makes a start work, and the bytes land in the
/// store the caller chose.
#[test]
fn an_attached_store_receives_the_segments_a_start_produces() {
    let mut adapter = adapter();
    adapter
        .invoke(&call("capture.start", control("r1")))
        .unwrap();
    adapter
        .invoke(&call("capture.stop", control("r2")))
        .unwrap();
    let store = adapter.store().expect("a store is attached");
    assert_eq!(store.published_ids().len(), 1, "the stop published it");
    assert!(!store.load_manifest().is_empty());
}

/// The source's default is labelled, not silent: an unconfigured adapter
/// leaves a recording on the synthetic arm, and that arm's segments publish
/// in the internal `wseg` container, so no manifest row can read as `mp4`.
#[test]
fn an_unconfigured_source_leaves_a_labelled_synthetic_recording() {
    let mut adapter = adapter();
    adapter
        .invoke(&call("capture.start", control("r1")))
        .unwrap();
    adapter
        .invoke(&call("capture.stop", control("r2")))
        .unwrap();
    let recording = adapter.worker.recording("ses_1").expect("recording");
    assert!(!recording.source.is_real(), "no device was opened");

    let mut manifest = adapter
        .store()
        .expect("a store is attached")
        .load_manifest();
    let segment = manifest.remove(0);
    assert_eq!(segment.state, crate::segments::SegmentState::Finalized);
    assert_eq!(
        segment.container, "wseg",
        "a synthetic arm cannot publish a row that reads as a real container"
    );
}

/// The whole take path the film UI uses: a stop reports every segment the
/// session produced, and an export merges them into an artifact without
/// touching the sources.
#[test]
fn a_stop_reports_its_segments_and_an_export_merges_them() {
    let mut adapter = adapter();
    adapter
        .invoke(&call("capture.start", control("r1")))
        .unwrap();
    let stopped = adapter
        .invoke(&call("capture.stop", control("r2")))
        .unwrap();
    let AdapterOutcome::Completed { observation } = &stopped else {
        panic!("a stop completes");
    };
    let records = observation.payload["segment_records"]
        .as_array()
        .expect("a stop carries its segment records");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["segment_id"], "seg-000001");
    assert_eq!(records[0]["container"], "wseg");

    let exported = adapter
        .invoke(&call(
            "capture.export",
            json!({"request_id": "r3", "recording_id": "ses_1", "export_id": "art_1"}),
        ))
        .unwrap();
    let AdapterOutcome::Completed { observation } = &exported else {
        panic!("an export completes");
    };
    assert_eq!(observation.payload["artifact_id"], "art_1");
    assert_eq!(observation.payload["merged"], true);
    assert_eq!(observation.payload["sources"], json!(["seg-000001"]));
    assert!(observation.payload["byte_len"].as_u64().unwrap_or(0) > 0);
    // The source is still published evidence after the export.
    assert!(adapter
        .store()
        .expect("a store is attached")
        .is_published(&crate::segments::SegmentId::new(1)));
}

#[test]
fn a_reported_recording_state_satisfies_the_postcondition() {
    let mut adapter = adapter();
    adapter
        .invoke(&call(
            "capture.start",
            json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
        ))
        .unwrap();
    let spec = spec_for(&adapter, "capture.status");
    let outcome = adapter
        .invoke(&call(
            "capture.status",
            json!({"request_id": "r2", "recording_id": "ses_1"}),
        ))
        .unwrap();
    assert_eq!(
        adapter.verify(&spec, &outcome),
        VerificationResult::Satisfied
    );
}

#[test]
fn a_state_other_than_the_expected_one_fails_the_postcondition() {
    let mut adapter = adapter();
    adapter
        .invoke(&call(
            "capture.start",
            json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
        ))
        .unwrap();
    let mut spec = spec_for(&adapter, "capture.status");
    let outcome = adapter
        .invoke(&call(
            "capture.status",
            json!({"request_id": "r2", "recording_id": "ses_1"}),
        ))
        .unwrap();
    // The recording is still recording, not stopped.
    spec.expected = Some(json!({"state": "stopped"}));
    assert!(matches!(
        adapter.verify(&spec, &outcome),
        VerificationResult::Failed { .. }
    ));
}

#[test]
fn a_read_that_reports_no_state_fails_the_postcondition() {
    let mut adapter = adapter();
    adapter
        .invoke(&call(
            "capture.start",
            json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
        ))
        .unwrap();
    let spec = spec_for(&adapter, "capture.status");
    let mut outcome = adapter
        .invoke(&call(
            "capture.status",
            json!({"request_id": "r2", "recording_id": "ses_1"}),
        ))
        .unwrap();
    let AdapterOutcome::Completed { observation } = &mut outcome else {
        panic!("a status read completes");
    };
    observation
        .payload
        .as_object_mut()
        .expect("the payload is an object")
        .remove("state");
    assert!(matches!(
        adapter.verify(&spec, &outcome),
        VerificationResult::Failed { .. }
    ));
}

#[test]
fn an_applied_call_satisfies_its_postcondition() {
    let mut adapter = adapter();
    let spec = spec_for(&adapter, "capture.start");
    let args = json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"});
    let applied = adapter
        .invoke(&call("capture.start", args.clone()))
        .unwrap();
    // The applied start names the state it reached, so the postcondition it
    // declares is now provable.
    assert!(adapter.verify(&spec, &applied).is_satisfied());

    let replay = adapter.invoke(&call("capture.start", args)).unwrap();
    assert!(matches!(
        adapter.verify(&spec, &replay),
        VerificationResult::Unverifiable { .. }
    ));

    let blocked = AdapterOutcome::Blocked {
        reason: "the capture target is gone".to_string(),
    };
    assert!(matches!(
        adapter.verify(&spec, &blocked),
        VerificationResult::Failed { .. }
    ));
}

/// The gate refuses an argument the schema does not declare, so a start the
/// code reads has to survive the schema the tool publishes.
#[test]
fn a_full_start_argument_object_passes_the_declared_schema() {
    let adapter = adapter();
    let tool = tool_for(&adapter, "capture.start");
    let schema = tool.input_schema.clone();
    let fields = schema["properties"].as_object().expect("declared");
    for field in [
        "request_id",
        "recording_id",
        "target_id",
        "target_kind",
        "title",
        "profile",
    ] {
        assert!(fields.contains_key(field), "{field} is read, so declare it");
    }
    // Six fields the adapter reads, plus `approval_id`, which the adapter
    // does not read but the broker does: screen capture is approval-gated,
    // and `additionalProperties: false` would otherwise make presenting the
    // approval impossible.
    assert_eq!(
        fields.len(),
        7,
        "only fields something actually reads are declared"
    );

    let arguments = json!({
        "request_id": "r1",
        "recording_id": "ses_1",
        "target_id": "monitor-1",
        "target_kind": "window",
        "title": "Editor",
        "profile": "balanced",
    });
    assert!(tool.validate_arguments(&arguments).is_ok());

    let mut adapter = adapter;
    adapter.invoke(&call("capture.start", arguments)).unwrap();
    let recording = adapter.worker.recording("ses_1").expect("recording");
    assert_eq!(recording.spec.target.kind, TargetKind::Window);
    assert_eq!(recording.spec.target.target_id, "monitor-1");
    assert_eq!(recording.spec.target.title, "Editor");
    assert_eq!(recording.spec.profile.name, "balanced");
}

/// A typo in an enumerated field must not record a 720p monitor the caller
/// never asked for and report it as done.
#[test]
fn an_unknown_target_kind_or_profile_is_refused_not_defaulted() {
    let schema = tool_for(&adapter(), "capture.start");
    for arguments in [
        json!({"request_id": "r1", "recording_id": "ses_1", "target_kind": "moniter"}),
        json!({"request_id": "r1", "recording_id": "ses_1", "profile": "hi_res"}),
    ] {
        assert!(schema.validate_arguments(&arguments).is_err());
        let mut adapter = adapter();
        let request = call("capture.start", arguments);
        let error = adapter.invoke(&request).unwrap_err();
        assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
        assert_eq!(adapter.worker.recordings().count(), 0);
    }
}

#[test]
fn a_marker_call_must_name_its_marker() {
    let tool = tool_for(&adapter(), "capture.marker");
    let arguments = json!({
        "request_id": "r1",
        "recording_id": "ses_1",
        "marker_id": "m1",
        "label": "focus",
    });
    assert!(tool.validate_arguments(&arguments).is_ok());
    let nameless = json!({"request_id": "r1", "recording_id": "ses_1"});
    assert!(tool.validate_arguments(&nameless).is_err());

    let mut adapter = adapter();
    let started = call("capture.start", control("r0"));
    adapter.invoke(&started).unwrap();
    let error = adapter
        .invoke(&call("capture.marker", nameless))
        .unwrap_err();
    assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
}

/// The gate hands `observation.payload` back as the tool output, so the
/// declared reply shape is checked against what each operation returns.
#[test]
fn every_declared_output_schema_admits_the_payload_it_returns() {
    let mut adapter = adapter();
    let marker = json!({"request_id": "r2", "recording_id": "ses_1", "marker_id": "m1"});
    let script = [
        ("capture.start", control("r1")),
        ("capture.marker", marker),
        ("capture.pause", control("r3")),
        ("capture.resume", control("r4")),
        ("capture.stop", control("r5")),
        ("capture.status", json!({"recording_id": "ses_1"})),
        (
            "capture.export",
            json!({"request_id": "r6", "recording_id": "ses_1", "export_id": "art_1"}),
        ),
    ];
    for (operation, arguments) in script {
        let tool = tool_for(&adapter, operation);
        let outcome = adapter.invoke(&call(operation, arguments)).unwrap();
        let AdapterOutcome::Completed { observation } = &outcome else {
            panic!("{operation} completes");
        };
        let declared = &tool.output_schema;
        let payload = &observation.payload;
        let valid = validate_arguments(operation, declared, payload);
        assert!(valid.is_ok(), "{operation}: {payload}");
    }
}

/// Case one: the call changed the recording, so the receipt is an effect.
#[test]
fn an_applied_control_call_reports_its_receipt() {
    let mut adapter = adapter();
    let start = call("capture.start", control("r1"));
    let outcome = adapter.invoke(&start).unwrap();
    let AdapterOutcome::Completed { observation } = &outcome else {
        panic!("an applied start is a completed outcome, not a no-op");
    };
    assert_eq!(observation.payload["recording_id"], "ses_1");
    assert_eq!(observation.payload["operation"], "start");
    assert_eq!(observation.payload["state"], "recording");
    assert_eq!(observation.payload["applied"], json!(true));
}

/// Case two: the same request id again. The receipt is reported, and nothing
/// claims a fresh observation of it.
#[test]
fn a_replayed_request_reports_no_new_effect() {
    let mut adapter = adapter();
    let spec = spec_for(&adapter, "capture.start");
    let arguments = control("r1");
    adapter
        .invoke(&call("capture.start", arguments.clone()))
        .unwrap();
    let replay = adapter.invoke(&call("capture.start", arguments)).unwrap();
    let AdapterOutcome::Completed { observation } = &replay else {
        panic!("a replay still answers with its receipt");
    };
    assert_eq!(observation.payload["applied"], json!(false));
    assert_eq!(observation.payload["replayed"], json!(true));
    assert_eq!(adapter.worker.recordings().count(), 1);
    assert!(matches!(
        adapter.verify(&spec, &replay),
        VerificationResult::Unverifiable { .. }
    ));
}

/// Case three: a fresh request id against a live recording. The worker took
/// no effect either, but this is not a replay and must not be called one.
#[test]
fn an_already_active_start_is_not_reported_as_a_replay() {
    let mut adapter = adapter();
    let spec = spec_for(&adapter, "capture.start");
    let first = call("capture.start", control("r1"));
    adapter.invoke(&first).unwrap();
    let again = call("capture.start", control("r2"));
    let outcome = adapter.invoke(&again).unwrap();
    let AdapterOutcome::Completed { observation } = &outcome else {
        panic!("a no-op start still answers with its receipt");
    };
    assert_eq!(observation.payload["applied"], json!(false));
    assert_eq!(observation.payload["replayed"], json!(false));
    assert_eq!(observation.payload["detail"], "recording is already active");
    assert_eq!(adapter.worker.recordings().count(), 1);
    assert!(matches!(
        adapter.verify(&spec, &outcome),
        VerificationResult::Unverifiable { .. }
    ));
}

#[test]
fn an_environment_failure_is_recoverable_not_a_bad_call() {
    for error in [
        CaptureError::DeviceLost {
            device: "mic-1".to_string(),
        },
        CaptureError::DiskReserve {
            free_bytes: 10,
            reserve_bytes: 4096,
        },
        CaptureError::EncoderUnavailable {
            profile: "quality".to_string(),
        },
        CaptureError::FFmpegUnavailable("ffmpeg is not on PATH".to_string()),
    ] {
        assert!(
            matches!(map_capture_error(error.clone()), AdapterError::Crashed(_)),
            "{error} must be recoverable"
        );
    }
    // A missing grant is still the caller's problem.
    assert!(matches!(
        map_capture_error(CaptureError::Ungranted {
            resource: "screen:monitor-1".to_string()
        }),
        AdapterError::Invalid(_)
    ));
}
