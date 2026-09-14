//! Deterministic index snapshot (P17.6). A snapshot is canonical: every list
//! is sorted and deduplicated by an explicit key, so two builds from the same
//! facts compare equal regardless of discovery order.

use crate::domain::{
    ConfigRecord, DocumentationRecord, Edge, FileRecord, ImportRecord, PackageRecord, SymbolId,
    SymbolRecord, TestRecord,
};

/// Raw parts a snapshot is assembled from; the constructor canonicalizes.
#[derive(Debug, Clone, Default)]
pub struct SnapshotParts {
    pub files: Vec<FileRecord>,
    pub symbols: Vec<SymbolRecord>,
    pub imports: Vec<ImportRecord>,
    pub tests: Vec<TestRecord>,
    pub configs: Vec<ConfigRecord>,
    pub documentation: Vec<DocumentationRecord>,
    pub packages: Vec<PackageRecord>,
    pub edges: Vec<Edge>,
}

/// One immutable view of the workspace index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexSnapshot {
    files: Vec<FileRecord>,
    symbols: Vec<SymbolRecord>,
    imports: Vec<ImportRecord>,
    tests: Vec<TestRecord>,
    configs: Vec<ConfigRecord>,
    documentation: Vec<DocumentationRecord>,
    packages: Vec<PackageRecord>,
    edges: Vec<Edge>,
}

impl IndexSnapshot {
    pub fn new(parts: SnapshotParts) -> Self {
        let SnapshotParts {
            mut files,
            mut symbols,
            mut imports,
            mut tests,
            mut configs,
            mut documentation,
            mut packages,
            mut edges,
        } = parts;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup();
        symbols.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_range.start.cmp(&b.line_range.start))
                .then_with(|| a.byte_range.start.cmp(&b.byte_range.start))
                .then_with(|| a.symbol_id.cmp(&b.symbol_id))
        });
        symbols.dedup();
        imports.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.target.cmp(&b.target))
                .then_with(|| a.resolved.cmp(&b.resolved))
        });
        imports.dedup();
        tests.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.name.cmp(&b.name))
        });
        tests.dedup();
        configs.sort_by(|a, b| a.path.cmp(&b.path));
        configs.dedup();
        documentation.sort_by(|a, b| a.path.cmp(&b.path));
        documentation.dedup();
        packages.sort_by(|a, b| a.manifest_path.cmp(&b.manifest_path));
        packages.dedup();
        edges.sort_by_key(Edge::sort_key);
        edges.dedup();
        Self {
            files,
            symbols,
            imports,
            tests,
            configs,
            documentation,
            packages,
            edges,
        }
    }

    pub fn files(&self) -> &[FileRecord] {
        &self.files
    }

    pub fn symbols(&self) -> &[SymbolRecord] {
        &self.symbols
    }

    pub fn imports(&self) -> &[ImportRecord] {
        &self.imports
    }

    pub fn tests(&self) -> &[TestRecord] {
        &self.tests
    }

    pub fn configs(&self) -> &[ConfigRecord] {
        &self.configs
    }

    pub fn documentation(&self) -> &[DocumentationRecord] {
        &self.documentation
    }

    pub fn packages(&self) -> &[PackageRecord] {
        &self.packages
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.symbols.is_empty() && self.edges.is_empty()
    }

    pub fn file(&self, path: &str) -> Option<&FileRecord> {
        let path = crate::language::normalize_path(path);
        self.files.iter().find(|file| file.path == path)
    }

    pub fn symbol(&self, symbol_id: &SymbolId) -> Option<&SymbolRecord> {
        self.symbols
            .iter()
            .find(|symbol| &symbol.symbol_id == symbol_id)
    }

    pub fn symbols_in_file(&self, path: &str) -> Vec<&SymbolRecord> {
        let path = crate::language::normalize_path(path);
        self.symbols
            .iter()
            .filter(|symbol| symbol.path == path)
            .collect()
    }
}

/// What changed between two snapshots. Deterministic order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    pub added_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub changed_files: Vec<String>,
    pub added_symbols: Vec<SymbolId>,
    pub removed_symbols: Vec<SymbolId>,
}

