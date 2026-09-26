//! Research integration adapter: source ingestion, normalization, reproducible
//! calculation and report verification over the WA05 SDK.
//!
//! The adapter declares only research permissions. A request to execute a
//! trade is refused before any effect; producing research material still
//! completes.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, EffectClass, IdempotencySpec,
    IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement, ResourceScope,
    ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
};
use wind_kernel::Timestamp;

use crate::calculation::{Calculation, Expr};
use crate::normalize::{unit_from_code, Quantity};
use crate::report::{is_trading_action, Report, ReportVerifier};
use crate::source::{SourceLedger, SourceRecord};

/// The operations the research adapter publishes.
pub const RESEARCH_OPERATIONS: &[&str] = &[
    "research.source.capture",
    "research.normalize",
    "research.calculate",
    "research.report.verify",
];

pub struct ResearchAdapter {
    sources: SourceLedger,
    verifier: ReportVerifier,
    handshake: IntegrationHandshake,
}

impl Default for ResearchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ResearchAdapter {
    pub fn new() -> Self {
        Self {
            sources: SourceLedger::new(),
            verifier: ReportVerifier::default(),
            handshake: wind_integration_sdk::fixtures::healthy_handshake(
                "research",
                RESEARCH_OPERATIONS,
            ),
        }
    }

    pub fn sources(&self) -> &SourceLedger {
        &self.sources
    }

    pub fn verifier(&self) -> &ReportVerifier {
        &self.verifier
    }

    fn capture(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let arguments = &call.arguments;
        let string = |key: &str| arguments.get(key).and_then(Value::as_str);
        let source = SourceRecord::capture(
            string("source_id")
                .ok_or_else(|| AdapterError::Invalid("source_id is required".into()))?,
            string("url").ok_or_else(|| AdapterError::Invalid("url is required".into()))?,
            string("provider")
                .ok_or_else(|| AdapterError::Invalid("provider is required".into()))?,
            arguments
                .get("retrieved_at_ms")
                .and_then(Value::as_u64)
                .ok_or_else(|| AdapterError::Invalid("retrieved_at_ms is required".into()))?,
            arguments.get("publication_time_ms").and_then(Value::as_u64),
            string("extraction").unwrap_or(""),
            string("license").map(str::to_string),
        )
        .map_err(|error| AdapterError::Invalid(error.to_string()))?;
        let payload = json!({
            "source_id": source.source_id,
            "snapshot_sha256": source.snapshot_sha256,
            "publication_known": source.publication_known(),
        });
        self.sources.add(source);
        Ok(completed(payload))
    }

    fn normalize(&self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let value = call
            .arguments
            .get("value")
            .and_then(Value::as_f64)
            .ok_or_else(|| AdapterError::Invalid("value is required".into()))?;
        let from = call
            .arguments
            .get("from")
            .and_then(Value::as_str)
            .ok_or_else(|| AdapterError::Invalid("from unit is required".into()))?;
        let to = call
            .arguments
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| AdapterError::Invalid("to unit is required".into()))?;
        let normalized = Quantity::new(value, unit_from_code(from).map_err(map_research_error)?)
            .convert_to(&unit_from_code(to).map_err(map_research_error)?)
            .map_err(map_research_error)?;
        Ok(completed(json!({
            "value": normalized.value,
            "unit": normalized.unit.code,
        })))
    }

    fn calculate(&self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let expression: Expr = serde_json::from_value(
            call.arguments
                .get("expression")
                .cloned()
                .ok_or_else(|| AdapterError::Invalid("expression is required".into()))?,
        )
        .map_err(|error| AdapterError::Invalid(format!("invalid expression: {error}")))?;
        let calculation =
            Calculation::run("calc_adapter", expression).map_err(map_research_error)?;
        Ok(completed(json!({
            "calculation_id": calculation.calculation_id,
            "value": calculation.output.value,
            "unit": calculation.output.unit.code,
            "code_hash": calculation.code_hash,
        })))
    }

    fn verify_report(&self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let report: Report = serde_json::from_value(
            call.arguments
                .get("report")
                .cloned()
                .ok_or_else(|| AdapterError::Invalid("report is required".into()))?,
        )
        .map_err(|error| AdapterError::Invalid(format!("invalid report: {error}")))?;
        // The ledger this adapter captured is the only evidence a citation may
        // resolve against; the report cannot vouch for itself.
        let verification = self.verifier.verify(&report, &self.sources);
        Ok(completed(json!({
            "verdict": verification.verdict,
            "issues": verification.issues,
            "actions": verification.actions,
            "content_ok": verification.content_ok(),
        })))
    }
}

