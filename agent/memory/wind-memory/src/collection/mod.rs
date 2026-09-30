//! Run-evidence collection (WA08.P1).
//!
//! A [`RunEvidenceBundle`] is the redacted record of one attempt. The
//! [`EvidenceCollector`] fills it after a terminal or interrupted run and is
//! idempotent per `(run_id, attempt_id, bundle_version)`: re-delivering the same
//! attempt returns the stored bundle and never re-adds records or cost, while a
//! new `attempt_id` is a real retry and is recorded on its own, reported with
//! [`CollectionOutcome::cost_recorded`] = `true`.
//!
//! ## No production caller
//!
//! The collector is filled by nobody on the turn path. The only importer of
//! `wind_memory::collection` outside this crate is
//! `tests/system/memory_skills/gates.rs:20`. It is also in-memory only — the
//! bundles live in `EvidenceCollector::bundles`, one `BTreeMap` — and survive no
//! restart.
//!
//! ## Retention is the caller's job — there is no bound here
//!
//! [`EvidenceCollector::bundles`] has **no capacity limit, no prune and no
//! `remove`** (see the `impl` block: `new`, `len`, `is_empty`, `bundle`,
//! `bundles`, `collect` — that is all). Every distinct
//! `(run_id, attempt_id, bundle_version)` adds one entry and it stays until the
//! collector is dropped. Putting `attempt_id` in the key therefore made the map
//! grow with *retries* rather than only with runs, which is the intended fix —
//! a retry is real evidence — but the map is still unbounded. A caller that
//! keeps one collector for a long-lived process must drop or replace it; nothing
//! in this crate will do that for them.
//!
//! [`CollectionOutcome::cost_recorded`] is a per-call flag, **not** an
//! accumulator: this crate keeps no running cost total, so "every new attempt
//! is recorded" costs one map entry, not an ever-growing number.

pub mod privacy;
pub mod queue;
pub mod retention;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use privacy::{redact, Classification, Redaction};
pub use queue::{Admission, LearningBudget, LearningQueue, LearningRequest, QueueTrigger};
pub use retention::{ArtifactRetention, HolderKind, RetentionHold};

/// Version of the bundle schema itself.
pub const BUNDLE_SCHEMA_VERSION: u32 = 1;

/// Whether a bundle captured everything the collector asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BundleStatus {
    /// Every field was present.
    Complete,
    /// At least one field is `unknown`; the run is still retained.
    Partial,
}

/// The task spec and acceptance criteria the run was evaluated against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecEvidence {
    pub spec_id: String,
    pub criteria: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
}

/// Versions in play for the run. `None` is an explicit `unknown`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionEvidence {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub tool_schema: Option<u32>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
}

/// One revisioned source that was in play.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionRef {
    pub subject: String,
    pub revision: String,
}

/// A receipt summary. The full receipt stays with the integration host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptSummary {
    pub operation_id: String,
    pub attempt_id: String,
    pub status: String,
    pub effect_status: String,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
    #[serde(default)]
    pub revisions: Vec<String>,
    #[serde(default)]
    pub diagnostics: String,
}

/// A model request *summary*. Private reasoning is deliberately absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequestSummary {
    pub request_id: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cost: Option<f64>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    pub status: String,
}

/// An artifact produced or consumed by the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEvidence {
    pub artifact_id: String,
    pub kind: String,
    #[serde(default)]
    pub hash: Option<String>,
    /// A sensitive artifact can never seed a shared skill.
    #[serde(default)]
    pub sensitive: bool,
}

/// Cost of the run; `amount: None` is an explicit unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostEvidence {
    #[serde(default)]
    pub amount: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
}

/// Timing of the run; missing bounds stay unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingEvidence {
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub ended_at_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

/// The terminal (or interrupted) verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerdictEvidence {
    pub outcome: String,
    pub detail: String,
}

/// A human or evaluator note attached to the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackNote {
    pub author: String,
    pub text: String,
}

