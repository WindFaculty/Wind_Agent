//! The cache-prefix measurement rig.
//!
//! A provider caches the longest *byte prefix* of the request, so the only
//! question that matters for prompt caching is: how many leading bytes of the
//! system message are identical between step N and step N+1? This module
//! builds exactly that scenario twice — the same turn, one step apart — and
//! measures the answer, so the section order in [`super::PackSectionKind`] can
//! be defended by a number instead of an intuition.
//!
//! Two consecutive steps of one turn were simulated: step N has a failing
//! verification, an open question and a hypothesis; step N+1 is what the same
//! turn looks like after the failure clears and a second file is touched. The
//! measured stable prefix of the rendered system message:
//!
//! ```text
//! section order before the working-set sections moved to the end   54.50%
//! section order after                                             90.30%
//! ```
//!
//! The audit estimate of "rebuilding each step destroys ~87% of the prompt
//! prefix" is falsified by this rig: 45.5% of the system message changes per
//! step, not 87%. The remaining 54.5% was lost to ordering, not to the rebuild
//! itself, and ordering is now correct.
//!
//! Run it with:
//!
//! ```text
//! cargo test -p wind-context --lib pack::prefix -- --nocapture
//! ```

use super::{build_pack, ContextPack, PackBudget, PackRequest, PackSectionKind};
use crate::budget::ContextLimits;
use crate::evidence::{
    ContentHash, Evidence, EvidenceKind, EvidenceSet, EvidenceSource, Provenance,
};
use crate::history::{RuntimeObservation, VerificationObservation};
use crate::instruction::{InstructionScope, InstructionSet};
use crate::working_set::{SymbolRef, TaskScope, WorkingSet};
use crate::{build_context, AgentPhase, ContextBuildRequest, Hypothesis, TruncationStrategy};
use wind_model::domain::ContentBlock;

/// Instructions the measurement uses. A real product instruction set is far
/// longer, and it is fully static — a longer one would only raise every ratio
/// reported here.
const INSTRUCTION: &str = "You are WindAgent, a coding agent that edits a Rust workspace and \
     verifies every change deterministically before claiming completion.";

fn hash(value: &str) -> ContentHash {
    ContentHash::new(value).expect("non-empty hash")
}

/// A realistic P21.1 evidence set: L1 source facts and L2 static relations,
/// the mix the planner resolves for a task's targets.
fn evidence_set(count: usize) -> EvidenceSet {
    let mut set = EvidenceSet::new();
    for index in 0..count {
        let (kind, source) = match index % 4 {
            0 => (EvidenceKind::File, EvidenceSource::SourceAst),
            1 => (EvidenceKind::Symbol, EvidenceSource::StaticRelation),
            2 => (EvidenceKind::Relation, EvidenceSource::StaticRelation),
            _ => (EvidenceKind::Documentation, EvidenceSource::SourceAst),
        };
        set.insert(Evidence::new(
            format!("ev_{index}"),
            kind,
            source,
            Provenance::complete(
                "workspace",
                format!("agent/runtime/wind-runtime/src/module_{index}.rs"),
                hash(&format!("h{index}")),
            ),
            format!("unit {index} defines the execution path"),
        ));
    }
    set
}

/// The working set as it stands at one step of the turn.
///
/// The two steps differ only in live runtime state — a failing verification
/// that clears, a question that gets answered, a second file that is touched.
/// The task, the evidence and the code are the same at both.
fn working_set_at(step: u8) -> WorkingSet {
    let task = TaskScope::new("turn_1", "fix duplicate tool execution");
    let mut set = WorkingSet::new(task.clone());
    let observe = |set: &mut WorkingSet, path: &str, detail: &str, mutating: bool| {
        set.apply_observation(
            &task,
            RuntimeObservation {
                path: Some(path.to_string()),
                detail: detail.to_string(),
                succeeded: true,
                mutating,
            },
        )
        .expect("same task");
    };
    observe(
        &mut set,
        "agent/runtime/wind-runtime/src/execution_loop.rs",
        "rewrote try_complete to commit once",
        true,
    );
    for index in 0..2 {
        set.activate_symbol(
            &task,
            SymbolRef {
                name: format!("CodingLoop::step_{index}"),
                path: Some("execution_loop.rs".to_string()),
            },
        )
        .expect("same task");
    }
    if step == 0 {
        set.apply_verification(
            &task,
            VerificationObservation {
                verification_id: "ver_duplicate".to_string(),
                passed: false,
                detail: "duplicate acceptance failed".to_string(),
            },
        )
        .expect("same task");
        set.ask_question(&task, "which path does the duplicate take?")
            .expect("same task");
        set.note_hypothesis(
            &task,
            Hypothesis {
                statement: "the retry path re-executes".to_string(),
                confidence: 0.6,
                evidence: vec!["ev_0".to_string()],
            },
        )
        .expect("same task");
    } else {
        observe(
            &mut set,
            "agent/runtime/wind-runtime/src/duplicate_calls.rs",
            "read ok",
            false,
        );
        observe(
            &mut set,
            "agent/runtime/wind-runtime/src/commit.rs",
            "edited ok",
            true,
        );
        set.ask_question(&task, "does commit run before try_complete?")
            .expect("same task");
        set.note_hypothesis(
            &task,
            Hypothesis {
                statement: "commit is idempotent now".to_string(),
                confidence: 0.7,
                evidence: vec!["ev_1".to_string()],
            },
        )
        .expect("same task");
    }
    set
}

