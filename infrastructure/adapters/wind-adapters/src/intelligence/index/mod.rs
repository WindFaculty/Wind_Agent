//! P17.6 incremental indexing: scan by content hash, re-parse only changed
//! files, resolve relations in memory. Nothing in the index depends on mtimes
//! or git state, so a dirty workspace is indexed exactly as it is.

mod resolver;

pub use resolver::resolve_snapshot;

use crate::intelligence::parser::{self, ParsedFile};
use crate::intelligence::persistence::IndexStore;
use crate::intelligence::workspace::{self, ScannedFile, ScannedKind};
use crate::intelligence::{FileFacts, IntelligenceError};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use wind_code_intelligence::{
    CodeIndex, CodeIntelligencePort, ConfigRecord, FactOrigin, FileRecord, IndexReport, ParseStatus,
};

/// The composition-facing intelligence service for one workspace root.
pub struct WorkspaceIntelligence {
    root: PathBuf,
    store: Mutex<IndexStore>,
    index: RwLock<Arc<CodeIndex>>,
    rebuilt_on_open: AtomicBool,
    /// P21: bumped on every successful refresh. Adapters that derive a
    /// planning view over the index cache it against this generation, so a
    /// rebuild never serves stale architecture.
    generation: AtomicU64,
}

impl WorkspaceIntelligence {
    /// Open the workspace index. Stored facts are loaded and resolved without
    /// re-parsing anything; a missing/corrupt index starts empty and the next
    /// [`Self::refresh`] performs a deterministic full build.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, IntelligenceError> {
        let root = root.as_ref().to_path_buf();
        let (store, rebuilt) = IndexStore::open(&root)?;
        let facts = store.load_facts()?;
        let snapshot = resolve_snapshot(&facts);
        // P21/P9: continue the persisted generation counter so a restart never
        // rewinds what `wind doctor` and the CLI status report.
        let generation = crate::intelligence::persistence::read_index_metadata(&root)
            .map(|metadata| metadata.generation)
            .unwrap_or(0);
        Ok(Self {
            root,
            store: Mutex::new(store),
            index: RwLock::new(Arc::new(CodeIndex::new(snapshot))),
            rebuilt_on_open: AtomicBool::new(rebuilt),
            generation: AtomicU64::new(generation),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// P21: monotonic revision of the index. Every successful refresh bumps
    /// it; derived planning views are valid only for one generation.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// P31: whether the loaded index holds no files. Startup uses this to skip
    /// the full workspace scan when a persisted index already exists; a
    /// poisoned lock is treated as empty so the caller falls back to a refresh.
    pub fn is_empty(&self) -> bool {
        self.index
            .read()
            .map(|idx| idx.snapshot().files().is_empty())
            .unwrap_or(true)
    }

    /// Refresh the index incrementally. Only files whose content hash changed
    /// are re-parsed; deleted files are dropped.
    pub fn refresh(&self) -> Result<IndexReport, IntelligenceError> {
        self.refresh_scope(None)
    }

    fn refresh_scope(&self, paths: Option<&[String]>) -> Result<IndexReport, IntelligenceError> {
        workspace::ensure_wind_excluded(&self.root)?;
        let scanned = match paths {
            Some(paths) => workspace::scan_changed(&self.root, paths)?,
            None => workspace::scan_workspace(&self.root)?,
        };
        let mut store = self
            .store
            .lock()
            .map_err(|_| unavailable("index store lock"))?;
        let stored = store.stored_hashes()?;
        let was_empty = store.is_empty()?;
        let rebuilt = self.rebuilt_on_open.swap(false, Ordering::SeqCst);

        let mut parsed_facts = Vec::new();
        let mut parsed = 0usize;
        let mut reused = 0usize;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for file in &scanned {
            seen.insert(file.path.clone());
            if stored
                .get(&file.path)
                .is_some_and(|hash| hash == &file.content_hash)
            {
                reused += 1;
                continue;
            }
            parsed += 1;
            parsed_facts.push(parse_scanned(file)?);
        }
        let removed: Vec<String> = stored
            .keys()
            .filter(|path| {
                !seen.contains(path.as_str())
                    && paths.is_none_or(|changed| {
                        changed.iter().any(|item| item.replace('\\', "/") == **path)
                    })
            })
            .cloned()
            .collect();

        store.replace_files(&parsed_facts, &removed)?;
        let facts = store.load_facts()?;
        let snapshot = resolve_snapshot(&facts);
        let symbols = snapshot.symbols().len();
        let edges = snapshot.edges().len();
        let file_count = snapshot.files().len();
        {
            let mut index = self.index.write().map_err(|_| unavailable("index lock"))?;
            *index = Arc::new(CodeIndex::new(snapshot));
        }
        // P21: invalidate every derived planning view, then persist the new
        // generation for cross-process status reporting.
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        store.write_metadata(file_count, symbols, edges, generation)?;

        Ok(IndexReport {
            scanned: scanned.len(),
            parsed,
            reused,
            removed: removed.len(),
            symbols,
            edges,
            full_rebuild: rebuilt || (was_empty && parsed > 0),
        })
    }
}

impl CodeIntelligencePort for WorkspaceIntelligence {
    fn index(&self) -> Result<Arc<CodeIndex>, IntelligenceError> {
        self.index
            .read()
            .map(|index| index.clone())
            .map_err(|_| unavailable("index lock"))
    }

    fn refresh(&self) -> Result<IndexReport, IntelligenceError> {
        WorkspaceIntelligence::refresh(self)
    }

    fn refresh_changed(&self, paths: &[String]) -> Result<IndexReport, IntelligenceError> {
        if self.is_empty()
            || paths
                .iter()
                .any(|path| path == ".windignore" || self.root.join(path).is_dir())
        {
            return self.refresh();
        }
        self.refresh_scope(Some(paths))
    }
}

fn parse_scanned(file: &ScannedFile) -> Result<FileFacts, IntelligenceError> {
    let mut parsed = ParsedFile::default();
    let mut parse_status = file.initial_parse_status();
    let mut config = None;
    let mut documentation = None;
    let mut package = None;
    let mut language = None;

    match file.kind {
        ScannedKind::Source(source_language) => {
            language = Some(source_language);
            if let Some(content) = &file.content {
                match parser::parse_source(&file.path, source_language, content) {
                    Some(result) => {
                        parse_status = result.parse_status;
                        parsed = result;
                    }
                    None => parse_status = ParseStatus::Skipped,
                }
            }
        }
        ScannedKind::Config(kind) => {
            config = Some(ConfigRecord {
                path: file.path.clone(),
                kind,
            });
            if let Some(content) = &file.content {
                package = parser::manifest::parse_cargo_manifest(&file.path, content).package;
                parse_status = ParseStatus::Parsed;
            }
        }
        ScannedKind::Documentation(_) => {
            if let Some(content) = &file.content {
                documentation = Some(parser::parse_documentation(&file.path, content));
                parse_status = ParseStatus::Parsed;
            }
        }
    }

    let origin = match file.kind {
        ScannedKind::Source(_) => FactOrigin::Source,
        ScannedKind::Config(_) => FactOrigin::Config,
        ScannedKind::Documentation(_) => FactOrigin::Documentation,
    };
    Ok(FileFacts {
        file: FileRecord {
            path: file.path.clone(),
            language,
            content_hash: file.content_hash.clone(),
            size: file.size,
            modified_fingerprint: file.modified_fingerprint.clone(),
            parse_status,
            origin,
        },
        symbols: parsed.symbols,
        imports: parsed.imports,
        tests: parsed.tests,
        module_decls: parsed.module_decls,
        calls: parsed.calls,
        references: parsed.references,
        impls: parsed.impls,
        config,
        documentation,
        package,
    })
}

fn unavailable(what: &str) -> IntelligenceError {
    IntelligenceError::Unavailable {
        reason: format!("{what} is unavailable"),
    }
}