/// The collected, redacted record of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunEvidenceBundle {
    pub schema_version: u32,
    pub run_id: String,
    pub attempt_id: String,
    pub bundle_version: u32,
    #[serde(default)]
    pub spec: Option<SpecEvidence>,
    pub versions: VersionEvidence,
    #[serde(default)]
    pub revisions: Vec<RevisionRef>,
    #[serde(default)]
    pub receipts: Vec<ReceiptSummary>,
    #[serde(default)]
    pub model_requests: Vec<ModelRequestSummary>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactEvidence>,
    pub cost: CostEvidence,
    pub timing: TimingEvidence,
    #[serde(default)]
    pub verdict: Option<VerdictEvidence>,
    #[serde(default)]
    pub feedback: Vec<FeedbackNote>,
    pub status: BundleStatus,
    pub classification: Classification,
    /// `true` when redaction replaced something in this bundle.
    ///
    /// This reports only that [`redact`] matched a marker or credential prefix
    /// it knows. It is **not** a statement that the bundle is secret-free:
    /// `false` means "nothing matched", not "nothing sensitive is here". See
    /// the `privacy` module doc for what the matcher does not cover.
    pub redacted: bool,
    /// Fields the collector could not observe.
    #[serde(default)]
    pub unknown_fields: Vec<String>,
    /// Fields that were intentionally *excluded* (never persisted).
    #[serde(default)]
    pub excluded_private_fields: Vec<String>,
}

impl RunEvidenceBundle {
    /// A sensitive bundle never feeds a shared skill.
    pub fn is_shareable(&self) -> bool {
        self.classification.is_shareable()
    }

    pub fn is_partial(&self) -> bool {
        self.status == BundleStatus::Partial
    }

    /// `true` when the named field could not be observed.
    pub fn is_unknown(&self, field: &str) -> bool {
        self.unknown_fields.iter().any(|entry| entry == field)
    }

    /// Artifacts referenced by the bundle (retention candidates).
    pub fn artifact_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .artifacts
            .iter()
            .map(|artifact| artifact.artifact_id.clone())
            .collect();
        for receipt in &self.receipts {
            ids.extend(receipt.artifact_ids.iter().cloned());
        }
        ids.sort();
        ids.dedup();
        ids
    }
}

/// Raw signals handed to the collector. `private_reasoning` is read only to be
/// excluded.
#[derive(Debug, Clone, Default)]
pub struct RunSignals {
    pub run_id: String,
    pub attempt_id: String,
    pub bundle_version: u32,
    pub spec: Option<SpecEvidence>,
    pub versions: VersionEvidence,
    pub revisions: Vec<RevisionRef>,
    pub receipts: Vec<ReceiptSummary>,
    pub model_requests: Vec<ModelRequestSummary>,
    pub artifacts: Vec<ArtifactEvidence>,
    pub cost: CostEvidence,
    pub timing: TimingEvidence,
    pub verdict: Option<VerdictEvidence>,
    pub feedback: Vec<FeedbackNote>,
    pub diagnostics: Vec<String>,
    /// Never persisted. Presence only records that it was excluded.
    pub private_reasoning: Vec<String>,
    /// Caller classification hint (a sensitive artifact forces `Sensitive`).
    pub classification_hint: Option<Classification>,
    /// A source the caller marked sensitive.
    pub sensitive_source: bool,
}

/// Result of one collection call.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectionOutcome {
    pub bundle: RunEvidenceBundle,
    /// `true` when this `(run_id, attempt_id, bundle_version)` was already
    /// collected. A different `attempt_id` is a different key, so a genuine
    /// retry is a first collection, not a duplicate.
    pub duplicate: bool,
    /// `false` on a duplicate; the cost is not counted twice.
    ///
    /// This is a flag for *this call only*. The collector holds no running cost
    /// total and never sums anything, so a caller must not read a sequence of
    /// `true` values as a growing charge.
    pub cost_recorded: bool,
}

/// In-memory bundle collector. The persistence port is a composition-root
/// concern; this collector owns the idempotency rule.
#[derive(Debug, Clone, Default)]
pub struct EvidenceCollector {
    /// Keyed by `(run_id, attempt_id, bundle_version)`. `attempt_id` must be
    /// part of the key: it is the only thing that distinguishes a genuine retry
    /// of the same run from a re-delivery of the same attempt, and dropping it
    /// would report the retry as a duplicate and discard its evidence.
    ///
    /// Unbounded: there is no cap, no prune and no `remove`. `collect` only
    /// inserts. See the module doc, "Retention is the caller's job".
    bundles: BTreeMap<(String, String, u32), RunEvidenceBundle>,
}

