//! P19.1 pack construction: turn authoritative evidence, the task-scoped
//! working set and (when available) the retrieval plan and the L3 architecture
//! model into candidates, then pack the minimum sufficient subset.
//!
//! The adapter calls this with what the runtime holds; nothing here reads the
//! filesystem, storage or a model.

use super::candidate::{
    rank_candidates, select_candidates, CandidateSubject, PackCandidate, PackScoreInput,
};
use super::compact::compact_candidates;
use super::{ContextPack, PackBudget, PackEntry, PackRef, PackSection, PackSectionKind};
use crate::agent_phase::AgentPhase;
use crate::evidence::{Authority, Evidence, EvidenceKind, EvidenceSet, EvidenceSource};
use crate::planner::architecture::ArchitectureModel;
use crate::planner::intent::TaskIntent;
use crate::planner::plan::RetrievalPlan;
use crate::planner::scope::ScopeLevel;
use crate::working_set::{FileState, WorkingSet};
use std::collections::BTreeSet;

/// A single packed line never exceeds this many characters (deterministic
/// truncation, not tokenizer-dependent).
const MAX_ENTRY_CHARS: usize = 600;
/// How many capabilities the L3 routing may contribute.
const MAX_ARCHITECTURE_MATCHES: usize = 3;
/// How many invariants a pack may carry.
const MAX_INVARIANTS: usize = 8;
/// Default primary-file locality target (P14 baseline) when no plan exists.
const DEFAULT_MAX_PRIMARY: usize = 6;
/// Default symbol locality target (P14 baseline) when no plan exists.
const DEFAULT_MAX_SYMBOLS: usize = 12;

/// Everything one pack build needs (P19.1/P19.2).
pub struct PackRequest<'a> {
    /// The task text the pack is built for.
    pub task: String,
    /// Agent phase of the turn.
    ///
    /// Carried for the caller's benefit: `build_pack` does not read it. The
    /// phase reaches the mix through the plan (`PlanRequest`, P18.7), which is
    /// the one place depth is decided.
    pub phase: AgentPhase,
    pub scope: Option<ScopeLevel>,
    pub intent: Option<TaskIntent>,
    /// High-risk mutations keep invariants and failing verification visible
    /// (P18.2).
    pub risk_high: bool,
    /// Retrieval plan, when the runtime already planned (P18.3).
    pub plan: Option<&'a RetrievalPlan>,
    /// L3 architecture model, when indexed (P18.4).
    pub architecture: Option<&'a ArchitectureModel>,
    /// Curated evidence; only authoritative units can enter (P16.2).
    pub evidence: &'a EvidenceSet,
    /// Task-scoped working set of the current run (P16.4).
    pub working_set: Option<&'a WorkingSet>,
    pub budget: PackBudget,
}

/// Build the deterministic pack.
pub fn build_pack(request: PackRequest<'_>) -> ContextPack {
    let task_tokens: BTreeSet<String> = super::candidate::tokenize(&request.task)
        .into_iter()
        .collect();
    let targets: Vec<String> = request
        .plan
        .map(|plan| {
            plan.targets
                .iter()
                .map(|target| target.value.clone())
                .collect()
        })
        .unwrap_or_default();

    let mut candidates = Vec::new();
    add_task(&mut candidates, &request);
    add_working_set(&mut candidates, request.working_set);
    add_evidence(&mut candidates, request.evidence);
    add_architecture(&mut candidates, &request);

    let input = PackScoreInput {
        task_tokens: &task_tokens,
        targets: &targets,
        risk_high: request.risk_high,
    };
    let ranked = rank_candidates(candidates, &input);
    let capped = apply_locality_caps(ranked, request.plan);
    let compacted = compact_candidates(capped);
    let (selected, dropped) = select_candidates(compacted, &request.budget);
    ContextPack::new(group_sections(selected), request.budget, dropped)
}

