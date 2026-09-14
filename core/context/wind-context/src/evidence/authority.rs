//! P16.1 evidence authority: the fixed intelligence-level ordering.

use std::cmp::Ordering;
use std::fmt;

/// Intelligence authority of one evidence unit (P16.1).
///
/// ```text
/// L1  source / AST / compiler / LSP / runtime verification   (what is true)
/// L2  static relations                                       (what connects)
/// L3  architecture / LLM interpretation                      (what it means)
/// ```
///
/// The order is total and fixed: `L1 > L2 > L3`. A weaker authority can never
/// override a stronger one (P18.6); the strongest authority present on a
/// subject wins and the lower evidence becomes stale/conflicted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Authority {
    /// Source of truth: source/AST, compiler/LSP, runtime verification.
    L1,
    /// Statically resolved relations (imports, calls, test links).
    L2,
    /// Architecture/LLM interpretation on top of deterministic evidence.
    L3,
}

impl Authority {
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

impl PartialOrd for Authority {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Authority {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl fmt::Display for Authority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l1_is_stronger_than_l2_and_l3() {
        assert!(Authority::L1.is_stronger_than(Authority::L2));
        assert!(Authority::L2.is_stronger_than(Authority::L3));
        assert!(Authority::L1 > Authority::L3);
        assert!(!Authority::L3.is_stronger_than(Authority::L1));
    }

    #[test]
    fn parses_the_canonical_labels() {
        assert_eq!(Authority::parse("L1"), Some(Authority::L1));
        assert_eq!(Authority::parse("L3"), Some(Authority::L3));
        assert_eq!(Authority::parse("l1"), None);
        assert_eq!(Authority::parse("raw"), None);
    }
}
