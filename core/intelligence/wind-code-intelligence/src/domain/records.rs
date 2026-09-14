//! L1 fact records (P17.3): files, symbols, imports, tests, configs,
//! documentation and packages. Records are pure data; identity and ordering
//! are deterministic so a snapshot rebuilt from the same inputs compares
//! equal.

use crate::language::Language;
use std::fmt;
use thiserror::Error;

/// Deterministic content hash of one file. The adapter computes it (SHA-256);
/// the domain only carries it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn new(value: impl Into<String>) -> Result<Self, RecordError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(RecordError::EmptyContentHash);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable symbol identity: `{path}#{qualified_name}#{kind}`. A rename changes
/// the id, so the stale symbol disappears on reparse (P17.6).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(String);

impl SymbolId {
    pub fn new(value: impl Into<String>) -> Result<Self, RecordError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(RecordError::EmptySymbolId);
        }
        Ok(Self(value))
    }

    pub fn derive(path: &str, qualified_name: &str, kind: SymbolKind) -> Self {
        Self(format!(
            "{}#{}#{}",
            crate::language::normalize_path(path),
            qualified_name,
            kind.as_str()
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SymbolId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Byte range inside one file (`start` inclusive, `end` exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Result<Self, RecordError> {
        if end < start {
            return Err(RecordError::InvalidRange {
                start,
                end,
                unit: "byte",
            });
        }
        Ok(Self { start, end })
    }
}

/// Line range inside one file (1-based, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

impl LineRange {
    pub fn new(start: u32, end: u32) -> Result<Self, RecordError> {
        if end < start {
            return Err(RecordError::InvalidRange {
                start: u64::from(start),
                end: u64::from(end),
                unit: "line",
            });
        }
        Ok(Self { start, end })
    }
}

/// Parse outcome of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParseStatus {
    Parsed,
    Partial,
    Failed,
    Skipped,
}

impl ParseStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parsed => "parsed",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// Where a fact comes from, in fixed authority order:
/// `Source > Config > Documentation` (P17.7). Architecture documentation
/// facts never outrank source facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FactOrigin {
    Source,
    Config,
    Documentation,
}

impl FactOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Config => "config",
            Self::Documentation => "documentation",
        }
    }

    /// Ascending authority rank: source (3) is strongest.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Source => 3,
            Self::Config => 2,
            Self::Documentation => 1,
        }
    }
}

/// Symbol kinds indexed by P17.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolKind {
    Crate,
    Module,
    Struct,
    Enum,
    Trait,
    Impl,
    Function,
    Const,
    Static,
    TypeAlias,
    Macro,
}

impl SymbolKind {
    pub const ALL: [Self; 11] = [
        Self::Crate,
        Self::Module,
        Self::Struct,
        Self::Enum,
        Self::Trait,
        Self::Impl,
        Self::Function,
        Self::Const,
        Self::Static,
        Self::TypeAlias,
        Self::Macro,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crate => "crate",
            Self::Module => "module",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Function => "function",
            Self::Const => "const",
            Self::Static => "static",
            Self::TypeAlias => "type_alias",
            Self::Macro => "macro",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str() == value)
    }
}

/// Item visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Visibility {
    Public,
    Crate,
    Super,
    Private,
    Unknown,
}

impl Visibility {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Crate => "crate",
            Self::Super => "super",
            Self::Private => "private",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a `pub` / `pub(crate)` / `pub(super)` modifier text.
    pub fn parse(modifier: Option<&str>) -> Self {
        let Some(modifier) = modifier else {
            return Self::Private;
        };
        let modifier = modifier.replace(' ', "");
        if modifier == "pub" {
            Self::Public
        } else if modifier == "pub(crate)" {
            Self::Crate
        } else if modifier.starts_with("pub(super)") || modifier.starts_with("pub(self)") {
            Self::Super
        } else if modifier.starts_with("pub(in") {
            Self::Crate
        } else {
            Self::Unknown
        }
    }
}

/// One indexed source file (P17.3 file record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    pub path: String,
    /// `None` for config/documentation files.
    pub language: Option<Language>,
    pub content_hash: ContentHash,
    pub size: u64,
    /// Adapter-provided modified fingerprint (informational only; hash decides
    /// invalidation, P17.4).
    pub modified_fingerprint: String,
    pub parse_status: ParseStatus,
    pub origin: FactOrigin,
}