impl SnapshotDiff {
    pub fn is_empty(&self) -> bool {
        self.added_files.is_empty()
            && self.removed_files.is_empty()
            && self.changed_files.is_empty()
            && self.added_symbols.is_empty()
            && self.removed_symbols.is_empty()
    }
}

pub fn diff(old: &IndexSnapshot, new: &IndexSnapshot) -> SnapshotDiff {
    let mut result = SnapshotDiff::default();
    for file in new.files() {
        match old.file(&file.path) {
            None => result.added_files.push(file.path.clone()),
            Some(previous) if previous.content_hash != file.content_hash => {
                result.changed_files.push(file.path.clone())
            }
            Some(_) => {}
        }
    }
    for file in old.files() {
        if new.file(&file.path).is_none() {
            result.removed_files.push(file.path.clone());
        }
    }
    for symbol in new.symbols() {
        if old.symbol(&symbol.symbol_id).is_none() {
            result.added_symbols.push(symbol.symbol_id.clone());
        }
    }
    for symbol in old.symbols() {
        if new.symbol(&symbol.symbol_id).is_none() {
            result.removed_symbols.push(symbol.symbol_id.clone());
        }
    }
    result.added_files.sort();
    result.removed_files.sort();
    result.changed_files.sort();
    result.added_symbols.sort();
    result.removed_symbols.sort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        ByteRange, ContentHash, FactOrigin, LineRange, ParseStatus, SymbolId, SymbolKind,
        Visibility,
    };
    use crate::language::Language;

    fn file(path: &str, hash: &str) -> FileRecord {
        FileRecord {
            path: path.to_string(),
            language: Some(Language::Rust),
            content_hash: ContentHash::new(hash).unwrap(),
            size: 10,
            modified_fingerprint: "0".to_string(),
            parse_status: ParseStatus::Parsed,
            origin: FactOrigin::Source,
        }
    }

    fn symbol(path: &str, name: &str) -> SymbolRecord {
        SymbolRecord {
            symbol_id: SymbolId::derive(path, name, SymbolKind::Function),
            kind: SymbolKind::Function,
            name: name.to_string(),
            qualified_name: name.to_string(),
            path: path.to_string(),
            byte_range: ByteRange::new(0, 10).unwrap(),
            line_range: LineRange::new(1, 1).unwrap(),
            signature: format!("fn {name}()"),
            parent: None,
            visibility: Visibility::Private,
            origin: FactOrigin::Source,
        }
    }

    #[test]
    fn discovery_order_does_not_change_the_snapshot() {
        let first = IndexSnapshot::new(SnapshotParts {
            files: vec![file("b.rs", "h2"), file("a.rs", "h1")],
            symbols: vec![symbol("b.rs", "z"), symbol("a.rs", "a")],
            ..SnapshotParts::default()
        });
        let second = IndexSnapshot::new(SnapshotParts {
            files: vec![file("a.rs", "h1"), file("b.rs", "h2")],
            symbols: vec![symbol("a.rs", "a"), symbol("b.rs", "z")],
            ..SnapshotParts::default()
        });
        assert_eq!(first, second);
        assert_eq!(
            first
                .files()
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.rs", "b.rs"]
        );
    }

    #[test]
    fn diff_reports_file_and_symbol_changes() {
        let old = IndexSnapshot::new(SnapshotParts {
            files: vec![file("a.rs", "h1"), file("b.rs", "h1")],
            symbols: vec![symbol("a.rs", "old_name")],
            ..SnapshotParts::default()
        });
        let new = IndexSnapshot::new(SnapshotParts {
            files: vec![file("a.rs", "h2"), file("c.rs", "h1")],
            symbols: vec![symbol("a.rs", "new_name")],
            ..SnapshotParts::default()
        });
        let change = diff(&old, &new);
        assert_eq!(change.added_files, vec!["c.rs"]);
        assert_eq!(change.removed_files, vec!["b.rs"]);
        assert_eq!(change.changed_files, vec!["a.rs"]);
        assert_eq!(change.added_symbols.len(), 1);
        assert_eq!(change.removed_symbols.len(), 1);
    }
}