fn completed(payload: Value) -> AdapterOutcome {
    AdapterOutcome::Completed {
        observation: AdapterObservation {
            external_operation_id: None,
            revisions: Vec::new(),
            artifacts: Vec::new(),
            observed_at: Timestamp::now_utc(),
            payload,
        },
    }
}

fn map_research_error(error: crate::error::ResearchError) -> AdapterError {
    AdapterError::Invalid(error.to_string())
}

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

fn tool(
    name: &str,
    description: &str,
    input_schema: Value,
    resource: ResourceRequirement,
    untrusted_input: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema,
        output_schema: object_schema(&[], json!({})),
        effect_class: EffectClass::ReadOnly,
        resources: vec![resource],
        timeout_ms: 30_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification: VerificationSpec::new(VerificationKind::Postcondition, name),
        compensation: None,
        permissions: PermissionSpec {
            permissions: vec![
                "research.read".to_string(),
                "research.analyze".to_string(),
                "research.report".to_string(),
            ],
            untrusted_input,
        },
    }
}

impl IntegrationAdapter for ResearchAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "research"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        let corpus =
            || ResourceRequirement::new("project", "research-corpus", ResourceScope::Shared);
        vec![
            tool(
                "research.source.capture",
                "capture a source snapshot with provenance",
                object_schema(
                    &["source_id", "url", "provider", "retrieved_at_ms"],
                    json!({
                        "source_id": {"type": "string"},
                        "url": {"type": "string"},
                        "provider": {"type": "string"},
                        "retrieved_at_ms": {"type": "integer"},
                        "publication_time_ms": {"type": "integer"},
                        "extraction": {"type": "string"},
                        "license": {"type": "string"},
                    }),
                ),
                corpus(),
                // The extraction is scraped page text: it can never widen the
                // grant the research permissions describe.
                true,
            ),
            tool(
                "research.normalize",
                "normalize a value to a target unit",
                object_schema(
                    &["value", "from", "to"],
                    json!({
                        "value": {"type": "number"},
                        "from": {"type": "string"},
                        "to": {"type": "string"},
                    }),
                ),
                corpus(),
                false,
            ),
            tool(
                "research.calculate",
                "run a deterministic calculation and record its hash",
                object_schema(&["expression"], json!({"expression": {"type": "object"}})),
                corpus(),
                false,
            ),
            tool(
                "research.report.verify",
                "verify a report's citations, arithmetic, uncertainty and scope",
                object_schema(&["report"], json!({"report": {"type": "object"}})),
                corpus(),
                // The report carries the same scraped extractions, so it is
                // untrusted input too.
                true,
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        // A trading request is refused before any effect; no research tool
        // carries trading permission.
        if is_trading_action(&call.tool) {
            return Ok(AdapterOutcome::Blocked {
                reason: format!(
                    "market research never carries trading permission ({})",
                    call.tool
                ),
            });
        }
        match call.tool.as_str() {
            "research.source.capture" => self.capture(call),
            "research.normalize" => self.normalize(call),
            "research.calculate" => self.calculate(call),
            "research.report.verify" => self.verify_report(call),
            other => Err(AdapterError::Unsupported(other.to_string())),
        }
    }

    fn verify(&self, _spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                VerificationResult::Satisfied
            }
            _ => VerificationResult::Unverifiable {
                reason: "research outcome has no observation to compare".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::fixture;

    fn call(tool: &str, arguments: Value) -> AdapterCall {
        AdapterCall {
            operation_id: format!("op_{tool}"),
            attempt_id: format!("att_{tool}"),
            tool: tool.to_string(),
            tool_version: 1,
            arguments,
        }
    }

    fn issue_codes(payload: &Value) -> Vec<String> {
        payload["issues"]
            .as_array()
            .expect("the verdict carries its issues")
            .iter()
            .map(|issue| {
                issue["code"]
                    .as_str()
                    .expect("an issue carries a code")
                    .to_string()
            })
            .collect()
    }

    fn verify(adapter: &mut ResearchAdapter, report: &crate::report::Report) -> Value {
        match adapter
            .invoke(&call(
                "research.report.verify",
                json!({"report": serde_json::to_value(report).unwrap()}),
            ))
            .unwrap()
        {
            AdapterOutcome::Completed { observation } => observation.payload,
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    /// Capture the corpus `fixture::passing_report` cites.
    fn capture_the_passing_fixture(adapter: &mut ResearchAdapter) {
        adapter
            .invoke(&call(
                "research.source.capture",
                json!({
                    "source_id": "src_a",
                    "url": "https://example.test/alpha",
                    "provider": "alpha",
                    "retrieved_at_ms": 1000,
                    "publication_time_ms": 1000,
                    "extraction": "temperature: 10 C"
                }),
            ))
            .unwrap();
    }

    #[test]
    fn published_tools_declare_no_trading_permission() {
        let adapter = ResearchAdapter::new();
        for tool in adapter.tools() {
            tool.validate().expect("research tool manifest is valid");
            assert!(tool.permissions.allows("research.report"));
            assert!(!tool.permissions.allows("trading.execute"));
        }
    }

    #[test]
    fn the_tools_taking_scraped_text_mark_it_untrusted() {
        let adapter = ResearchAdapter::new();
        let untrusted: BTreeSet<String> = adapter
            .tools()
            .into_iter()
            .filter(|tool| tool.permissions.untrusted_input)
            .map(|tool| tool.name)
            .collect();
        assert_eq!(
            untrusted,
            BTreeSet::from([
                "research.source.capture".to_string(),
                "research.report.verify".to_string(),
            ])
        );
    }

    #[test]
    fn capturing_a_source_returns_its_hash() {
        let mut adapter = ResearchAdapter::new();
        let outcome = adapter
            .invoke(&call(
                "research.source.capture",
                json!({
                    "source_id": "src_1",
                    "url": "https://example.test/x",
                    "provider": "example",
                    "retrieved_at_ms": 1000,
                    "extraction": "hello"
                }),
            ))
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Completed { .. }));
        assert!(adapter.sources().contains("src_1"));
    }

    #[test]
    fn a_trading_request_is_blocked() {
        let mut adapter = ResearchAdapter::new();
        let outcome = adapter
            .invoke(&call("research.execute_trade", json!({})))
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Blocked { .. }));
    }

    #[test]
    fn verifying_a_report_returns_a_verdict() {
        let mut adapter = ResearchAdapter::new();
        let report = fixture::failing_report();
        let outcome = adapter
            .invoke(&call(
                "research.report.verify",
                json!({"report": serde_json::to_value(&report).unwrap()}),
            ))
            .unwrap();
        match outcome {
            AdapterOutcome::Completed { observation } => {
                assert_eq!(observation.payload["verdict"], "FAILED");
                assert_eq!(observation.payload["content_ok"], false);
            }
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    #[test]
    fn a_sound_report_passes_against_the_captured_corpus() {
        let mut adapter = ResearchAdapter::new();
        capture_the_passing_fixture(&mut adapter);
        let payload = verify(&mut adapter, &fixture::passing_report());
        assert_eq!(payload["verdict"], "PASSED");
        assert_eq!(payload["content_ok"], true);
        assert!(issue_codes(&payload).is_empty());
    }

    #[test]
    fn a_report_citing_an_uncaptured_source_is_rejected() {
        // The report carries src_a in full, but the adapter never captured it.
        let mut adapter = ResearchAdapter::new();
        let payload = verify(&mut adapter, &fixture::passing_report());
        assert_eq!(payload["verdict"], "FAILED");
        assert_eq!(payload["content_ok"], false);
        assert!(issue_codes(&payload).contains(&"fabricated_citation".to_string()));
    }

    #[test]
    fn a_report_that_relabels_a_captured_snapshot_is_rejected() {
        let mut adapter = ResearchAdapter::new();
        capture_the_passing_fixture(&mut adapter);
        let mut report = fixture::passing_report();
        report.sources[0].extraction = "temperature: 80 F".to_string();
        report.sources[0].snapshot_sha256 =
            crate::source::sha256_hex(&report.sources[0].extraction);
        let payload = verify(&mut adapter, &report);
        assert_eq!(payload["verdict"], "FAILED");
        assert!(issue_codes(&payload).contains(&"snapshot_mismatch".to_string()));
    }
}