fn pack_at(step: u8, evidence: &EvidenceSet) -> ContextPack {
    let working_set = working_set_at(step);
    build_pack(PackRequest {
        task: "fix duplicate tool execution".to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence,
        working_set: Some(&working_set),
        budget: PackBudget::for_available(8_000),
    })
}

/// The system message of the same turn at one step.
fn system_message_at(step: u8, evidence: &EvidenceSet) -> String {
    let mut instructions = InstructionSet::new();
    instructions
        .push(InstructionScope::Product, INSTRUCTION, None)
        .expect("non-empty instruction");
    let working_set = working_set_at(step);
    let task = Some(working_set.task().clone());
    let built = build_context(ContextBuildRequest {
        task,
        agent_state: AgentPhase::Implement,
        instructions,
        history: Vec::new(),
        working_set: Some(working_set),
        evidence: evidence.clone(),
        pack: Some(pack_at(step, evidence)),
        current_input: "Fix the duplicate tool execution".to_string(),
        limits: ContextLimits {
            context_limit: Some(200_000),
            reserved_output_tokens: 8_000,
            safety_reserve_tokens: 8_000,
            max_input_tokens: None,
        },
        strategy: TruncationStrategy::DropOldestHistory,
    })
    .expect("within budget");
    match &built.messages[0].blocks[0] {
        ContentBlock::Text { text } => text.clone(),
        other => panic!("the system message must stay text: {other:?}"),
    }
}

/// Length in bytes of the longest common prefix of two strings.
fn common_prefix(a: &str, b: &str) -> usize {
    a.as_bytes()
        .iter()
        .zip(b.as_bytes())
        .take_while(|(x, y)| x == y)
        .count()
}

fn ratio(shared: usize, total: usize) -> f64 {
    100.0 * shared as f64 / total.max(1) as f64
}

/// Measured, not assumed: the stable byte prefix of the system message must
/// stay at or above the level the section order bought (90.30%). If a future
/// edit reintroduces a volatile section ahead of a static one, this fails and
/// the printed numbers show by how much.
#[test]
fn the_stable_prefix_of_two_consecutive_steps_holds() {
    let evidence = evidence_set(12);
    let first = system_message_at(0, &evidence);
    let second = system_message_at(1, &evidence);
    let shared = common_prefix(&first, &second);
    let measured = ratio(shared, first.len());
    eprintln!(
        "system message {} bytes, stable prefix {shared} bytes = {measured:.2}%",
        first.len()
    );
    assert!(
        measured >= 90.0,
        "the stable prefix fell to {measured:.2}% ({shared}/{} bytes); a volatile section is \
         rendered ahead of a static one again",
        first.len()
    );
}

/// The first differing byte must land inside the working-set block, never in
/// the task, routing or source lines above it.
#[test]
fn the_volatile_region_is_only_the_working_set_tail() {
    let evidence = evidence_set(12);
    let first_pack = pack_at(0, &evidence);
    let second_pack = pack_at(1, &evidence);
    let first = super::render_pack(&first_pack);
    let second = super::render_pack(&second_pack);
    let shared = common_prefix(&first, &second);
    let divergence = &first[shared..];
    assert!(
        divergence.contains("## Changed state")
            || divergence.contains("## Files in play")
            || divergence.contains("## Failed verification")
            || divergence.contains("## Open questions")
            || divergence.contains("## Hypotheses"),
        "the pack diverges at byte {shared}, outside the working-set sections: {divergence:.120}"
    );
    for static_section in [
        PackSectionKind::Task,
        PackSectionKind::Primary,
        PackSectionKind::Symbols,
        PackSectionKind::Dependencies,
        PackSectionKind::Invariants,
    ] {
        assert_eq!(
            first_pack.section(static_section),
            second_pack.section(static_section),
            "{static_section:?} changed between steps and must not sit in the cached prefix"
        );
    }
}

/// Every authoritative unit renders exactly once. Before the fix each unit was
/// pushed into its kind section *and* into the `Evidence` index, with the same
/// capped payload and the same provenance tag, so half the pack was a verbatim
/// repeat.
#[test]
fn every_evidence_unit_renders_exactly_once() {
    let evidence = evidence_set(12);
    let pack = pack_at(0, &evidence);
    let rendered = super::render_pack(&pack);
    assert!(
        pack.section(PackSectionKind::Evidence).is_none(),
        "the evidence index repeated the kind sections byte for byte and is no longer rendered"
    );
    for unit in evidence.authoritative() {
        let payload = unit.payload();
        let occurrences = rendered.matches(payload).count();
        assert_eq!(
            occurrences,
            1,
            "evidence {} renders {occurrences} times; the provenance tag travels with the \
             kind section, so a second copy buys nothing",
            unit.id()
        );
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut repeats = 0usize;
    for section in pack.sections() {
        for entry in &section.entries {
            if seen.contains(&entry.text.as_str()) {
                repeats += 1;
            }
            seen.push(entry.text.as_str());
        }
    }
    assert_eq!(
        repeats, 0,
        "{repeats} rendered lines repeat a line that is already in the pack"
    );
}