impl EvidenceCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.bundles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bundles.is_empty()
    }

    pub fn bundle(
        &self,
        run_id: &str,
        attempt_id: &str,
        bundle_version: u32,
    ) -> Option<&RunEvidenceBundle> {
        self.bundles
            .get(&(run_id.to_string(), attempt_id.to_string(), bundle_version))
    }

    pub fn bundles(&self) -> Vec<RunEvidenceBundle> {
        self.bundles.values().cloned().collect()
    }

    /// Collect one attempt. Re-collecting the same
    /// `(run_id, attempt_id, bundle_version)` returns the stored bundle with
    /// `duplicate = true`; a different `attempt_id` is a new attempt and is
    /// recorded and charged separately.
    pub fn collect(&mut self, signals: RunSignals) -> CollectionOutcome {
        let key = (
            signals.run_id.clone(),
            signals.attempt_id.clone(),
            signals.bundle_version,
        );
        if let Some(existing) = self.bundles.get(&key) {
            return CollectionOutcome {
                bundle: existing.clone(),
                duplicate: true,
                cost_recorded: false,
            };
        }

        let mut unknown = Vec::new();
        if signals.spec.is_none() {
            unknown.push("spec".to_string());
        }
        push_unknown(
            &mut unknown,
            "versions.agent",
            signals.versions.agent.is_none(),
        );
        push_unknown(
            &mut unknown,
            "versions.model",
            signals.versions.model.is_none(),
        );
        push_unknown(
            &mut unknown,
            "versions.tool_schema",
            signals.versions.tool_schema.is_none(),
        );
        if signals.revisions.is_empty() {
            unknown.push("revisions".to_string());
        }
        if signals.receipts.is_empty() {
            unknown.push("receipts".to_string());
        }
        if signals.cost.amount.is_none() {
            unknown.push("cost.amount".to_string());
        }
        if signals.timing.duration_ms.is_none() {
            unknown.push("timing.duration_ms".to_string());
        }
        if signals.verdict.is_none() {
            unknown.push("verdict".to_string());
        }

        let mut excluded = Vec::new();
        if !signals.private_reasoning.is_empty() {
            excluded.push("model.private_chain_of_thought".to_string());
        }

        let (feedback, verdict, receipts, free_text_redacted) =
            redact_free_text(signals.feedback, signals.verdict, signals.receipts);
        let mut classification = signals
            .classification_hint
            .unwrap_or(Classification::Internal);
        if signals.sensitive_source || signals.artifacts.iter().any(|artifact| artifact.sensitive) {
            classification = classification.strictest(Classification::Sensitive);
        }

        let status = if unknown.is_empty() {
            BundleStatus::Complete
        } else {
            BundleStatus::Partial
        };

        let bundle = RunEvidenceBundle {
            schema_version: BUNDLE_SCHEMA_VERSION,
            run_id: signals.run_id,
            attempt_id: signals.attempt_id,
            bundle_version: signals.bundle_version,
            spec: signals.spec,
            versions: signals.versions,
            revisions: signals.revisions,
            receipts,
            model_requests: signals.model_requests,
            artifacts: signals.artifacts,
            cost: signals.cost,
            timing: signals.timing,
            verdict,
            feedback,
            status,
            classification,
            redacted: free_text_redacted,
            unknown_fields: unknown,
            excluded_private_fields: excluded,
        };
        self.bundles.insert(key, bundle.clone());
        CollectionOutcome {
            bundle,
            duplicate: false,
            cost_recorded: true,
        }
    }
}

fn push_unknown(unknown: &mut Vec<String>, field: &str, missing: bool) {
    if missing {
        unknown.push(field.to_string());
    }
}