/// One indexed symbol (P17.3 symbol record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRecord {
    pub symbol_id: SymbolId,
    pub kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub path: String,
    pub byte_range: ByteRange,
    pub line_range: LineRange,
    pub signature: String,
    pub parent: Option<SymbolId>,
    pub visibility: Visibility,
    pub origin: FactOrigin,
}

/// One import declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRecord {
    pub path: String,
    /// Raw target text (`crate::a::b`, `std::collections::HashMap`).
    pub target: String,
    /// Resolved file path when the adapter could resolve it.
    pub resolved: Option<String>,
    pub line: u32,
}

/// Unit vs integration test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TestKind {
    Unit,
    Integration,
}

impl TestKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Integration => "integration",
        }
    }
}

/// One test function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRecord {
    pub path: String,
    pub name: String,
    pub qualified_name: String,
    pub line: u32,
    pub kind: TestKind,
}

/// Package manifest kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConfigKind {
    CargoManifest,
    Other,
}

impl ConfigKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CargoManifest => "cargo_manifest",
            Self::Other => "other",
        }
    }
}

/// One indexed configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRecord {
    pub path: String,
    pub kind: ConfigKind,
}

/// Documentation kinds (P17.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocumentationKind {
    Readme,
    Architecture,
    Other,
}

impl DocumentationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Readme => "readme",
            Self::Architecture => "architecture",
            Self::Other => "other",
        }
    }
}

/// One row of an `IF YOU NEED TO CHANGE` routing table: the label that names
/// the responsibility plus its backticked targets. L3 derives a
/// `Responsibility` from exactly this pair (P18.4). Serialized only by the
/// index adapter; it is a plain fact record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RoutingRowRecord {
    pub label: String,
    pub targets: Vec<String>,
}

/// One indexed documentation file. `routing_targets` are the backticked
/// targets of the `IF YOU NEED TO CHANGE` routing table, when present;
/// `routing_rows` keeps the label/target pairing and `invariants` the list
/// items under an `Invariants` heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentationRecord {
    pub path: String,
    pub kind: DocumentationKind,
    pub headings: Vec<String>,
    pub routing_targets: Vec<String>,
    pub routing_rows: Vec<RoutingRowRecord>,
    pub invariants: Vec<String>,
}

/// One workspace package (Cargo package).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRecord {
    pub name: String,
    pub manifest_path: String,
    /// Package root directory, `/`-normalized, relative to the workspace.
    pub root: String,
    /// Declared dependency names (package facts, not resolved edges).
    pub dependencies: Vec<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RecordError {
    #[error("content hash must not be empty")]
    EmptyContentHash,
    #[error("symbol id must not be empty")]
    EmptySymbolId,
    #[error("invalid {unit} range: end {end} precedes start {start}")]
    InvalidRange {
        start: u64,
        end: u64,
        unit: &'static str,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_ids_are_deterministic_and_path_normalized() {
        let id = SymbolId::derive("a\\b.rs", "Loop::run", SymbolKind::Function);
        assert_eq!(id.as_str(), "a/b.rs#Loop::run#function");
    }

    #[test]
    fn visibility_parses_modifiers() {
        assert_eq!(Visibility::parse(None), Visibility::Private);
        assert_eq!(Visibility::parse(Some("pub")), Visibility::Public);
        assert_eq!(Visibility::parse(Some("pub(crate)")), Visibility::Crate);
        assert_eq!(Visibility::parse(Some("pub (super)")), Visibility::Super);
        assert_eq!(
            Visibility::parse(Some("pub(in crate::a)")),
            Visibility::Crate
        );
    }

    #[test]
    fn origin_authority_is_fixed() {
        assert!(FactOrigin::Source.rank() > FactOrigin::Config.rank());
        assert!(FactOrigin::Config.rank() > FactOrigin::Documentation.rank());
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        assert!(ByteRange::new(4, 2).is_err());
        assert!(LineRange::new(9, 2).is_err());
        assert!(ByteRange::new(2, 4).is_ok());
    }
}
