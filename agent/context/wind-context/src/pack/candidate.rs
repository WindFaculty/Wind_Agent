//! P19.2 minimum-sufficient-context selection.
//!
//! A candidate is one line the pack *could* carry. The selector ranks
//! candidates deterministically by:
//!
//! ```text
//! authority > task relevance > scope/target relevance > freshness
//!     > risk relevance > novelty > token cost
//! ```
//!
//! and then spends each section's own budget, so no section can starve
//! another. Mandatory candidates (current changes, failing verification, open
//! questions) are preserved through selection.

use super::{PackBudget, PackEntry, PackSectionKind};
use std::collections::BTreeSet;

/// The subject a candidate competes on. Two candidates with the same subject
/// assert the same fact and collapse into one (P19.5).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CandidateSubject {
    pub path: Option<String>,
    pub symbol: Option<String>,
    /// Normalized claim text.
    pub claim: String,
}

impl CandidateSubject {
    pub fn new(text: &str, path: Option<String>, symbol: Option<String>) -> Self {
        Self {
            path,
            symbol,
            claim: normalize(text),
        }
    }
}

/// One candidate line for the pack.
#[derive(Debug, Clone, PartialEq)]
pub struct PackCandidate {
    pub section: PackSectionKind,
    pub entry: PackEntry,
    pub subject: CandidateSubject,
    pub score: f64,
    /// Preserved through selection even when the section budget is full.
    pub mandatory: bool,
    /// Identity of the evidence unit behind the candidate, when any. Used to
    /// detect duplicate evidence across sections.
    pub identity: Option<String>,
}

impl PackCandidate {
    pub fn new(section: PackSectionKind, entry: PackEntry, subject: CandidateSubject) -> Self {
        Self {
            section,
            entry,
            subject,
            score: 0.0,
            mandatory: false,
            identity: None,
        }
    }

    pub fn mandatory(mut self) -> Self {
        self.mandatory = true;
        self
    }

    pub fn with_identity(mut self, identity: impl Into<String>) -> Self {
        self.identity = Some(identity.into());
        self
    }

    pub fn scored(mut self, score: f64) -> Self {
        self.score = score;
        self
    }

    pub fn tokens(&self) -> u64 {
        self.entry.tokens()
    }
}

/// Inputs the deterministic score is a pure function of.
pub struct PackScoreInput<'a> {
    pub task_tokens: &'a BTreeSet<String>,
    pub targets: &'a [String],
    pub risk_high: bool,
}

/// P19.2 score. Deterministic: same candidate and same inputs give the same
/// number.
pub fn score_candidate(candidate: &PackCandidate, input: &PackScoreInput<'_>) -> f64 {
    let authority = candidate
        .entry
        .reference
        .as_ref()
        .map_or(3.0, |reference| f64::from(reference.authority.rank()));
    let relevance = token_relevance(candidate, input.task_tokens);
    let target = target_relevance(candidate, input.targets);
    let freshness = if candidate.entry.reference.is_some() {
        1.0
    } else {
        0.5
    };
    let risk = if input.risk_high
        && matches!(
            candidate.section,
            PackSectionKind::Invariants | PackSectionKind::FailedVerification
        ) {
        0.5
    } else {
        0.0
    };
    let cost = candidate.entry.tokens() as f64 / 64.0;
    authority + relevance + target + freshness + risk - cost
}

/// Score and order every candidate (strongest first). The ordering is total:
/// score, authority, section order, then text.
pub fn rank_candidates(
    mut candidates: Vec<PackCandidate>,
    input: &PackScoreInput<'_>,
) -> Vec<PackCandidate> {
    for candidate in &mut candidates {
        candidate.score = score_candidate(candidate, input);
    }
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| authority_rank(b).cmp(&authority_rank(a)))
            .then_with(|| a.section.order().cmp(&b.section.order()))
            .then_with(|| a.entry.text.cmp(&b.entry.text))
    });
    candidates
}

/// Spend each section's own budget.
///
/// Mandatory candidates enter first and up to [`PackBudget::mandatory_cap`];
/// the first one enters whatever the budget says, so a starved pack still
/// states what changed. Optional candidates enter while the section cap
/// allows, competing with the mandatory lines already taken. Returns the
/// selected candidates and how many were dropped — a mandatory line the quota
/// left out is counted, never dropped silently.
pub fn select_candidates(
    candidates: Vec<PackCandidate>,
    budget: &PackBudget,
) -> (Vec<PackCandidate>, u32) {
    let mut selected = Vec::new();
    let mut dropped = 0u32;
    for section in PackSectionKind::ALL {
        let mut members: Vec<PackCandidate> = candidates
            .iter()
            .filter(|candidate| candidate.section == section)
            .cloned()
            .collect();
        if members.is_empty() {
            continue;
        }
        members.sort_by(|a, b| {
            b.mandatory
                .cmp(&a.mandatory)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| authority_rank(b).cmp(&authority_rank(a)))
                .then_with(|| a.entry.text.cmp(&b.entry.text))
        });
        let cap = budget.section_cap(section);
        let mandatory_cap = budget.mandatory_cap(section);
        let mut used = 0u64;
        let mut mandatory_used = 0u64;
        let mut mandatory_taken = 0u32;
        for member in members {
            let tokens = member.tokens();
            let fits = if member.mandatory {
                mandatory_taken == 0 || mandatory_used.saturating_add(tokens) <= mandatory_cap
            } else {
                used.saturating_add(tokens) <= cap
            };
            if fits {
                if member.mandatory {
                    mandatory_taken += 1;
                    mandatory_used = mandatory_used.saturating_add(tokens);
                }
                used = used.saturating_add(tokens);
                selected.push(member);
            } else {
                dropped += 1;
            }
        }
    }
    selected.sort_by(|a, b| {
        a.section
            .order()
            .cmp(&b.section.order())
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.entry.text.cmp(&b.entry.text))
    });
    (selected, dropped)
}

