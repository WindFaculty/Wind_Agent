//! The SQLite-backed index store. Raw per-file facts live here; a corrupt or
//! version-mismatched database is rebuilt deterministically (delete, recreate,
//! re-index).

use crate::intelligence::parser::{CallMention, ImplMention, ModuleDecl, ReferenceMention};
use crate::intelligence::{FileFacts, IntelligenceError};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use wind_code_intelligence::{
    ByteRange, ConfigKind, ConfigRecord, ContentHash, DocumentationKind, DocumentationRecord,
    FactOrigin, FileRecord, ImportRecord, Language, LineRange, PackageRecord, ParseStatus,
    SymbolId, SymbolKind, SymbolRecord, TestKind, TestRecord, Visibility,
};

use super::{INDEX_SCHEMA_VERSION, METADATA_FILE, SCHEMA_VERSION_FILE};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    language TEXT,
    content_hash TEXT NOT NULL,
    size INTEGER NOT NULL,
    modified TEXT NOT NULL,
    parse_status TEXT NOT NULL,
    origin TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS symbols (
    symbol_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    path TEXT NOT NULL,
    byte_start INTEGER NOT NULL,
    byte_end INTEGER NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    signature TEXT NOT NULL,
    parent TEXT,
    visibility TEXT NOT NULL,
    origin TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS symbols_path ON symbols(path);
CREATE INDEX IF NOT EXISTS symbols_name ON symbols(name);
CREATE TABLE IF NOT EXISTS imports (path TEXT NOT NULL, target TEXT NOT NULL, resolved TEXT, line INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS module_decls (path TEXT NOT NULL, name TEXT NOT NULL, line INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tests (path TEXT NOT NULL, name TEXT NOT NULL, qualified_name TEXT NOT NULL, line INTEGER NOT NULL, kind TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS calls (path TEXT NOT NULL, caller TEXT NOT NULL, callee TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS refs (path TEXT NOT NULL, from_symbol TEXT NOT NULL, target TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS impls (path TEXT NOT NULL, type_name TEXT NOT NULL, trait_name TEXT);
CREATE TABLE IF NOT EXISTS configs (path TEXT PRIMARY KEY, kind TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS documentation (path TEXT PRIMARY KEY, kind TEXT NOT NULL, headings TEXT NOT NULL, routing TEXT NOT NULL, routing_rows TEXT NOT NULL, invariants TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS packages (manifest_path TEXT PRIMARY KEY, name TEXT NOT NULL, root TEXT NOT NULL, dependencies TEXT NOT NULL);
"#;

/// One open index database plus its directory.
pub struct IndexStore {
    connection: Connection,
    directory: PathBuf,
}

impl IndexStore {
    /// Open (or deterministically recreate) the index under
    /// `<root>/.wind/intelligence/`. Returns the store and whether the
    /// existing database had to be rebuilt.
    pub fn open(root: &Path) -> Result<(Self, bool), IntelligenceError> {
        let directory = root.join(".wind").join("intelligence");
        fs::create_dir_all(&directory).map_err(io)?;
        let database = directory.join("index.db");

        let (connection, rebuilt) = match open_existing(&database) {
            Some(connection) => (connection, false),
            None => {
                let rebuilt = database.is_file();
                if rebuilt {
                    fs::remove_file(&database).map_err(io)?;
                }
                let connection = Connection::open(&database).map_err(storage)?;
                initialize(&connection)?;
                (connection, rebuilt)
            }
        };
        fs::write(
            directory.join(SCHEMA_VERSION_FILE),
            format!("{INDEX_SCHEMA_VERSION}\n"),
        )
        .map_err(io)?;
        Ok((
            Self {
                connection,
                directory,
            },
            rebuilt,
        ))
    }

    /// Stored content hash per file path.
    pub fn stored_hashes(&self) -> Result<BTreeMap<String, ContentHash>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT path, content_hash FROM files")
            .map_err(storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?;
        let mut hashes = BTreeMap::new();
        for row in rows {
            let (path, hash) = row.map_err(storage)?;
            hashes.insert(path, ContentHash::new(hash).map_err(record)?);
        }
        Ok(hashes)
    }

    pub fn is_empty(&self) -> Result<bool, IntelligenceError> {
        let count: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .map_err(storage)?;
        Ok(count == 0)
    }

    /// (files, symbols) counts for metadata.
    pub fn counts(&self) -> Result<(usize, usize), IntelligenceError> {
        let files: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .map_err(storage)?;
        let symbols: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))
            .map_err(storage)?;
        Ok((files as usize, symbols as usize))
    }

    /// Load every stored file's raw facts, ordered by path.
    pub fn load_facts(&self) -> Result<Vec<FileFacts>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT path, language, content_hash, size, modified, parse_status, origin FROM files ORDER BY path")
            .map_err(storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(storage)?;

        let mut facts = Vec::new();
        for row in rows {
            let (path, language, hash, size, modified, status, origin) = row.map_err(storage)?;
            facts.push(self.load_file(
                &path,
                language.as_deref(),
                &hash,
                size as u64,
                modified,
                &status,
                &origin,
            )?);
        }
        Ok(facts)
    }

    /// Replace raw facts for changed files and drop removed paths atomically.
    pub fn replace_files(
        &mut self,
        facts: &[FileFacts],
        removed: &[String],
    ) -> Result<(), IntelligenceError> {
        let transaction = self.connection.transaction().map_err(storage)?;
        for path in removed {
            delete_path(&transaction, path)?;
        }
        for file in facts {
            delete_path(&transaction, &file.file.path)?;
            insert_facts(&transaction, file)?;
        }
        transaction.commit().map_err(storage)?;
        Ok(())
    }

    /// Write the human-readable metadata marker.
    pub fn write_metadata(
        &self,
        files: usize,
        symbols: usize,
        edges: usize,
        generation: u64,
    ) -> Result<(), IntelligenceError> {
        let metadata = serde_json::json!({
            "schema_version": INDEX_SCHEMA_VERSION,
            "files": files,
            "symbols": symbols,
            "edges": edges,
            "generation": generation,
        });
        fs::write(
            self.directory.join(METADATA_FILE),
            serde_json::to_string_pretty(&metadata).unwrap_or_default(),
        )
        .map_err(io)
    }

    #[allow(clippy::too_many_arguments)]
    fn load_file(
        &self,
        path: &str,
        language: Option<&str>,
        hash: &str,
        size: u64,
        modified: String,
        status: &str,
        origin: &str,
    ) -> Result<FileFacts, IntelligenceError> {
        let language = language
            .map(|language| {
                Language::parse(language).ok_or_else(|| IntelligenceError::Storage {
                    message: format!("stored file {path} has unknown language {language:?}"),
                })
            })
            .transpose()?;
        let file = FileRecord {
            path: path.to_string(),
            language,
            content_hash: ContentHash::new(hash).map_err(record)?,
            size,
            modified_fingerprint: modified,
            parse_status: parse_status(status)?,
            origin: parse_origin(origin)?,
        };
        Ok(FileFacts {
            file,
            symbols: self.symbols_for(path)?,
            imports: self.imports_for(path)?,
            tests: self.tests_for(path)?,
            module_decls: self.module_decls_for(path)?,
            calls: self.calls_for(path)?,
            references: self.references_for(path)?,
            impls: self.impls_for(path)?,
            config: self.config_for(path)?,
            documentation: self.documentation_for(path)?,
            package: self.package_for(path)?,
        })
    }

    fn symbols_for(&self, path: &str) -> Result<Vec<SymbolRecord>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT symbol_id, kind, name, qualified_name, byte_start, byte_end, line_start, line_end, signature, parent, visibility, origin FROM symbols WHERE path = ?1 ORDER BY line_start, byte_start")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                ))
            })
            .map_err(storage)?;
        let mut symbols = Vec::new();
        for row in rows {
            let (
                id,
                kind,
                name,
                qualified_name,
                byte_start,
                byte_end,
                line_start,
                line_end,
                signature,
                parent,
                visibility,
                origin,
            ) = row.map_err(storage)?;
            symbols.push(SymbolRecord {
                symbol_id: SymbolId::new(id).map_err(record)?,
                kind: SymbolKind::parse(&kind)
                    .ok_or_else(|| unknown(path, "symbol kind", &kind))?,
                name,
                qualified_name,
                path: path.to_string(),
                byte_range: ByteRange::new(byte_start as u64, byte_end as u64).map_err(record)?,
                line_range: LineRange::new(line_start as u32, line_end as u32).map_err(record)?,
                signature,
                parent: parent.map(SymbolId::new).transpose().map_err(record)?,
                visibility: parse_visibility(&visibility)?,
                origin: parse_origin(&origin)?,
            });
        }
        Ok(symbols)
    }

    fn imports_for(&self, path: &str) -> Result<Vec<ImportRecord>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT target, resolved, line FROM imports WHERE path = ?1 ORDER BY line")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(storage)?;
        let mut imports = Vec::new();
        for row in rows {
            let (target, resolved, line) = row.map_err(storage)?;
            imports.push(ImportRecord {
                path: path.to_string(),
                target,
                resolved,
                line: line as u32,
            });
        }
        Ok(imports)
    }

    fn tests_for(&self, path: &str) -> Result<Vec<TestRecord>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT name, qualified_name, line, kind FROM tests WHERE path = ?1 ORDER BY line",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(storage)?;
        let mut tests = Vec::new();
        for row in rows {
            let (name, qualified_name, line, kind) = row.map_err(storage)?;
            tests.push(TestRecord {
                path: path.to_string(),
                name,
                qualified_name,
                line: line as u32,
                kind: match kind.as_str() {
                    "unit" => TestKind::Unit,
                    "integration" => TestKind::Integration,
                    other => return Err(unknown(path, "test kind", other)),
                },
            });
        }
        Ok(tests)
    }

    fn module_decls_for(&self, path: &str) -> Result<Vec<ModuleDecl>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT name, line FROM module_decls WHERE path = ?1 ORDER BY line")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(storage)?;
        let mut declarations = Vec::new();
        for row in rows {
            let (name, line) = row.map_err(storage)?;
            declarations.push(ModuleDecl {
                name,
                line: line as u32,
            });
        }
        Ok(declarations)
    }

    fn calls_for(&self, path: &str) -> Result<Vec<CallMention>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT caller, callee FROM calls WHERE path = ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?;
        let mut calls = Vec::new();
        for row in rows {
            let (caller, callee) = row.map_err(storage)?;
            calls.push(CallMention {
                caller: SymbolId::new(caller).map_err(record)?,
                callee,
            });
        }
        Ok(calls)
    }

    fn references_for(&self, path: &str) -> Result<Vec<ReferenceMention>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT from_symbol, target FROM refs WHERE path = ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?;
        let mut references = Vec::new();
        for row in rows {
            let (from, target) = row.map_err(storage)?;
            references.push(ReferenceMention {
                from: SymbolId::new(from).map_err(record)?,
                target,
            });
        }
        Ok(references)
    }

    fn impls_for(&self, path: &str) -> Result<Vec<ImplMention>, IntelligenceError> {
        let mut statement = self
            .connection
            .prepare("SELECT type_name, trait_name FROM impls WHERE path = ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map([path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .map_err(storage)?;
        let mut impls = Vec::new();
        for row in rows {
            let (type_name, trait_name) = row.map_err(storage)?;
            impls.push(ImplMention {
                type_name,
                trait_name,
            });
        }
        Ok(impls)
    }

    fn config_for(&self, path: &str) -> Result<Option<ConfigRecord>, IntelligenceError> {
        let kind: Option<String> = self
            .connection
            .query_row("SELECT kind FROM configs WHERE path = ?1", [path], |row| {
                row.get(0)
            })
            .optional()
            .map_err(storage)?;
        let Some(kind) = kind else {
            return Ok(None);
        };
        let kind = match kind.as_str() {
            "cargo_manifest" => ConfigKind::CargoManifest,
            "other" => ConfigKind::Other,
            other => return Err(unknown(path, "config kind", other)),
        };
        Ok(Some(ConfigRecord {
            path: path.to_string(),
            kind,
        }))
    }

    fn documentation_for(
        &self,
        path: &str,
    ) -> Result<Option<DocumentationRecord>, IntelligenceError> {
        let row: Option<(String, String, String, String, String)> = self
            .connection
            .query_row(
                "SELECT kind, headings, routing, routing_rows, invariants FROM documentation WHERE path = ?1",
                [path],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        let Some((kind, headings, routing, routing_rows, invariants)) = row else {
            return Ok(None);
        };
        let kind = match kind.as_str() {
            "readme" => DocumentationKind::Readme,
            "architecture" => DocumentationKind::Architecture,
            "other" => DocumentationKind::Other,
            other => return Err(unknown(path, "documentation kind", other)),
        };
        Ok(Some(DocumentationRecord {
            path: path.to_string(),
            kind,
            headings: serde_json::from_str(&headings).unwrap_or_default(),
            routing_targets: serde_json::from_str(&routing).unwrap_or_default(),
            routing_rows: serde_json::from_str(&routing_rows).unwrap_or_default(),
            invariants: serde_json::from_str(&invariants).unwrap_or_default(),
        }))
    }

    fn package_for(&self, path: &str) -> Result<Option<PackageRecord>, IntelligenceError> {
        let row: Option<(String, String, String)> = self
            .connection
            .query_row(
                "SELECT name, root, dependencies FROM packages WHERE manifest_path = ?1",
                [path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(storage)?;
        let Some((name, root, dependencies)) = row else {
            return Ok(None);
        };
        Ok(Some(PackageRecord {
            name,
            manifest_path: path.to_string(),
            root,
            dependencies: serde_json::from_str(&dependencies).unwrap_or_default(),
        }))
    }
}

fn open_existing(database: &Path) -> Option<Connection> {
    if !database.is_file() {
        return None;
    }
    let connection = Connection::open(database).ok()?;
    let check: String = connection
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .ok()?;
    if check != "ok" {
        return None;
    }
    let version: Option<String> = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .ok()?;
    if version.as_deref() != Some(&INDEX_SCHEMA_VERSION.to_string()) {
        return None;
    }
    Some(connection)
}

fn initialize(connection: &Connection) -> Result<(), IntelligenceError> {
    connection.execute_batch(SCHEMA).map_err(storage)?;
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![INDEX_SCHEMA_VERSION.to_string()],
        )
        .map_err(storage)?;
    Ok(())
}

fn delete_path(connection: &Connection, path: &str) -> Result<(), IntelligenceError> {
    for table in [
        "files",
        "symbols",
        "imports",
        "module_decls",
        "tests",
        "calls",
        "refs",
        "impls",
        "configs",
        "documentation",
    ] {
        connection
            .execute(&format!("DELETE FROM {table} WHERE path = ?1"), [path])
            .map_err(storage)?;
    }
    connection
        .execute("DELETE FROM packages WHERE manifest_path = ?1", [path])
        .map_err(storage)?;
    Ok(())
}

fn insert_facts(connection: &Connection, facts: &FileFacts) -> Result<(), IntelligenceError> {
    let file = &facts.file;
    connection
        .execute(
            "INSERT OR REPLACE INTO files (path, language, content_hash, size, modified, parse_status, origin) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                file.path,
                file.language.map(Language::as_str),
                file.content_hash.as_str(),
                file.size as i64,
                file.modified_fingerprint,
                file.parse_status.as_str(),
                file.origin.as_str(),
            ],
        )
        .map_err(storage)?;
    for symbol in &facts.symbols {
        connection
            .execute(
                "INSERT OR REPLACE INTO symbols (symbol_id, kind, name, qualified_name, path, byte_start, byte_end, line_start, line_end, signature, parent, visibility, origin) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    symbol.symbol_id.as_str(),
                    symbol.kind.as_str(),
                    symbol.name,
                    symbol.qualified_name,
                    symbol.path,
                    symbol.byte_range.start as i64,
                    symbol.byte_range.end as i64,
                    symbol.line_range.start as i64,
                    symbol.line_range.end as i64,
                    symbol.signature,
                    symbol.parent.as_ref().map(SymbolId::as_str),
                    symbol.visibility.as_str(),
                    symbol.origin.as_str(),
                ],
            )
            .map_err(storage)?;
    }
    for import in &facts.imports {
        connection
            .execute(
                "INSERT INTO imports (path, target, resolved, line) VALUES (?1, ?2, ?3, ?4)",
                params![
                    import.path,
                    import.target,
                    import.resolved,
                    import.line as i64
                ],
            )
            .map_err(storage)?;
    }
    for declaration in &facts.module_decls {
        connection
            .execute(
                "INSERT INTO module_decls (path, name, line) VALUES (?1, ?2, ?3)",
                params![file.path, declaration.name, declaration.line as i64],
            )
            .map_err(storage)?;
    }
    for test in &facts.tests {
        connection
            .execute(
                "INSERT INTO tests (path, name, qualified_name, line, kind) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![test.path, test.name, test.qualified_name, test.line as i64, test.kind.as_str()],
            )
            .map_err(storage)?;
    }
    for call in &facts.calls {
        connection
            .execute(
                "INSERT INTO calls (path, caller, callee) VALUES (?1, ?2, ?3)",
                params![file.path, call.caller.as_str(), call.callee],
            )
            .map_err(storage)?;
    }
    for reference in &facts.references {
        connection
            .execute(
                "INSERT INTO refs (path, from_symbol, target) VALUES (?1, ?2, ?3)",
                params![file.path, reference.from.as_str(), reference.target],
            )
            .map_err(storage)?;
    }
    for mention in &facts.impls {
        connection
            .execute(
                "INSERT INTO impls (path, type_name, trait_name) VALUES (?1, ?2, ?3)",
                params![file.path, mention.type_name, mention.trait_name],
            )
            .map_err(storage)?;
    }
    if let Some(config) = &facts.config {
        connection
            .execute(
                "INSERT OR REPLACE INTO configs (path, kind) VALUES (?1, ?2)",
                params![config.path, config.kind.as_str()],
            )
            .map_err(storage)?;
    }
    if let Some(documentation) = &facts.documentation {
        connection
            .execute(
                "INSERT OR REPLACE INTO documentation (path, kind, headings, routing, routing_rows, invariants) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    documentation.path,
                    documentation.kind.as_str(),
                    serde_json::to_string(&documentation.headings).unwrap_or_default(),
                    serde_json::to_string(&documentation.routing_targets).unwrap_or_default(),
                    serde_json::to_string(&documentation.routing_rows).unwrap_or_default(),
                    serde_json::to_string(&documentation.invariants).unwrap_or_default(),
                ],
            )
            .map_err(storage)?;
    }
    if let Some(package) = &facts.package {
        connection
            .execute(
                "INSERT OR REPLACE INTO packages (manifest_path, name, root, dependencies) VALUES (?1, ?2, ?3, ?4)",
                params![
                    package.manifest_path,
                    package.name,
                    package.root,
                    serde_json::to_string(&package.dependencies).unwrap_or_default(),
                ],
            )
            .map_err(storage)?;
    }
    Ok(())
}