/// P19 exit gate: the pack keeps the P14 locality target — at most
/// `max_files` primary entries and `max_symbols` symbols, best-ranked first.
/// The caps come from the retrieval plan when one exists.
fn apply_locality_caps(
    ranked: Vec<PackCandidate>,
    plan: Option<&RetrievalPlan>,
) -> Vec<PackCandidate> {
    let max_primary = plan
        .map(|plan| plan.budget.max_files as usize)
        .unwrap_or(DEFAULT_MAX_PRIMARY);
    let max_symbols = plan
        .map(|plan| plan.budget.max_symbols as usize)
        .unwrap_or(DEFAULT_MAX_SYMBOLS);
    let mut primary = 0usize;
    let mut symbols = 0usize;
    ranked
        .into_iter()
        .filter(|candidate| match candidate.section {
            PackSectionKind::Primary => {
                primary += 1;
                primary <= max_primary
            }
            PackSectionKind::Symbols => {
                symbols += 1;
                symbols <= max_symbols
            }
            _ => true,
        })
        .collect()
}

fn add_task(candidates: &mut Vec<PackCandidate>, request: &PackRequest<'_>) {
    let mut text = request.task.clone();
    let mut labels = Vec::new();
    if let Some(scope) = request.scope {
        labels.push(format!("scope {}", scope.as_str()));
    }
    if let Some(intent) = request.intent {
        labels.push(format!("intent {}", intent.as_str()));
    }
    if request.risk_high {
        labels.push("risk high".to_string());
    }
    if !labels.is_empty() {
        text.push_str(&format!(" [{}]", labels.join(", ")));
    }
    candidates.push(
        PackCandidate::new(
            PackSectionKind::Task,
            PackEntry::new(cap(&text)),
            CandidateSubject::new(&request.task, None, None),
        )
        .mandatory(),
    );
}

/// One working-set line, in the section its role puts it in.
///
/// A file the run read is context; a file the run changed is an instruction.
/// Only the second is mandatory, so a starved pack still states what changed
/// without spending its allowance twice.
fn working_set_candidate(
    file: &FileState,
    section: PackSectionKind,
    identity: &str,
    text: &str,
) -> PackCandidate {
    let candidate = PackCandidate::new(
        section,
        PackEntry::new(cap(text)),
        CandidateSubject::new(&file.detail, Some(file.path.clone()), None),
    )
    .with_identity(format!("{identity}:{}", file.path));
    if section == PackSectionKind::ChangedState {
        candidate.mandatory()
    } else {
        candidate
    }
}

