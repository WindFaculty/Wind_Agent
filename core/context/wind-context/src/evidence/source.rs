//! P16.1 evidence source: where one unit of evidence came from.

use super::Authority;
use std::cmp::Ordering;
use std::fmt;

/// Where one evidence unit came from (P16.1).
///
/// The declaration order is the fixed precedence order:
///
/// ```text
/// runtime verification > compiler/LSP > source/AST
///     > static relation > architecture inference > LLM inference
/// ```
///
/// The first three are source truth (`L1`), static relations are `L2`, and
/// architecture/LLM interpretations are `L3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceSource {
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

impl EvidenceSource {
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

    /// The intelligence authority this source belongs to.
    pub const fn authority(self) -> Authority {
        match self {
            Self::RuntimeVerification | Self::CompilerLsp | Self::SourceAst => Authority::L1,
            Self::StaticRelation => Authority::L2,
            Self::ArchitectureInference | Self::LlmInference => Authority::L3,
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

impl PartialOrd for EvidenceSource {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EvidenceSource {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl fmt::Display for EvidenceSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_is_fixed() {
        assert!(EvidenceSource::RuntimeVerification > EvidenceSource::CompilerLsp);
        assert!(EvidenceSource::CompilerLsp > EvidenceSource::SourceAst);
        assert!(EvidenceSource::SourceAst > EvidenceSource::StaticRelation);
        assert!(EvidenceSource::StaticRelation > EvidenceSource::ArchitectureInference);
        assert!(EvidenceSource::ArchitectureInference > EvidenceSource::LlmInference);
    }

    #[test]
    fn sources_map_to_intelligence_levels() {
        assert_eq!(EvidenceSource::SourceAst.authority(), Authority::L1);
        assert_eq!(EvidenceSource::CompilerLsp.authority(), Authority::L1);
        assert_eq!(
            EvidenceSource::RuntimeVerification.authority(),
            Authority::L1
        );
        assert_eq!(EvidenceSource::StaticRelation.authority(), Authority::L2);
        assert_eq!(
            EvidenceSource::ArchitectureInference.authority(),
            Authority::L3
        );
        assert_eq!(EvidenceSource::LlmInference.authority(), Authority::L3);
    }

    #[test]
    fn labels_roundtrip() {
        for source in EvidenceSource::ALL {
            assert_eq!(EvidenceSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(EvidenceSource::parse("README"), None);
    }
}