/// Redact every model/provider-authored free-text field that is persisted
/// verbatim.
///
/// `feedback.text`, `verdict.detail` and `receipts[].diagnostics` are all
/// prose written by the model or the provider, landing in the bundle as-is, so
/// all three pass through [`redact`]. Returns the rewritten values and whether
/// anything was replaced.
///
/// The boundary is authorship, not "is it a string". `spec.criteria` and
/// `spec.constraints` are persisted verbatim too and are *not* redacted,
/// because they are the operator's acceptance criteria: rewriting them would
/// change what the run is being judged against, and an evidence bundle whose
/// criteria no longer match the spec it was collected against is worse than one
/// holding a string that looked like a secret. A caller that puts
/// model-authored text in `spec` is misusing the field, not relying on this
/// function.
fn redact_free_text(
    feedback: Vec<FeedbackNote>,
    verdict: Option<VerdictEvidence>,
    receipts: Vec<ReceiptSummary>,
) -> (
    Vec<FeedbackNote>,
    Option<VerdictEvidence>,
    Vec<ReceiptSummary>,
    bool,
) {
    let mut any = false;
    let mut redact_field = |value: &mut String| {
        let result = redact(value);
        if result.redacted > 0 {
            any = true;
        }
        *value = result.text;
    };

    let feedback: Vec<FeedbackNote> = feedback
        .into_iter()
        .map(|mut note| {
            redact_field(&mut note.text);
            note
        })
        .collect();

    let verdict = verdict.map(|mut verdict| {
        redact_field(&mut verdict.detail);
        verdict
    });

    let receipts: Vec<ReceiptSummary> = receipts
        .into_iter()
        .map(|mut receipt| {
            redact_field(&mut receipt.diagnostics);
            receipt
        })
        .collect();

    (feedback, verdict, receipts, any)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals(run_id: &str) -> RunSignals {
        RunSignals {
            run_id: run_id.to_string(),
            attempt_id: format!("{run_id}_a1"),
            bundle_version: 1,
            spec: Some(SpecEvidence {
                spec_id: "task_1".to_string(),
                criteria: vec!["tests pass".to_string()],
                constraints: vec![],
            }),
            versions: VersionEvidence {
                agent: Some("1.0.0".to_string()),
                model: Some("test-model".to_string()),
                tool_schema: Some(1),
                app: Some("1.0.0".to_string()),
                channel: Some("stable".to_string()),
            },
            revisions: vec![RevisionRef {
                subject: "src/lib.rs".to_string(),
                revision: "rev-1".to_string(),
            }],
            receipts: vec![ReceiptSummary {
                operation_id: "op_1".to_string(),
                attempt_id: "att_1".to_string(),
                status: "SUCCEEDED".to_string(),
                effect_status: "COMMITTED".to_string(),
                artifact_ids: vec!["art_1".to_string()],
                revisions: vec!["rev-1".to_string()],
                diagnostics: "ok".to_string(),
            }],
            cost: CostEvidence {
                amount: Some(0.02),
                currency: Some("USD".to_string()),
            },
            timing: TimingEvidence {
                started_at_ms: Some(0),
                ended_at_ms: Some(100),
                duration_ms: Some(100),
            },
            verdict: Some(VerdictEvidence {
                outcome: "SUCCEEDED".to_string(),
                detail: "all criteria met".to_string(),
            }),
            ..RunSignals::default()
        }
    }

    #[test]
    fn collection_is_idempotent_and_never_double_counts_cost() {
        let mut collector = EvidenceCollector::new();
        let first = collector.collect(signals("run_1"));
        assert!(!first.duplicate);
        assert!(first.cost_recorded);
        assert_eq!(collector.len(), 1);

        let second = collector.collect(signals("run_1"));
        assert!(second.duplicate);
        assert!(!second.cost_recorded);
        assert_eq!(collector.len(), 1);
        assert_eq!(collector.bundles()[0].cost.amount, Some(0.02));
    }

    #[test]
    fn a_crash_with_missing_evidence_still_yields_a_partial_bundle() {
        let mut collector = EvidenceCollector::new();
        let outcome = collector.collect(RunSignals {
            run_id: "run_crash".to_string(),
            attempt_id: "att_crash".to_string(),
            bundle_version: 1,
            ..RunSignals::default()
        });
        assert!(outcome.bundle.is_partial());
        assert!(outcome.bundle.is_unknown("spec"));
        assert!(outcome.bundle.is_unknown("verdict"));
        assert!(outcome.bundle.is_unknown("receipts"));
        // A failure run is retained, not dropped.
        assert_eq!(collector.len(), 1);
    }

    #[test]
    fn private_reasoning_is_excluded_and_never_serialized() {
        let mut collector = EvidenceCollector::new();
        let mut input = signals("run_cot");
        input.private_reasoning = vec!["SECRET-CHAIN-OF-THOUGHT".to_string()];
        let bundle = collector.collect(input).bundle;
        assert_eq!(
            bundle.excluded_private_fields,
            vec!["model.private_chain_of_thought".to_string()]
        );
        let json = serde_json::to_string(&bundle).unwrap();
        assert!(!json.contains("SECRET-CHAIN-OF-THOUGHT"));
        assert!(!json.contains("private_reasoning"));
    }

    #[test]
    fn verdict_detail_and_receipt_diagnostics_are_redacted() {
        let mut collector = EvidenceCollector::new();
        let mut input = signals("run_leak");
        input.verdict = Some(VerdictEvidence {
            outcome: "FAILED".to_string(),
            detail: "provider rejected api_key=sk-live-12345abc".to_string(),
        });
        input.receipts[0].diagnostics = "sent AKIAIOSFODNN7EXAMPLE upstream".to_string();

        let bundle = collector.collect(input).bundle;
        let detail = &bundle.verdict.as_ref().unwrap().detail;
        assert!(
            !detail.contains("sk-live-12345abc"),
            "verdict detail is free text and must not be persisted verbatim"
        );
        assert!(
            !bundle.receipts[0]
                .diagnostics
                .contains("AKIAIOSFODNN7EXAMPLE"),
            "receipt diagnostics is free text and must not be persisted verbatim"
        );
        assert!(
            bundle.redacted,
            "the bundle must record that redaction replaced something"
        );
    }

    #[test]
    fn a_second_attempt_of_the_same_run_is_not_a_duplicate() {
        let mut collector = EvidenceCollector::new();

        let mut first = signals("run_1");
        first.attempt_id = "att_1".to_string();
        first.bundle_version = 1;
        first.verdict = Some(VerdictEvidence {
            outcome: "FAILED".to_string(),
            detail: "transient".to_string(),
        });
        let outcome = collector.collect(first);
        assert!(!outcome.duplicate);
        assert!(outcome.cost_recorded);

        // A genuine retry: same run, same bundle version, different attempt.
        let mut retry = signals("run_1");
        retry.attempt_id = "att_2".to_string();
        retry.bundle_version = 1;
        retry.verdict = Some(VerdictEvidence {
            outcome: "SUCCEEDED".to_string(),
            detail: "worked on the second attempt".to_string(),
        });
        let outcome = collector.collect(retry);
        assert!(
            !outcome.duplicate,
            "attempt_id distinguishes two real attempts of one run"
        );
        assert!(outcome.cost_recorded, "a real attempt still costs");
        assert_eq!(collector.len(), 2, "both attempts are kept as evidence");
        assert_eq!(outcome.bundle.attempt_id, "att_2");
        assert_eq!(
            outcome.bundle.verdict.as_ref().unwrap().outcome,
            "SUCCEEDED"
        );

        // Re-collecting the very same attempt is still idempotent.
        let mut again = signals("run_1");
        again.attempt_id = "att_2".to_string();
        again.bundle_version = 1;
        let outcome = collector.collect(again);
        assert!(outcome.duplicate);
        assert!(!outcome.cost_recorded);
        assert_eq!(collector.len(), 2);
    }

    #[test]
    fn a_sensitive_source_is_not_shareable() {
        let mut collector = EvidenceCollector::new();
        let mut input = signals("run_sensitive");
        input.sensitive_source = true;
        let bundle = collector.collect(input).bundle;
        assert_eq!(bundle.classification, Classification::Sensitive);
        assert!(!bundle.is_shareable());
    }

    /// The collector has no eviction: every distinct attempt stays until the
    /// collector is dropped. This is what makes `bundles` unbounded, and it is
    /// the reason a long-lived caller must replace the collector. If a cap is
    /// ever added, this test and the module doc change together — a silent
    /// eviction here would drop evidence that invariant 2 requires keeping.
    #[test]
    fn bundles_are_never_evicted() {
        let mut collector = EvidenceCollector::new();
        for attempt in 0..32u32 {
            let mut input = signals("run_many");
            input.attempt_id = format!("att_{attempt}");
            assert!(
                collector.collect(input).cost_recorded,
                "each distinct attempt is a first collection"
            );
        }
        assert_eq!(collector.len(), 32);

        // The very first attempt is still the stored bundle, not an LRU victim.
        let mut first_again = signals("run_many");
        first_again.attempt_id = "att_0".to_string();
        let outcome = collector.collect(first_again);
        assert!(outcome.duplicate);
        assert!(!outcome.cost_recorded);
        assert_eq!(collector.len(), 32);
    }
}