fn add_working_set(candidates: &mut Vec<PackCandidate>, working_set: Option<&WorkingSet>) {
    let Some(working_set) = working_set else {
        return;
    };
    // P3.3: render the read half of the working set as well as the write half.
    //
    // "Changed" is taken from BOTH lists, because a `WorkingSet` reaches the
    // pack by three routes and only one of them keeps the two consistent:
    //
    // * `WorkingSetTracker::working_set` derives `changed_files` as the
    //   `mutating` filter of the very deque it derives `active_files` from
    //   (`agent/wind-agent/src/execution/working_set_tracker.rs:249-254`), so
    //   there the change half renders byte for byte as the old
    //   `changed_files` loop rendered it, and this adds only the read half;
    // * `WorkingSet::apply_observation` upserts into `active_files` on every
    //   observation but into `changed_files` only for a mutating one
    //   (`working_set/mod.rs:237-240`), so reading a file back after editing
    //   it leaves the two lists disagreeing about the same path;
    // * `from_parts` and `restore` (`working_set/mod.rs:163-176`, `:358-373`)
    //   check neither list against the other at all.
    //
    // Reading `active_files` alone would therefore silently DROP a change
    // whenever a later observation overwrote the flag, and a pack that claims
    // nothing was modified is worse than one that names a file twice. So the
    // write half is the union of the two lists, and the read half is what is
    // left over — a path never lands in both sections.
    //
    // What this does not do is render `observations`: those carry the same
    // fields as a file state minus the content hash
    // (`history/unit.rs:78-86`), so packing them would render the same table
    // twice with less in the second copy.
    let entry_text = |file: &FileState| {
        let mut text = format!("{}: {}", file.path, file.detail);
        if let Some(hash) = &file.hash {
            text.push_str(&format!(" (hash {hash})"));
        }
        text
    };
    let mut written: BTreeSet<&str> = working_set
        .changed_files()
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    // The write half, in the order the old loop emitted it: `changed_files`
    // first, then any file the other list alone calls mutating. The first list
    // wins the wording, because it is the write log.
    for file in working_set.changed_files() {
        candidates.push(working_set_candidate(
            file,
            PackSectionKind::ChangedState,
            "ws_change",
            &entry_text(file),
        ));
    }
    for file in working_set.active_files() {
        if !file.mutating || !written.insert(file.path.as_str()) {
            continue;
        }
        candidates.push(working_set_candidate(
            file,
            PackSectionKind::ChangedState,
            "ws_change",
            &entry_text(file),
        ));
    }
    // The read half: every active file the write half did not already claim.
    for file in working_set.active_files() {
        if file.mutating || written.contains(file.path.as_str()) {
            continue;
        }
        candidates.push(working_set_candidate(
            file,
            PackSectionKind::ActiveFiles,
            "ws_active",
            &entry_text(file),
        ));
    }
    for symbol in working_set.active_symbols() {
        let text = match &symbol.path {
            Some(path) => format!("{} ({path})", symbol.name),
            None => symbol.name.clone(),
        };
        candidates.push(
            PackCandidate::new(
                PackSectionKind::Symbols,
                PackEntry::new(cap(&text)),
                CandidateSubject::new(&symbol.name, symbol.path.clone(), Some(symbol.name.clone())),
            )
            .with_identity(format!("ws_symbol:{}", symbol.name)),
        );
    }
    for verification in working_set.failed_verifications() {
        candidates.push(
            PackCandidate::new(
                PackSectionKind::FailedVerification,
                PackEntry::new(cap(&format!(
                    "{}: {}",
                    verification.verification_id, verification.detail
                ))),
                CandidateSubject::new(
                    &verification.detail,
                    None,
                    Some(verification.verification_id.clone()),
                ),
            )
            .mandatory()
            .with_identity(format!("ws_verification:{}", verification.verification_id)),
        );
    }
    for question in working_set.unresolved_questions() {
        candidates.push(
            PackCandidate::new(
                PackSectionKind::OpenQuestions,
                PackEntry::new(cap(question)),
                CandidateSubject::new(question, None, None),
            )
            .mandatory()
            .with_identity(format!("ws_question:{question}")),
        );
    }
    for hypothesis in working_set.hypotheses() {
        let text = format!(
            "hypothesis=true confidence={:.2} evidence=[{}]: {}",
            hypothesis.confidence,
            hypothesis.evidence.join(", "),
            hypothesis.statement
        );
        candidates.push(
            PackCandidate::new(
                PackSectionKind::Hypotheses,
                PackEntry::new(cap(&text)),
                CandidateSubject::new(&hypothesis.statement, None, None),
            )
            .mandatory()
            .with_identity(format!("ws_hypothesis:{}", hypothesis.statement)),
        );
    }
}

/// One authoritative evidence unit contributes exactly one candidate, in the
/// section its kind belongs to.
///
/// It used to contribute a second one under [`PackSectionKind::Evidence`] —
/// the "evidence index". Both entries carried the *same* capped payload and
/// the *same* [`PackRef`] tag, so the second one repeated the first verbatim
/// and was pure token cost: measured on a 12-unit pack it was 1578 of 3590
/// rendered bytes (43.9%), all of it a repeat. The kind section already shows
/// the authority, the source, the path, the symbol, the content hash, the
/// confidence and the retrieval reason, so the index carried no information
/// the reader did not already have.
fn add_evidence(candidates: &mut Vec<PackCandidate>, evidence: &EvidenceSet) {
    for unit in evidence.authoritative() {
        let Some(reference) = pack_ref(unit) else {
            continue;
        };
        let text = cap(unit.payload());
        let section = section_for_kind(unit.kind());
        let subject = CandidateSubject::new(
            unit.payload(),
            reference.path.clone(),
            reference.symbol.clone(),
        );
        candidates.push(
            PackCandidate::new(
                section,
                PackEntry::new(text).with_reference(reference),
                subject,
            )
            .with_identity(unit.id()),
        );
    }
}

