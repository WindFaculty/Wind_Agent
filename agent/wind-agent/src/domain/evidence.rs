//! Evidence trust vocabulary: the fixed `L1 > L2 > L3` intelligence order.
//!
//! These two enums are the *rule* the rest of the context machinery obeys, not
//! data crossing a port. They therefore live in `domain/`, and the port module
//! only re-exports them so `ports::context_port::ContextAuthority` keeps
//! resolving.
//!
//! The pair is closed: every source has exactly one authority, and
//! [`ContextEvidenceSource::authority`] is the only place that mapping is
//! written down. `ContextEvidence.authority` repeats it because a unit carries
//! the level it was admitted at, but it is a copy, never a second opinion.

use std::cmp::Ordering;

/// P16.1: intelligence authority of one evidence unit: `L1 > L2 > L3`.
///
/// ```text
/// L1  source / AST / compiler / LSP / runtime verification   (what is true)
/// L2  static relations                                       (what connects)
/// L3  architecture / LLM interpretation                      (what it means)
/// ```
///
/// The order is total and fixed: a weaker authority can never override a
/// stronger one (P18.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContextAuthority {
    L1,
    L2,
    L3,
}

impl ContextAuthority {
    pub const ALL: [Self; 3] = [Self::L1, Self::L2, Self::L3];

    /// Ascending rank: `L1` (3) is stronger than `L3` (1).
    pub const fn rank(self) -> u8 {
        match self {
            Self::L1 => 3,
            Self::L2 => 2,
            Self::L3 => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|authority| authority.as_str() == value)
    }

    pub const fn is_stronger_than(self, other: Self) -> bool {
        self.rank() > other.rank()
    }
}

impl PartialOrd for ContextAuthority {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ContextAuthority {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl std::fmt::Display for ContextAuthority {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// P16.1: where one evidence unit came from, in fixed precedence order.
///
/// ```text
/// runtime verification > compiler/LSP > source/AST
///     > static relation > architecture inference > LLM inference
/// ```
///
/// The first three are source truth (`L1`), static relations are `L2`, and
/// architecture/LLM interpretations are `L3`. Adding a variant here forces a
/// decision about its level: the match below will not compile without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContextEvidenceSource {
    /// Runtime or deterministic verification outcome.
    RuntimeVerification,
    /// Compiler/LSP diagnostics.
    CompilerLsp,
    /// Source text / AST facts.
    SourceAst,
    /// Statically resolved relation (import, call, test link).
    StaticRelation,
    /// Architecture inference derived from deterministic evidence.
    ArchitectureInference,
    /// LLM interpretation accepted with supporting evidence.
    LlmInference,
}

impl ContextEvidenceSource {
    pub const ALL: [Self; 6] = [
        Self::RuntimeVerification,
        Self::CompilerLsp,
        Self::SourceAst,
        Self::StaticRelation,
        Self::ArchitectureInference,
        Self::LlmInference,
    ];

    /// Ascending precedence rank: runtime verification (6) is strongest.
    pub const fn rank(self) -> u8 {
        match self {
            Self::RuntimeVerification => 6,
            Self::CompilerLsp => 5,
            Self::SourceAst => 4,
            Self::StaticRelation => 3,
            Self::ArchitectureInference => 2,
            Self::LlmInference => 1,
        }
    }

    /// The one authority this source belongs to. This is the only place the
    /// source -> level mapping is written; `ContextEvidence::authority` is a
    /// copy of it.
    pub const fn authority(self) -> ContextAuthority {
        match self {
            Self::RuntimeVerification | Self::CompilerLsp | Self::SourceAst => ContextAuthority::L1,
            Self::StaticRelation => ContextAuthority::L2,
            Self::ArchitectureInference | Self::LlmInference => ContextAuthority::L3,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RuntimeVerification => "runtime_verification",
            Self::CompilerLsp => "compiler_lsp",
            Self::SourceAst => "source_ast",
            Self::StaticRelation => "static_relation",
            Self::ArchitectureInference => "architecture_inference",
            Self::LlmInference => "llm_inference",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|source| source.as_str() == value)
    }
}

impl PartialOrd for ContextEvidenceSource {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ContextEvidenceSource {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl std::fmt::Display for ContextEvidenceSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The invariant the audit found unenforced: `ContextEvidence.authority`
    /// is documented as "must agree with the fixed authority of `source`", but
    /// nothing in this crate said what that mapping *is*. It lived as prose in
    /// a port file. These tests pin it.
    #[test]
    fn source_precedence_is_a_total_order() {
        for source in ContextEvidenceSource::ALL {
            let strictly_weaker = ContextEvidenceSource::ALL
                .iter()
                .filter(|other| source.rank() > other.rank())
                .count();
            // Ranks run 1..=ALL.len() with the strongest at ALL.len(), so a
            // source sitting above N weaker ones has rank N+1. Equal ranks
            // would break the ordering, which is what this catches.
            assert_eq!(
                source.rank() as usize,
                strictly_weaker + 1,
                "{source} collides with another source on precedence rank"
            );
        }
    }

    #[test]
    fn source_authority_mapping_is_l1_l2_l3() {
        for source in ContextEvidenceSource::ALL {
            let authority = source.authority();
            match source {
                ContextEvidenceSource::RuntimeVerification
                | ContextEvidenceSource::CompilerLsp
                | ContextEvidenceSource::SourceAst => {
                    assert_eq!(authority, ContextAuthority::L1, "{source} is source truth")
                }
                ContextEvidenceSource::StaticRelation => {
                    assert_eq!(authority, ContextAuthority::L2, "{source} is a relation")
                }
                ContextEvidenceSource::ArchitectureInference
                | ContextEvidenceSource::LlmInference => {
                    assert_eq!(authority, ContextAuthority::L3, "{source} is inference")
                }
            }
        }
    }

    #[test]
    fn l1_is_stronger_than_l2_and_l3() {
        assert!(ContextAuthority::L1.is_stronger_than(ContextAuthority::L2));
        assert!(ContextAuthority::L2.is_stronger_than(ContextAuthority::L3));
        assert!(ContextAuthority::L1 > ContextAuthority::L3);
        assert!(!ContextAuthority::L3.is_stronger_than(ContextAuthority::L1));
    }

    #[test]
    fn labels_roundtrip() {
        for source in ContextEvidenceSource::ALL {
            assert_eq!(ContextEvidenceSource::parse(source.as_str()), Some(source));
        }
        for authority in ContextAuthority::ALL {
            assert_eq!(ContextAuthority::parse(authority.as_str()), Some(authority));
        }
        assert_eq!(ContextEvidenceSource::parse("README"), None);
        assert_eq!(ContextAuthority::parse("l1"), None);
    }
}
