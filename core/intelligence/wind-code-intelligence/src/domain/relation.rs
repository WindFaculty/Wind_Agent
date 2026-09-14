//! L2 relation vocabulary (P17.5): edges between files, symbols, packages and
//! external names. Edges are canonicalized by the snapshot so a rebuild from
//! the same facts is deterministic.

use crate::domain::SymbolId;

/// The relation kinds the graph understands.
///
/// Direction conventions:
/// * `TestedBy` goes from the tested node to the test node;
/// * `Implements` goes from the implementing type to the trait;
/// * `Calls`/`References` go from the referring symbol to the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RelationKind {
    Defines,
    Contains,
    Imports,
    Implements,
    References,
    Calls,
    TestedBy,
    DependsOn,
}

impl RelationKind {
    pub const ALL: [Self; 8] = [
        Self::Defines,
        Self::Contains,
        Self::Imports,
        Self::Implements,
        Self::References,
        Self::Calls,
        Self::TestedBy,
        Self::DependsOn,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Defines => "defines",
            Self::Contains => "contains",
            Self::Imports => "imports",
            Self::Implements => "implements",
            Self::References => "references",
            Self::Calls => "calls",
            Self::TestedBy => "tested_by",
            Self::DependsOn => "depends_on",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str() == value)
    }

    /// Deterministic ordering rank for canonical edge lists.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Defines => 0,
            Self::Contains => 1,
            Self::Imports => 2,
            Self::Implements => 3,
            Self::References => 4,
            Self::Calls => 5,
            Self::TestedBy => 6,
            Self::DependsOn => 7,
        }
    }
}

/// One endpoint of a relation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeRef {
    File(String),
    Symbol(SymbolId),
    Package(String),
    /// A name the index could not resolve inside the workspace.
    External(String),
}

impl NodeRef {
    pub fn file(path: impl Into<String>) -> Self {
        Self::File(crate::language::normalize_path(&path.into()))
    }

    pub fn symbol(id: SymbolId) -> Self {
        Self::Symbol(id)
    }

    pub fn package(name: impl Into<String>) -> Self {
        Self::Package(name.into())
    }

    pub fn external(name: impl Into<String>) -> Self {
        Self::External(name.into())
    }

    /// Stable key used for ordering and persistence.
    pub fn key(&self) -> String {
        match self {
            Self::File(path) => format!("file:{path}"),
            Self::Symbol(id) => format!("symbol:{}", id.as_str()),
            Self::Package(name) => format!("package:{name}"),
            Self::External(name) => format!("external:{name}"),
        }
    }

    pub const fn is_symbol(&self) -> bool {
        matches!(self, Self::Symbol(_))
    }

    pub fn as_symbol(&self) -> Option<&SymbolId> {
        match self {
            Self::Symbol(id) => Some(id),
            _ => None,
        }
    }

    pub fn as_file(&self) -> Option<&str> {
        match self {
            Self::File(path) => Some(path),
            _ => None,
        }
    }
}

impl PartialOrd for NodeRef {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NodeRef {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn variant_rank(node: &NodeRef) -> u8 {
            match node {
                NodeRef::File(_) => 0,
                NodeRef::Symbol(_) => 1,
                NodeRef::Package(_) => 2,
                NodeRef::External(_) => 3,
            }
        }
        variant_rank(self)
            .cmp(&variant_rank(other))
            .then_with(|| self.key().cmp(&other.key()))
    }
}

/// One directed relation edge.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Edge {
    from: NodeRef,
    to: NodeRef,
    kind: RelationKind,
}

impl Edge {
    pub fn new(from: NodeRef, kind: RelationKind, to: NodeRef) -> Self {
        Self { from, to, kind }
    }

    pub fn from(&self) -> &NodeRef {
        &self.from
    }

    pub fn to(&self) -> &NodeRef {
        &self.to
    }

    pub fn kind(&self) -> RelationKind {
        self.kind
    }

    /// Canonical sort key: kind, then endpoints.
    pub fn sort_key(&self) -> (u8, String, String) {
        (self.kind.rank(), self.from.key(), self.to.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SymbolKind;

    #[test]
    fn node_refs_normalize_files_and_order_deterministically() {
        let file = NodeRef::file("a\\b.rs");
        assert_eq!(file.as_file(), Some("a/b.rs"));
        let symbol = NodeRef::symbol(SymbolId::derive("a.rs", "foo", SymbolKind::Function));
        assert!(file < symbol, "files order before symbols");
        assert_eq!(NodeRef::external("std::io").key(), "external:std::io");
    }

    #[test]
    fn relation_labels_roundtrip() {
        for kind in RelationKind::ALL {
            assert_eq!(RelationKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(RelationKind::parse("owns"), None);
    }
}