fn parse_status(value: &str) -> Result<ParseStatus, IntelligenceError> {
    match value {
        "parsed" => Ok(ParseStatus::Parsed),
        "partial" => Ok(ParseStatus::Partial),
        "failed" => Ok(ParseStatus::Failed),
        "skipped" => Ok(ParseStatus::Skipped),
        other => Err(unknown("index", "parse status", other)),
    }
}

fn parse_origin(value: &str) -> Result<FactOrigin, IntelligenceError> {
    match value {
        "source" => Ok(FactOrigin::Source),
        "config" => Ok(FactOrigin::Config),
        "documentation" => Ok(FactOrigin::Documentation),
        other => Err(unknown("index", "origin", other)),
    }
}

fn parse_visibility(value: &str) -> Result<Visibility, IntelligenceError> {
    match value {
        "public" => Ok(Visibility::Public),
        "crate" => Ok(Visibility::Crate),
        "super" => Ok(Visibility::Super),
        "private" => Ok(Visibility::Private),
        "unknown" => Ok(Visibility::Unknown),
        other => Err(unknown("index", "visibility", other)),
    }
}

fn unknown(scope: &str, what: &str, value: &str) -> IntelligenceError {
    IntelligenceError::Storage {
        message: format!("{scope}: unknown {what} {value:?}"),
    }
}

/// Human-readable index metadata marker (P9 CLI/doctor status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexMetadata {
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
    /// P21 refresh generation; `0` when it was never persisted.
    pub generation: u64,
}

/// Read `<root>/.wind/intelligence/metadata.json` without opening the index
/// database. Returns `None` when the workspace has no built index.
pub fn read_index_metadata(root: &Path) -> Option<IndexMetadata> {
    let path = root.join(".wind").join("intelligence").join(METADATA_FILE);
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(IndexMetadata {
        files: value.get("files")?.as_u64()? as usize,
        symbols: value.get("symbols")?.as_u64()? as usize,
        edges: value.get("edges")?.as_u64()? as usize,
        generation: value
            .get("generation")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    })
}

fn storage(error: rusqlite::Error) -> IntelligenceError {
    IntelligenceError::Storage {
        message: error.to_string(),
    }
}

fn record(error: wind_code_intelligence::RecordError) -> IntelligenceError {
    IntelligenceError::Storage {
        message: error.to_string(),
    }
}

fn io(error: std::io::Error) -> IntelligenceError {
    IntelligenceError::Io {
        message: error.to_string(),
    }
}