fn authority_rank(candidate: &PackCandidate) -> u8 {
    candidate
        .entry
        .reference
        .as_ref()
        .map_or(0, |reference| reference.authority.rank())
}

fn token_relevance(candidate: &PackCandidate, task_tokens: &BTreeSet<String>) -> f64 {
    if task_tokens.is_empty() {
        return 0.0;
    }
    let haystack = format!(
        "{} {} {}",
        candidate.entry.text,
        candidate.subject.path.as_deref().unwrap_or_default(),
        candidate.subject.symbol.as_deref().unwrap_or_default()
    );
    let haystack: BTreeSet<String> = tokenize(&haystack).into_iter().collect();
    let overlap = task_tokens.intersection(&haystack).count() as f64;
    overlap.min(2.0)
}

fn target_relevance(candidate: &PackCandidate, targets: &[String]) -> f64 {
    let path = candidate.subject.path.as_deref();
    let symbol = candidate.subject.symbol.as_deref();
    let text = candidate.entry.text.as_str();
    for target in targets {
        if path.is_some_and(|path| path == target || path.starts_with(&format!("{target}/")))
            || symbol.is_some_and(|symbol| symbol == target)
        {
            return 1.5;
        }
        if text.contains(target.as_str()) {
            return 0.5;
        }
    }
    0.0
}

/// Deterministic tokenization shared by task/candidate scoring: lowercase
/// alphanumeric runs, at least 3 characters.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if character.is_alphanumeric() {
            current.extend(character.to_lowercase());
        } else if !current.is_empty() {
            if current.len() >= 3 {
                tokens.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if current.len() >= 3 {
        tokens.push(current);
    }
    tokens
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(section: PackSectionKind, text: &str, authority: u8) -> PackCandidate {
        use crate::evidence::{Authority, EvidenceSource};
        let authority = match authority {
            3 => Authority::L1,
            2 => Authority::L2,
            _ => Authority::L3,
        };
        let source = match authority {
            Authority::L1 => EvidenceSource::SourceAst,
            Authority::L2 => EvidenceSource::StaticRelation,
            Authority::L3 => EvidenceSource::ArchitectureInference,
        };
        let entry = PackEntry::new(text).with_reference(super::super::PackRef {
            authority,
            source,
            path: Some("src/lib.rs".to_string()),
            symbol: None,
            content_hash: Some("h1".to_string()),
            confidence: 1.0,
            reason: None,
        });
        PackCandidate::new(section, entry, CandidateSubject::new(text, None, None))
    }

    #[test]
    fn ranking_is_deterministic_and_authority_weighted() {
        let input = PackScoreInput {
            task_tokens: &BTreeSet::new(),
            targets: &[],
            risk_high: false,
        };
        let l1 = candidate(PackSectionKind::Primary, "fn main", 3);
        let l3 = candidate(PackSectionKind::Primary, "probably main", 1);
        let first = rank_candidates(vec![l3.clone(), l1.clone()], &input);
        let second = rank_candidates(vec![l1, l3], &input);
        assert_eq!(first, second, "insertion order never changes the ranking");
        assert_eq!(first[0].entry.text, "fn main", "L1 outranks L3");
    }

    #[test]
    fn mandatory_candidates_survive_a_full_section() {
        let budget = PackBudget::for_available(0);
        let mandatory =
            candidate(PackSectionKind::FailedVerification, "verify failed", 3).mandatory();
        let optional = candidate(PackSectionKind::FailedVerification, "extra", 3);
        let (selected, dropped) = select_candidates(vec![optional, mandatory], &budget);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].entry.text, "verify failed");
        assert_eq!(dropped, 1);
    }

    #[test]
    fn mandatory_candidates_are_bounded_but_never_fully_starved() {
        let budget = PackBudget::for_available(2_000);
        let cap = budget.mandatory_cap(PackSectionKind::ChangedState);
        let flood: Vec<PackCandidate> = (0..40)
            .map(|index| {
                candidate(
                    PackSectionKind::ChangedState,
                    &format!("file_{index}.rs {}", "d".repeat(200)),
                    3,
                )
                .mandatory()
            })
            .collect();
        let (selected, dropped) = select_candidates(flood, &budget);
        let used: u64 = selected.iter().map(PackCandidate::tokens).sum();
        assert!(
            used <= cap,
            "mandatory lines stay inside their own quota, used {used} cap {cap}"
        );
        assert!(
            !selected.is_empty(),
            "a mandatory line is never fully starved"
        );
        assert!(
            dropped > 0,
            "what the quota left out is reported, never silent"
        );
    }

    #[test]
    fn tokenization_is_lowercase_alphanumeric() {
        assert_eq!(
            tokenize("Fix Duplicate_tool execution!"),
            vec!["fix", "duplicate", "tool", "execution"]
        );
    }
}