fn add_architecture(candidates: &mut Vec<PackCandidate>, request: &PackRequest<'_>) {
    let Some(model) = request.architecture else {
        return;
    };
    let matches = model.route(&request.task);
    let matched_areas: Vec<String> = matches
        .iter()
        .take(MAX_ARCHITECTURE_MATCHES)
        .map(|hit| hit.area.clone())
        .collect();

    for area in &matched_areas {
        let Some(capability) = model
            .capabilities()
            .iter()
            .find(|capability| &capability.area == area)
        else {
            continue;
        };
        let responsibilities = capability
            .responsibilities
            .iter()
            .map(|responsibility| responsibility.label.clone())
            .collect::<Vec<_>>()
            .join("; ");
        let text = if responsibilities.is_empty() {
            format!("CAPABILITY {area}")
        } else {
            format!("CAPABILITY {area}: {responsibilities}")
        };
        candidates.push(PackCandidate::new(
            PackSectionKind::Architecture,
            PackEntry::new(cap(&text))
                .with_reference(architecture_ref(&capability.root, Some(area))),
            CandidateSubject::new(&text, Some(capability.root.clone()), Some(area.clone())),
        ));
    }

    for flow in model.flows() {
        if !matched_areas.is_empty()
            && !matched_areas.contains(&flow.from)
            && !matched_areas.contains(&flow.to)
        {
            continue;
        }
        let text = format!("{} -> {} ({})", flow.from, flow.to, flow.kind.as_str());
        candidates.push(PackCandidate::new(
            PackSectionKind::Flow,
            PackEntry::new(text.clone()).with_reference(architecture_ref("", Some(&flow.from))),
            CandidateSubject::new(&text, None, None),
        ));
    }

    for invariant in model.invariants().iter().take(MAX_INVARIANTS) {
        candidates.push(PackCandidate::new(
            PackSectionKind::Invariants,
            PackEntry::new(cap(&invariant.text))
                .with_reference(architecture_ref(&invariant.source, None)),
            CandidateSubject::new(&invariant.text, Some(invariant.source.clone()), None),
        ));
    }
}

fn group_sections(selected: Vec<PackCandidate>) -> Vec<PackSection> {
    let mut sections = Vec::new();
    for kind in PackSectionKind::ALL {
        let entries: Vec<PackEntry> = selected
            .iter()
            .filter(|candidate| candidate.section == kind)
            .map(|candidate| candidate.entry.clone())
            .collect();
        if !entries.is_empty() {
            sections.push(PackSection { kind, entries });
        }
    }
    sections
}

fn section_for_kind(kind: EvidenceKind) -> PackSectionKind {
    match kind {
        EvidenceKind::File | EvidenceKind::Config => PackSectionKind::Primary,
        EvidenceKind::Symbol => PackSectionKind::Symbols,
        EvidenceKind::Relation | EvidenceKind::Import | EvidenceKind::Test => {
            PackSectionKind::Dependencies
        }
        EvidenceKind::Architecture | EvidenceKind::Documentation => PackSectionKind::Architecture,
        EvidenceKind::Runtime | EvidenceKind::Verification => PackSectionKind::ChangedState,
    }
}

fn pack_ref(unit: &Evidence) -> Option<PackRef> {
    let provenance = unit.provenance();
    Some(PackRef {
        authority: unit.authority(),
        source: unit.source(),
        path: provenance.normalized_path(),
        symbol: provenance.normalized_symbol(),
        content_hash: provenance
            .content_hash
            .as_ref()
            .map(|hash| hash.to_string()),
        confidence: unit.confidence(),
        reason: provenance.retrieval_reason.clone(),
    })
}

fn architecture_ref(path: &str, symbol: Option<&str>) -> PackRef {
    PackRef {
        authority: Authority::L3,
        source: EvidenceSource::ArchitectureInference,
        path: (!path.is_empty()).then(|| path.to_string()),
        symbol: symbol.map(str::to_string),
        content_hash: None,
        confidence: 0.8,
        reason: Some("architecture routing".to_string()),
    }
}

/// Cap one entry deterministically (char-boundary safe).
fn cap(text: &str) -> String {
    if text.chars().count() <= MAX_ENTRY_CHARS {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(MAX_ENTRY_CHARS - 3).collect();
    capped.push_str("...");
    capped
}
