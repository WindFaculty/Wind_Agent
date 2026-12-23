//! Resolves one call site to workspace symbols.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use windagent_protocol::v3::{GraphEdgeBasis, GraphLanguage, GraphSymbolKind};

use crate::facts::{CallFacts, Callee, FileFacts, ImportFacts, Receiver, SymbolFacts};
use crate::graph::Node;
use crate::semantic::SemanticIndex;

use super::MAX_CANDIDATES;
use super::module::Paths;
use super::project::ProjectIndex;

/// What the semantic index proves for one call.
pub(super) enum SemanticHit {
    Resolved(Node),
    External,
    /// Target line/name does not match a symbol: trust syntax instead.
    Unknown,
}

/// Result of resolving one call.
pub(super) enum Outcome {
    Resolved {
        node: Node,
        basis: GraphEdgeBasis,
    },
    Ambiguous {
        nodes: Vec<Node>,
        basis: GraphEdgeBasis,
    },
    /// Too many candidates or a common std name: counted, no edge.
    Counted,
    /// No workspace definition with this name.
    External,
}

/// Methods on a known type.
enum TypeLookup {
    Found(Vec<Node>),
    /// The type is defined in the workspace but the method is not.
    Missing,
    /// The type (or method of a wrapper) lives outside the workspace.
    External,
}

/// Language family for name-only candidates: same-family only.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Family {
    Rust,
    Web,
    Python,
}

fn family_of(language: GraphLanguage) -> Family {
    match language {
        GraphLanguage::Rust => Family::Rust,
        GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript => Family::Web,
        GraphLanguage::Python => Family::Python,
    }
}

/// Declared type reduced to the type that receives the call.
enum Peeled {
    Type(String),
    External,
}

/// Method names so common on std types that a name match proves nothing.
const COMMON_STD_METHODS: &[&str] = &[
    "expect",
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "join",
    "find",
    "map",
    "as_ref",
    "as_mut",
    "get",
    "get_mut",
    "insert",
    "push",
    "len",
    "is_empty",
    "iter",
    "iter_mut",
    "clone",
    "into",
    "next",
    "replace",
    "max",
    "min",
    "log",
    "all",
    "any",
    "entry",
    "args",
    "arg",
    "drain",
    "to_string",
    "to_owned",
    "as_str",
    "contains",
    "remove",
    "pop",
    "first",
    "last",
    "take",
    "skip",
    "filter",
    "collect",
    "extend",
    "clear",
    "sort",
    "sort_by",
    "append",
    "read",
    "write",
    "lock",
    "fmt",
    "hash",
    "new",
    "from",
    "with",
    "default",
    "try_into",
    "try_from",
    "ends_with",
    "starts_with",
    "split",
    "trim",
];

/// Methods that belong to the wrapper itself; calling them never reaches `T`.
const OPTION_METHODS: &[&str] = &[
    "map",
    "map_or",
    "map_or_else",
    "and_then",
    "or_else",
    "or",
    "xor",
    "filter",
    "take",
    "replace",
    "is_some",
    "is_none",
    "is_some_and",
    "is_none_or",
    "ok_or",
    "ok_or_else",
    "as_ref",
    "as_mut",
    "as_deref",
    "as_deref_mut",
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "unwrap_unchecked",
    "expect",
    "flatten",
    "transpose",
    "zip",
    "copied",
    "cloned",
    "iter",
    "iter_mut",
    "into_iter",
    "get_or_insert",
    "get_or_insert_with",
    "insert",
    "take_if",
    "contains",
];

const RESULT_METHODS: &[&str] = &[
    "ok",
    "err",
    "unwrap",
    "unwrap_err",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "unwrap_err_unchecked",
    "expect",
    "expect_err",
    "is_ok",
    "is_err",
    "is_ok_and",
    "is_err_and",
    "map",
    "map_err",
    "map_or",
    "map_or_else",
    "and",
    "and_then",
    "or",
    "or_else",
    "as_ref",
    "as_mut",
    "iter",
    "iter_mut",
    "into_ok",
    "into_err",
    "flatten",
];

fn is_own_method(wrapper: &str, method: &str) -> bool {
    match wrapper {
        "Option" => OPTION_METHODS.contains(&method),
        "Result" => RESULT_METHODS.contains(&method),
        "Mutex" => matches!(
            method,
            "lock" | "try_lock" | "get_mut" | "into_inner" | "is_poisoned" | "clear_poison"
        ),
        "RwLock" => matches!(
            method,
            "read"
                | "try_read"
                | "write"
                | "try_write"
                | "get_mut"
                | "into_inner"
                | "is_poisoned"
                | "clear_poison"
        ),
        "Cell" => matches!(
            method,
            "get" | "set" | "replace" | "swap" | "take" | "into_inner" | "as_ptr"
        ),
        "RefCell" => matches!(
            method,
            "borrow"
                | "borrow_mut"
                | "try_borrow"
                | "try_borrow_mut"
                | "get_mut"
                | "into_inner"
                | "replace"
                | "replace_with"
                | "swap"
                | "take"
                | "as_ptr"
                | "try_borrow_unguarded"
        ),
        _ => false,
    }
}

type BoundCalls = HashMap<Option<u32>, HashMap<String, Vec<usize>>>;

/// Per-file lookup tables built once before resolving calls.
#[derive(Default)]
pub(super) struct FileIndex {
    /// Symbols called by bare name: no owner.
    pub(super) free_by_name: HashMap<String, Vec<u32>>,
    /// All symbols by name.
    pub(super) by_name: HashMap<String, Vec<u32>>,
    /// owner -> method name -> symbol indexes.
    owner_name: HashMap<String, HashMap<String, Vec<u32>>>,
    /// Struct/class/trait/interface/type-alias symbols by name.
    types: HashMap<String, u32>,
    /// owner -> field -> declared type text.
    fields: HashMap<String, HashMap<String, String>>,
    /// Import index by local name.
    imports_by_local: HashMap<String, Vec<usize>>,
    /// Type name to trait names of its implementations in this file.
    implementing: HashMap<String, Vec<String>>,
}

fn line_in_inline_test(facts: &FileFacts, line: u32) -> bool {
    facts
        .symbols
        .iter()
        .any(|s| s.is_test && s.start_line <= line && line <= s.end_line)
}

fn resolve_import_target(
    paths: &Paths,
    projects: &ProjectIndex,
    cur_file: u32,
    facts: &FileFacts,
    import: &ImportFacts,
) -> (Option<u32>, bool) {
    let inside_inline = facts.language == GraphLanguage::Rust
        && (line_in_inline_test(facts, import.line)
            || facts
                .symbols
                .iter()
                .any(|s| s.end_line < import.line && !s.is_test));
    let resolve = |module: &str| -> Option<u32> {
        if inside_inline
            && module.split("::").next() == Some("super")
            && let Some(found) =
                projects.module_file_super_test(paths, Some(cur_file), &facts.path, module)
        {
            return Some(found);
        }
        projects.module_file(paths, Some(cur_file), &facts.path, facts.language, module)
    };
    if let Some(target) = resolve(&import.module) {
        return (Some(target), false);
    }
    if facts.language == GraphLanguage::Rust
        && let Some((prefix, _)) = import.module.rsplit_once("::")
        && let Some(target) = resolve(prefix)
    {
        return (Some(target), true);
    }
    (None, false)
}

pub(super) struct Resolver<'a> {
    pub(super) files: &'a [Arc<FileFacts>],
    pub(super) paths: Paths,
    pub(super) indexes: Vec<FileIndex>,
    by_name_free: HashMap<Family, HashMap<String, Vec<Node>>>,
    by_name_method: HashMap<Family, HashMap<String, Vec<Node>>>,
    test_files: Vec<bool>,
    bound_calls: Vec<BoundCalls>,
    /// `(crate root, owner, method)` to method nodes across the crate.
    crate_methods: HashMap<(String, String, String), Vec<Node>>,
    trait_names: HashSet<String>,
    type_cache: RefCell<Vec<HashMap<String, Option<u32>>>>,
    import_targets: Vec<Vec<(Option<u32>, bool)>>,
    pub(super) projects: ProjectIndex,
}

fn is_type_kind(kind: GraphSymbolKind) -> bool {
    matches!(
        kind,
        GraphSymbolKind::Struct
            | GraphSymbolKind::Enum
            | GraphSymbolKind::Trait
            | GraphSymbolKind::Class
            | GraphSymbolKind::Interface
            | GraphSymbolKind::TypeAlias
    )
}

impl<'a> Resolver<'a> {
    pub(super) fn new(files: &'a [Arc<FileFacts>], paths: Paths, projects: ProjectIndex) -> Self {
        let mut indexes = Vec::with_capacity(files.len());
        let mut by_name_free: HashMap<Family, HashMap<String, Vec<Node>>> = HashMap::new();
        let mut by_name_method: HashMap<Family, HashMap<String, Vec<Node>>> = HashMap::new();
        let mut test_files = Vec::with_capacity(files.len());
        let mut bound_calls: Vec<BoundCalls> = Vec::with_capacity(files.len());
        let mut import_targets: Vec<Vec<(Option<u32>, bool)>> = Vec::with_capacity(files.len());
        let mut crate_methods: HashMap<(String, String, String), Vec<Node>> = HashMap::new();
        let mut trait_names: HashSet<String> = HashSet::new();
        for (fi, file) in files.iter().enumerate() {
            let fidx = fi as u32;
            let mut index = FileIndex::default();
            for (si, sym) in file.symbols.iter().enumerate() {
                let sidx = si as u32;
                let node = Node {
                    file: fidx,
                    symbol: Some(sidx),
                };
                index
                    .by_name
                    .entry(sym.name.clone())
                    .or_default()
                    .push(sidx);
                let family = family_of(file.language);
                if let Some(owner) = &sym.owner {
                    index
                        .owner_name
                        .entry(owner.clone())
                        .or_default()
                        .entry(sym.name.clone())
                        .or_default()
                        .push(sidx);
                    by_name_method
                        .entry(family)
                        .or_default()
                        .entry(sym.name.clone())
                        .or_default()
                        .push(node);
                    if let Some(trait_name) = &sym.trait_name {
                        let list = index.implementing.entry(owner.clone()).or_default();
                        if !list.contains(trait_name) {
                            list.push(trait_name.clone());
                        }
                    }
                } else {
                    index
                        .free_by_name
                        .entry(sym.name.clone())
                        .or_default()
                        .push(sidx);
                    by_name_free
                        .entry(family)
                        .or_default()
                        .entry(sym.name.clone())
                        .or_default()
                        .push(node);
                }
                if is_type_kind(sym.kind) && sym.owner.is_none() {
                    index.types.entry(sym.name.clone()).or_insert(sidx);
                }
                if sym.kind == GraphSymbolKind::Trait && sym.owner.is_none() {
                    trait_names.insert(sym.name.clone());
                }
            }
            for field in &file.fields {
                index
                    .fields
                    .entry(field.owner.clone())
                    .or_default()
                    .entry(field.name.clone())
                    .or_insert_with(|| field.type_text.clone());
            }
            for (ii, import) in file.imports.iter().enumerate() {
                index
                    .imports_by_local
                    .entry(import.local.clone())
                    .or_default()
                    .push(ii);
            }
            if file.language == GraphLanguage::Rust
                && let Some(root) = projects.rust_crate_key(Some(fidx), &file.path)
            {
                for (si, sym) in file.symbols.iter().enumerate() {
                    if let Some(owner) = &sym.owner {
                        crate_methods
                            .entry((root.clone(), owner.clone(), sym.name.clone()))
                            .or_default()
                            .push(Node {
                                file: fidx,
                                symbol: Some(si as u32),
                            });
                    }
                }
                for (owner, traits) in &index.implementing {
                    for trait_name in traits {
                        for (method, list) in index.owner_name.get(trait_name).into_iter().flatten()
                        {
                            for &si in list {
                                crate_methods
                                    .entry((root.clone(), owner.clone(), method.clone()))
                                    .or_default()
                                    .push(Node {
                                        file: fidx,
                                        symbol: Some(si),
                                    });
                            }
                        }
                    }
                }
            }
            indexes.push(index);
            test_files.push(file_is_test_path(&file.path));
            import_targets.push(
                file.imports
                    .iter()
                    .map(|import| resolve_import_target(&paths, &projects, fidx, file, import))
                    .collect(),
            );
            let mut bounds: BoundCalls = HashMap::new();
            for (ci, call) in file.calls.iter().enumerate() {
                if let Some(name) = &call.bound_to
                    && is_simple_identifier(name)
                {
                    bounds
                        .entry(call.enclosing)
                        .or_default()
                        .entry(name.clone())
                        .or_default()
                        .push(ci);
                }
            }
            bound_calls.push(bounds);
        }
        Self {
            files,
            paths,
            indexes,
            by_name_free,
            by_name_method,
            test_files,
            bound_calls,
            crate_methods,
            trait_names,
            type_cache: RefCell::new((0..files.len()).map(|_| HashMap::new()).collect()),
            import_targets,
            projects,
        }
    }

    pub(super) fn file(&self, idx: u32) -> &FileFacts {
        &self.files[idx as usize]
    }

    pub(super) fn index(&self, idx: u32) -> &FileIndex {
        &self.indexes[idx as usize]
    }

    pub(super) fn sym(&self, node: Node) -> Option<&SymbolFacts> {
        node.symbol
            .and_then(|si| self.file(node.file).symbols.get(si as usize))
    }

    fn call_in_inline_test(&self, file: u32, call: &CallFacts) -> bool {
        call.enclosing
            .and_then(|i| self.file(file).symbols.get(i as usize))
            .is_some_and(|s| s.is_test)
    }

    /// Module file for an import, plus the symbol name to look up inside it.
    pub(super) fn module_file_import(
        &self,
        cur_file: u32,
        import_index: usize,
    ) -> Option<(u32, String)> {
        let facts = self.file(cur_file);
        let import = &facts.imports[import_index];
        let explicit = match import.imported.as_str() {
            "*" | "" | "self" => None,
            other => Some(other.to_string()),
        };
        let (target, fallback) = *self
            .import_targets
            .get(cur_file as usize)?
            .get(import_index)?;
        let target = target?;
        if fallback {
            let last = import
                .module
                .rsplit_once("::")
                .map(|(_, last)| last)
                .unwrap_or("");
            return Some((target, explicit.unwrap_or_else(|| last.to_string())));
        }
        Some((target, explicit.unwrap_or_default()))
    }

    fn module_for_call(&self, cur_file: u32, module: &str, inside_test: bool) -> Option<u32> {
        let facts = self.file(cur_file);
        if facts.language == GraphLanguage::Rust
            && inside_test
            && module.split("::").next() == Some("super")
            && let Some(found) = self.projects.module_file_super_test(
                &self.paths,
                Some(cur_file),
                &facts.path,
                module,
            )
        {
            return Some(found);
        }
        self.projects.module_file(
            &self.paths,
            Some(cur_file),
            &facts.path,
            facts.language,
            module,
        )
    }

    /// `(line, column)` target proven by a type checker, when the semantic
    /// file still matches the current content.
    pub(super) fn semantic_target(
        &self,
        file: u32,
        call: &CallFacts,
        semantic: &SemanticIndex,
    ) -> Option<SemanticHit> {
        let facts = self.file(file);
        let entry = semantic.files.get(&facts.path)?;
        if entry.content_hash != facts.content_hash {
            return None;
        }
        let target = entry.targets.get(&(call.line, call.column))?;
        let Some(target) = target else {
            return Some(SemanticHit::External);
        };
        let Some(&tf) = self.paths.get(&target.path) else {
            return Some(SemanticHit::External);
        };
        if let Some(node) = self.narrowest_symbol(tf, &call.name, target.line) {
            return Some(SemanticHit::Resolved(node));
        }
        // A call written through an alias points at the original name.
        for import in &facts.imports {
            if import.local == call.name
                && import.imported != call.name
                && !matches!(import.imported.as_str(), "*" | "" | "self")
                && let Some(node) = self.narrowest_symbol(tf, &import.imported, target.line)
            {
                return Some(SemanticHit::Resolved(node));
            }
        }
        // Enum variant constructors carry the enum's range, not a symbol.
        let target_file = self.file(tf);
        let in_enum = target_file.symbols.iter().any(|s| {
            s.kind == GraphSymbolKind::Enum
                && s.start_line <= target.line
                && target.line <= s.end_line
        });
        if in_enum {
            return Some(SemanticHit::External);
        }
        Some(SemanticHit::Unknown)
    }

    fn narrowest_symbol(&self, file: u32, name: &str, line: u32) -> Option<Node> {
        let facts = self.file(file);
        facts
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, sym)| sym.name == name && sym.start_line <= line && line <= sym.end_line)
            .min_by_key(|(_, sym)| (sym.end_line - sym.start_line, sym.start_line))
            .map(|(si, _)| Node {
                file,
                symbol: Some(si as u32),
            })
    }

    fn caller_is_test(&self, file: u32, call: &CallFacts) -> bool {
        let facts = self.file(file);
        if *self.test_files.get(file as usize).unwrap_or(&false)
            || self.call_in_inline_test(file, call)
        {
            return true;
        }
        call.enclosing
            .and_then(|i| facts.symbols.get(i as usize))
            .is_some_and(|s| s.is_test)
    }

    fn filter_candidates(&self, file: u32, call: &CallFacts, mut nodes: Vec<Node>) -> Vec<Node> {
        if self.caller_is_test(file, call) {
            return nodes;
        }
        nodes.retain(|node| {
            if *self.test_files.get(node.file as usize).unwrap_or(&false) {
                return false;
            }
            self.sym(*node).is_none_or(|s| !s.is_test)
        });
        nodes
    }

    fn is_trait_method_candidate(&self, node: Node) -> bool {
        self.sym(node).is_some_and(|sym| {
            sym.trait_name.is_some()
                || sym
                    .owner
                    .as_ref()
                    .is_some_and(|owner| self.trait_names.contains(owner))
        })
    }

    /// Limits name-only candidates to crates/packages in the caller's
    /// dependency closure. Trait methods are exempt: a dynamic call may reach
    /// an impl in any crate. `true` means at least one candidate was removed.
    fn filter_by_dependencies(&self, file: u32, pool: Pool, nodes: Vec<Node>) -> (Vec<Node>, bool) {
        let facts = self.file(file);
        let language = facts.language;
        if !matches!(
            language,
            GraphLanguage::Rust
                | GraphLanguage::Typescript
                | GraphLanguage::Tsx
                | GraphLanguage::Javascript
        ) {
            return (nodes, false);
        }
        let caller_path = facts.path.as_str();
        let mut kept = Vec::with_capacity(nodes.len());
        let mut removed = false;
        for node in nodes {
            let allowed = if language == GraphLanguage::Rust {
                if matches!(pool, Pool::Method) && self.is_trait_method_candidate(node) {
                    true
                } else {
                    let target_path = self.file(node.file).path.as_str();
                    self.projects.rust_dependency_allows(
                        Some(file),
                        caller_path,
                        Some(node.file),
                        target_path,
                    )
                }
            } else {
                self.projects.package_dependency_allows(file, node.file)
            };
            if allowed {
                kept.push(node);
            } else {
                removed = true;
            }
        }
        (kept, removed)
    }

    fn decide_for(
        &self,
        file: u32,
        call: &CallFacts,
        nodes: Vec<Node>,
        basis: GraphEdgeBasis,
    ) -> Option<Outcome> {
        let nodes = self.filter_candidates(file, call, nodes);
        decide(nodes, basis)
    }

    fn web_unknown_receiver(&self, file: u32, method: &str) -> Option<Outcome> {
        if family_of(self.file(file).language) == Family::Web && is_web_std_method(method) {
            Some(Outcome::Counted)
        } else {
            None
        }
    }

    fn local_type_impl(&self, file: u32, type_name: &str) -> bool {
        let index = self.index(file);
        index.types.contains_key(type_name) || index.owner_name.contains_key(type_name)
    }

    /// Bound type of a local variable from the nearest earlier call assigned
    /// to it inside the same enclosing function.
    fn bound_local_type(
        &self,
        file: u32,
        call_index: usize,
        call: &CallFacts,
        name: &str,
        prior: &[Option<Node>],
    ) -> Option<(String, bool, u32)> {
        if !is_simple_identifier(name) {
            return None;
        }
        let facts = self.file(file);
        let candidates = self
            .bound_calls
            .get(file as usize)?
            .get(&call.enclosing)?
            .get(name)?;
        let pos = candidates.partition_point(|&ci| ci < call_index);
        if pos == 0 {
            return None;
        }
        let bound_index = candidates[pos - 1];
        let bound = &facts.calls[bound_index];
        let rust = facts.language == GraphLanguage::Rust;
        let is_unwrap = rust
            && matches!(
                &bound.callee,
                Callee::Method(Receiver::CallResult(base)) if *base as usize != bound_index && is_unwrap_method(&bound.name)
            );
        let (type_text, provenance) = self.call_result_type_info(file, bound_index, prior)?;
        if is_unwrap {
            return Some((type_text, true, provenance));
        }
        let marker = rust && bound.snippet.contains('?');
        let peeled = if marker {
            unwrap_result_option(&type_text)
        } else {
            type_text
        };
        Some((peeled, marker, provenance))
    }

    /// Return type of the resolved target of call `index` and the file that
    /// declares that return type. Wrapper calls (`unwrap`, `expect`) look
    /// through their receiver call.
    fn call_result_type_info(
        &self,
        file: u32,
        index: usize,
        prior: &[Option<Node>],
    ) -> Option<(String, u32)> {
        if let Some(Some(node)) = prior.get(index) {
            let sym = self.sym(*node)?;
            let mut ty = sym.return_type.clone()?;
            if ty == "Self" {
                ty = sym.owner.clone()?;
            }
            return Some((ty, node.file));
        }
        let facts = self.file(file);
        let call = &facts.calls[index];
        if facts.language == GraphLanguage::Rust
            && let Callee::Method(Receiver::CallResult(base)) = &call.callee
            && is_unwrap_method(&call.name)
            && (*base as usize) < index
        {
            let (base_type, provenance) =
                self.call_result_type_info(file, *base as usize, prior)?;
            return Some((unwrap_result_option(&base_type), provenance));
        }
        None
    }

    pub(super) fn resolve_syntax(
        &self,
        file: u32,
        call_index: usize,
        prior: &[Option<Node>],
    ) -> Outcome {
        let call = &self.file(file).calls[call_index];
        match &call.callee {
            Callee::Bare | Callee::Jsx => self.resolve_bare(file, call),
            Callee::Path(_) => self.resolve_path(file, call),
            Callee::Method(receiver) => {
                self.resolve_method(file, call_index, call, receiver, prior)
            }
        }
    }

    fn resolve_bare(&self, file: u32, call: &CallFacts) -> Outcome {
        let index = self.index(file);
        let local: Vec<Node> = index
            .free_by_name
            .get(&call.name)
            .map(|list| {
                list.iter()
                    .map(|&si| Node {
                        file,
                        symbol: Some(si),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(outcome) = self.decide_for(file, call, local, GraphEdgeBasis::SameFile) {
            return outcome;
        }
        let facts = self.file(file);
        let mut imported = Vec::new();
        let mut external_import = false;
        if let Some(list) = index.imports_by_local.get(&call.name) {
            for &ii in list {
                let import = &facts.imports[ii];
                if matches!(import.imported.as_str(), "*" | "") {
                    continue;
                }
                if self.module_file_import(file, ii).is_some() {
                    imported.extend(self.resolve_import_symbol(file, ii, &call.name));
                } else {
                    external_import = true;
                }
            }
        }
        for (ii, import) in facts.imports.iter().enumerate() {
            if import.imported == "*" {
                imported.extend(self.resolve_import_symbol(file, ii, &call.name));
            }
        }
        dedupe(&mut imported);
        if let Some(outcome) = self.decide_for(file, call, imported, GraphEdgeBasis::Import) {
            return outcome;
        }
        if external_import {
            return Outcome::External;
        }
        self.name_only(file, call, &call.name, Pool::Free)
    }

    /// Symbols an import brings into `cur_file`, for a use of `wanted`.
    fn resolve_import_symbol(&self, cur_file: u32, import_index: usize, wanted: &str) -> Vec<Node> {
        let Some((target, name)) = self.module_file_import(cur_file, import_index) else {
            return Vec::new();
        };
        let name = if name.is_empty() { wanted } else { &name };
        self.lookup_exported(target, name)
    }

    fn lookup_exported(&self, file: u32, name: &str) -> Vec<Node> {
        let direct = self.direct_exported(file, name);
        if !direct.is_empty() {
            return direct;
        }
        let mut visited = HashSet::new();
        self.lookup_exported_inner(file, name, &mut visited, 0)
    }

    fn direct_exported(&self, file: u32, name: &str) -> Vec<Node> {
        let mut out = Vec::new();
        if let Some(list) = self.index(file).by_name.get(name) {
            let facts = self.file(file);
            for &si in list {
                if facts.symbols[si as usize].owner.is_none() {
                    out.push(Node {
                        file,
                        symbol: Some(si),
                    });
                }
            }
        }
        out
    }

    fn lookup_exported_inner(
        &self,
        file: u32,
        name: &str,
        visited: &mut HashSet<u32>,
        depth: usize,
    ) -> Vec<Node> {
        if depth > 32 || !visited.insert(file) {
            return Vec::new();
        }
        let index = self.index(file);
        let mut out: Vec<Node> = Vec::new();
        if let Some(list) = index.by_name.get(name) {
            for &si in list {
                if self.file(file).symbols[si as usize].owner.is_none() {
                    out.push(Node {
                        file,
                        symbol: Some(si),
                    });
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
        let facts = self.file(file);
        for (ii, import) in facts.imports.iter().enumerate() {
            let python_reexport = facts.language == GraphLanguage::Python;
            if !import.reexport && !python_reexport {
                continue;
            }
            let wanted = if import.imported == "*" {
                name
            } else if import.imported == name || import.local == name {
                if import.imported == "self" {
                    name
                } else {
                    import.imported.as_str()
                }
            } else {
                continue;
            };
            if let Some((target, _)) = self.module_file_import(file, ii) {
                let found = self.lookup_exported_inner(target, wanted, visited, depth + 1);
                out.extend(found);
            }
        }
        dedupe(&mut out);
        out
    }

    fn resolve_path(&self, file: u32, call: &CallFacts) -> Outcome {
        let qualifier = match &call.callee {
            Callee::Path(q) => q.as_str(),
            _ => return Outcome::External,
        };
        let q = qualifier.trim().trim_start_matches("::");
        let inside_test = self.call_in_inline_test(file, call);
        if q.is_empty() {
            return self.name_only(file, call, &call.name, Pool::Free);
        }
        let last = q.rsplit("::").next().unwrap_or(q);
        let upper_last = last.chars().next().is_some_and(|c| c.is_uppercase());
        if self.file(file).language == GraphLanguage::Rust
            && let Some(first) = q.split("::").next()
            && self
                .projects
                .rust_dep_external(Some(file), &self.file(file).path, first)
        {
            return Outcome::External;
        }

        // `Self::f`.
        if last == "Self" {
            if let Some(owner) = self.enclosing_owner(file, call) {
                let cands = self.methods_in_scope(file, &owner, &call.name);
                if let Some(outcome) = self.decide_for(file, call, cands, GraphEdgeBasis::Path) {
                    return outcome;
                }
            }
            return Outcome::External;
        }

        // Single-segment type: `Type::f`.
        if !q.contains("::") {
            if self.local_type_impl(file, q) {
                let cands = self.methods_in_scope(file, q, &call.name);
                if let Some(outcome) = self.decide_for(file, call, cands, GraphEdgeBasis::Path) {
                    return outcome;
                }
                return Outcome::External;
            }
            if upper_last {
                match self.imported_type_methods(file, q, &call.name) {
                    Some(TypeLookup::Found(nodes)) => {
                        if let Some(outcome) =
                            self.decide_for(file, call, nodes, GraphEdgeBasis::Path)
                        {
                            return outcome;
                        }
                    }
                    Some(TypeLookup::Missing) => {}
                    Some(TypeLookup::External) => return Outcome::External,
                    None => {
                        if is_known_std_type(q) {
                            return Outcome::External;
                        }
                    }
                }
            }
        }

        let is_std_path = matches!(q.split("::").next(), Some("std" | "core" | "alloc"));
        if is_std_path {
            return Outcome::External;
        }

        // Module path as written (`module::f`, `crate::x::f`, `module::Type::f`).
        if q.contains("::") || q.chars().next().is_some_and(|c| c.is_lowercase()) {
            let cands = self.call_in_module(file, q, &call.name, inside_test);
            if let Some(outcome) = self.decide_for(file, call, cands, GraphEdgeBasis::Path) {
                return outcome;
            }
        }

        // Qualifier starts with an imported alias (module or imported type).
        for expanded in self.expand_alias(file, q) {
            let cands = self.call_in_module(file, &expanded, &call.name, inside_test);
            if let Some(outcome) = self.decide_for(file, call, cands, GraphEdgeBasis::Path) {
                return outcome;
            }
        }
        if !q.contains("::")
            && !upper_last
            && let Some(lookup) = self.imported_type_methods(file, q, &call.name)
        {
            match lookup {
                TypeLookup::Found(nodes) => {
                    if let Some(outcome) = self.decide_for(file, call, nodes, GraphEdgeBasis::Path)
                    {
                        return outcome;
                    }
                }
                TypeLookup::External => return Outcome::External,
                TypeLookup::Missing => {}
            }
        }
        if upper_last {
            if is_known_std_type(q) {
                Outcome::External
            } else {
                Outcome::Counted
            }
        } else {
            self.name_only(file, call, &call.name, Pool::Free)
        }
    }

    /// Module paths a leading import alias can stand for.
    fn expand_alias(&self, file: u32, path: &str) -> Vec<String> {
        let (first, rest) = match path.split_once("::") {
            Some((a, b)) => (a, Some(b)),
            None => (path, None),
        };
        let index = self.index(file);
        let Some(list) = index.imports_by_local.get(first) else {
            return Vec::new();
        };
        let facts = self.file(file);
        let mut out = Vec::new();
        for &ii in list {
            let import = &facts.imports[ii];
            let imported = import.imported.as_str();
            if imported == "*" || imported.is_empty() {
                continue;
            }
            let module = import.module.as_str();
            if facts.language == GraphLanguage::Rust {
                let target = if imported == "self" {
                    module.to_string()
                } else if module.is_empty() {
                    imported.to_string()
                } else {
                    format!("{module}::{imported}")
                };
                match rest {
                    Some(tail) => out.push(format!("{target}::{tail}")),
                    None => out.push(target),
                }
                continue;
            }
            match rest {
                Some(tail) => {
                    out.push(format!("{module}::{tail}"));
                }
                None => {
                    if imported == first || imported == "self" {
                        out.push(module.to_string());
                    }
                }
            }
            if facts.language == GraphLanguage::Python && imported != "self" {
                let sub = if import.module.ends_with('.') {
                    format!("{}{}", import.module, imported)
                } else if import.module.is_empty() {
                    imported.to_string()
                } else {
                    format!("{}.{}", import.module, imported)
                };
                match rest {
                    Some(tail) => out.push(format!("{sub}::{tail}")),
                    None => out.push(sub),
                }
            }
        }
        out
    }

    /// Symbols a call through a module path can reach: a free function in the
    /// module, or a method on a type in it.
    fn call_in_module(
        &self,
        cur_file: u32,
        path: &str,
        call_name: &str,
        inside_test: bool,
    ) -> Vec<Node> {
        if let Some(target) = self.module_for_call(cur_file, path, inside_test) {
            let found = self.lookup_exported(target, call_name);
            if !found.is_empty() {
                return found;
            }
        }
        let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 {
            for split in (1..segs.len()).rev() {
                let tail = &segs[split..];
                if tail.len() != 1 {
                    continue;
                }
                let owner = tail[0];
                let module_path = segs[..split].join("::");
                let Some(target) = self.module_for_call(cur_file, &module_path, inside_test) else {
                    continue;
                };
                let Some(def_file) = self.type_defining_file(target, owner) else {
                    continue;
                };
                let cands = self.methods_in_scope(def_file, owner, call_name);
                if !cands.is_empty() {
                    return cands;
                }
            }
        }
        Vec::new()
    }

    fn resolve_method(
        &self,
        file: u32,
        call_index: usize,
        call: &CallFacts,
        receiver: &Receiver,
        prior: &[Option<Node>],
    ) -> Outcome {
        match receiver {
            Receiver::SelfValue => {
                let Some(owner) = self.enclosing_owner(file, call) else {
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                let cands = self.methods_in_scope(file, &owner, &call.name);
                self.decide_for(file, call, cands, GraphEdgeBasis::SelfType)
                    .unwrap_or_else(|| self.name_only(file, call, &call.name, Pool::Method))
            }
            Receiver::SelfField(path) => {
                let Some(owner) = self.enclosing_owner(file, call) else {
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                if path.is_empty() {
                    let cands = self.methods_in_scope(file, &owner, &call.name);
                    return self
                        .decide_for(file, call, cands, GraphEdgeBasis::SelfType)
                        .unwrap_or_else(|| self.name_only(file, call, &call.name, Pool::Method));
                }
                let Some((text, declared_in)) = self.final_field_text(file, owner, path) else {
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                self.finish_peeled(
                    file,
                    declared_in,
                    call,
                    &text,
                    GraphEdgeBasis::TypeHint,
                    true,
                )
            }
            Receiver::Local {
                name,
                type_text,
                fields,
            } => {
                if let Some(text) = type_text {
                    if fields.is_empty() {
                        return self.finish_peeled(
                            file,
                            file,
                            call,
                            text,
                            GraphEdgeBasis::TypeHint,
                            true,
                        );
                    }
                    let Some(Peeled::Type(base)) = peel_type_mode(text, "", true) else {
                        return self.name_only(file, call, &call.name, Pool::Method);
                    };
                    let Some((final_text, declared_in)) = self.final_field_text(file, base, fields)
                    else {
                        return self.name_only(file, call, &call.name, Pool::Method);
                    };
                    return self.finish_peeled(
                        file,
                        declared_in,
                        call,
                        &final_text,
                        GraphEdgeBasis::TypeHint,
                        true,
                    );
                }
                if let Some(outcome) = self.python_module_receiver(file, call, name, fields) {
                    return outcome;
                }
                if let Some((text, peel_marker, provenance)) =
                    self.bound_local_type(file, call_index, call, name, prior)
                {
                    if fields.is_empty() {
                        return self.finish_peeled(
                            file,
                            provenance,
                            call,
                            &text,
                            GraphEdgeBasis::TypeHint,
                            peel_marker,
                        );
                    }
                    let Some(Peeled::Type(base)) = peel_type_mode(&text, "", peel_marker) else {
                        return self.name_only(file, call, &call.name, Pool::Method);
                    };
                    let Some((final_text, declared_in)) =
                        self.final_field_text(provenance, base, fields)
                    else {
                        return self.name_only(file, call, &call.name, Pool::Method);
                    };
                    return self.finish_peeled(
                        file,
                        declared_in,
                        call,
                        &final_text,
                        GraphEdgeBasis::TypeHint,
                        true,
                    );
                }
                if let Some(outcome) = self.web_unknown_receiver(file, &call.name) {
                    return outcome;
                }
                self.name_only(file, call, &call.name, Pool::Method)
            }
            Receiver::CallResult(index) => {
                let Some((ret, provenance)) =
                    self.call_result_type_info(file, *index as usize, prior)
                else {
                    if let Some(outcome) = self.web_unknown_receiver(file, &call.name) {
                        return outcome;
                    }
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                let name = match peel_type(&ret, &call.name) {
                    Some(Peeled::Type(name)) => name,
                    Some(Peeled::External) => return Outcome::External,
                    None => return self.name_only(file, call, &call.name, Pool::Method),
                };
                let current = if name == "Self" {
                    prior
                        .get(*index as usize)
                        .and_then(|n| *n)
                        .and_then(|node| self.sym(node))
                        .and_then(|s| s.owner.clone())
                } else {
                    Some(name)
                };
                let Some(current) = current else {
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                match self.methods_for_type(provenance, &current, &call.name) {
                    TypeLookup::Found(nodes) => self
                        .decide_for(file, call, nodes, GraphEdgeBasis::TypeHint)
                        .unwrap_or_else(|| self.name_only(file, call, &call.name, Pool::Method)),
                    TypeLookup::External => Outcome::External,
                    TypeLookup::Missing => self.name_only(file, call, &call.name, Pool::Method),
                }
            }
            Receiver::Other => {
                if let Some(outcome) = self.web_unknown_receiver(file, &call.name) {
                    return outcome;
                }
                self.name_only(file, call, &call.name, Pool::Method)
            }
        }
    }

    /// `import fw` then `fw.done(..)`: a local naming a module (Python), or a
    /// TypeScript/JS namespace import `import * as ns`.
    fn python_module_receiver(
        &self,
        file: u32,
        call: &CallFacts,
        name: &str,
        fields: &[String],
    ) -> Option<Outcome> {
        let facts = self.file(file);
        let imports = self.index(file).imports_by_local.get(name)?;
        if facts.language != GraphLanguage::Python
            && !matches!(
                facts.language,
                GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript
            )
        {
            return None;
        }
        if matches!(
            facts.language,
            GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript
        ) {
            if !fields.is_empty() {
                return None;
            }
            let mut nodes = Vec::new();
            for &ii in imports {
                let import = &facts.imports[ii];
                if import.imported != "*" || import.local == "*" || import.local != name {
                    continue;
                }
                if let Some(target) = self.module_for_call(file, &import.module, false) {
                    nodes.extend(self.lookup_exported(target, &call.name));
                }
            }
            dedupe(&mut nodes);
            return self.decide_for(file, call, nodes, GraphEdgeBasis::Import);
        }
        let mut nodes = Vec::new();
        let mut tried = false;
        let mut external = false;
        for &ii in imports {
            let import = &facts.imports[ii];
            if import.imported == name && import.local == name && fields.is_empty() {
                let base = import.module.trim_end_matches('.');
                let module_path = if base.is_empty() {
                    format!(".{name}")
                } else if import.module.starts_with('.') {
                    format!("{}.{name}", import.module)
                } else {
                    format!("{base}.{name}")
                };
                if let Some(target) = self.module_for_call(file, &module_path, false) {
                    tried = true;
                    nodes.extend(self.lookup_exported(target, &call.name));
                }
                continue;
            }
            if import.imported != "*" || import.local == "*" {
                continue;
            }
            let module_path = if fields.is_empty() {
                if import.local != name {
                    continue;
                }
                if import.module.starts_with(&format!("{name}.")) {
                    name.to_string()
                } else {
                    import.module.clone()
                }
            } else if import.module == format!("{name}.{}", fields.join(".")) {
                import.module.clone()
            } else {
                continue;
            };
            tried = true;
            match self.module_for_call(file, &module_path, false) {
                Some(target) => nodes.extend(self.lookup_exported(target, &call.name)),
                None => external = true,
            }
        }
        if !tried {
            return None;
        }
        dedupe(&mut nodes);
        if let Some(outcome) = self.decide_for(file, call, nodes, GraphEdgeBasis::Import) {
            return Some(outcome);
        }
        if external {
            return Some(Outcome::External);
        }
        None
    }

    fn finish_peeled(
        &self,
        file: u32,
        provenance: u32,
        call: &CallFacts,
        text: &str,
        basis: GraphEdgeBasis,
        peel_result: bool,
    ) -> Outcome {
        match peel_type_mode(text, &call.name, peel_result) {
            Some(Peeled::Type(name)) => {
                let Some(current) = self.self_or(name, provenance, call) else {
                    return self.name_only(file, call, &call.name, Pool::Method);
                };
                match self.methods_for_type(provenance, &current, &call.name) {
                    TypeLookup::Found(nodes) => self
                        .decide_for(file, call, nodes, basis)
                        .unwrap_or_else(|| self.name_only(file, call, &call.name, Pool::Method)),
                    TypeLookup::Missing => self.name_only(file, call, &call.name, Pool::Method),
                    TypeLookup::External => Outcome::External,
                }
            }
            Some(Peeled::External) => Outcome::External,
            None => self.name_only(file, call, &call.name, Pool::Method),
        }
    }

    fn self_or(&self, name: String, file: u32, call: &CallFacts) -> Option<String> {
        if name == "Self" {
            self.enclosing_owner(file, call)
        } else {
            Some(name)
        }
    }

    fn enclosing_owner(&self, file: u32, call: &CallFacts) -> Option<String> {
        let enclosing = call.enclosing?;
        let sym = self.file(file).symbols.get(enclosing as usize)?;
        sym.owner.clone().or_else(|| {
            if sym.kind == GraphSymbolKind::Method {
                Some(sym.name.clone())
            } else {
                None
            }
        })
    }

    /// Declared type text of the last field in `owner.a.b` and the file
    /// that declares that field.
    fn final_field_text(
        &self,
        file: u32,
        owner: String,
        fields: &[String],
    ) -> Option<(String, u32)> {
        let mut current = owner;
        let mut provenance = file;
        let (last, intermediates) = fields.split_last()?;
        for segment in intermediates {
            let (text, declared_in) = self.field_text(provenance, &current, segment)?;
            match peel_type(&text, "") {
                Some(Peeled::Type(next)) => {
                    current = next;
                    provenance = declared_in;
                }
                _ => return None,
            }
        }
        self.field_text(provenance, &current, last)
    }

    /// File that declares the fields of `owner`, resolved through the
    /// imports and declarations of `provenance`.
    fn fields_owner(&self, provenance: u32, owner: &str) -> Option<(u32, String)> {
        if let Some((qualifier, short)) = owner.rsplit_once("::")
            && !qualifier.is_empty()
        {
            let mut paths = vec![qualifier.to_string()];
            paths.extend(self.expand_alias(provenance, qualifier));
            for path in paths {
                let Some(target) = self.module_for_call(provenance, &path, false) else {
                    continue;
                };
                if let Some(def_file) = self.type_defining_file(target, short) {
                    return Some((def_file, short.to_string()));
                }
                if self.index(target).fields.contains_key(short) {
                    return Some((target, short.to_string()));
                }
            }
            return None;
        }
        let index = self.index(provenance);
        if index.fields.contains_key(owner) || index.types.contains_key(owner) {
            return Some((provenance, owner.to_string()));
        }
        let facts = self.file(provenance);
        if let Some(list) = index.imports_by_local.get(owner) {
            for &ii in list {
                let import = &facts.imports[ii];
                if matches!(import.imported.as_str(), "*" | "" | "self") {
                    continue;
                }
                let Some((tf, _)) = self.module_file_import(provenance, ii) else {
                    continue;
                };
                let owner_name = if import.imported == "default" {
                    owner
                } else {
                    import.imported.as_str()
                };
                if self.index(tf).fields.contains_key(owner_name)
                    && self.index(tf).types.contains_key(owner_name)
                {
                    return Some((tf, owner_name.to_string()));
                }
                if let Some(def_file) = self.type_defining_file(tf, owner_name) {
                    return Some((def_file, owner_name.to_string()));
                }
            }
        }
        if facts.language == GraphLanguage::Rust {
            for (ii, import) in facts.imports.iter().enumerate() {
                if import.imported != "*" {
                    continue;
                }
                let Some((tf, _)) = self.module_file_import(provenance, ii) else {
                    continue;
                };
                if let Some(def_file) = self.type_defining_file(tf, owner) {
                    if self.index(def_file).fields.contains_key(owner) {
                        return Some((def_file, owner.to_string()));
                    }
                    return Some((def_file, owner.to_string()));
                }
            }
        }
        None
    }

    fn field_text(&self, provenance: u32, owner: &str, field: &str) -> Option<(String, u32)> {
        let (declared_in, name) = self.fields_owner(provenance, owner)?;
        self.index(declared_in)
            .fields
            .get(&name)
            .and_then(|fields| fields.get(field))
            .cloned()
            .map(|text| (text, declared_in))
    }

    /// Methods named `name` on `owner` in `file`, including default methods
    /// of traits implemented for `owner`.
    fn methods_owner_in(&self, file: u32, owner: &str, name: &str) -> Vec<Node> {
        let index = self.index(file);
        let mut out = Vec::new();
        if let Some(list) = index
            .owner_name
            .get(owner)
            .and_then(|methods| methods.get(name))
        {
            for &si in list {
                out.push(Node {
                    file,
                    symbol: Some(si),
                });
            }
        }
        if let Some(traits) = index.implementing.get(owner) {
            for trait_name in traits {
                if let Some(list) = index
                    .owner_name
                    .get(trait_name)
                    .and_then(|methods| methods.get(name))
                {
                    for &si in list {
                        out.push(Node {
                            file,
                            symbol: Some(si),
                        });
                    }
                }
            }
        }
        dedupe(&mut out);
        out
    }

    /// Methods on `owner` in the defining file and across its crate, so impls
    /// split over several files are found. Types of other crates are not mixed.
    fn methods_in_scope(&self, anchor_file: u32, owner: &str, name: &str) -> Vec<Node> {
        let first = self.methods_owner_in(anchor_file, owner, name);
        if !first.is_empty() {
            return first;
        }
        let facts = self.file(anchor_file);
        if facts.language != GraphLanguage::Rust {
            return first;
        }
        let Some(root) = self.projects.rust_crate_key(Some(anchor_file), &facts.path) else {
            return first;
        };
        let Some(list) = self
            .crate_methods
            .get(&(root, owner.to_string(), name.to_string()))
        else {
            return first;
        };
        let mut out: Vec<Node> = list
            .iter()
            .copied()
            .filter(|node| node.file != anchor_file)
            .collect();
        dedupe(&mut out);
        out
    }

    /// File that defines the type `type_name` reachable from module file `tf`.
    fn type_defining_file(&self, tf: u32, type_name: &str) -> Option<u32> {
        if let Some(found) = self
            .type_cache
            .borrow()
            .get(tf as usize)
            .and_then(|map| map.get(type_name))
        {
            return *found;
        }
        let mut visited = HashSet::new();
        let found = self.type_file_in(tf, type_name, &mut visited, 0);
        if let Some(map) = self.type_cache.borrow_mut().get_mut(tf as usize) {
            map.insert(type_name.to_string(), found);
        }
        found
    }

    /// File that declares the type `name`, following imports and re-exports
    /// of `file` (including private imports visible to globs and children).
    fn type_file_in(
        &self,
        file: u32,
        name: &str,
        visited: &mut HashSet<u32>,
        depth: usize,
    ) -> Option<u32> {
        if depth > 12 || !visited.insert(file) {
            return None;
        }
        let found = if self.index(file).types.contains_key(name) {
            Some(file)
        } else {
            let facts = self.file(file);
            let mut result = None;
            for (ii, import) in facts.imports.iter().enumerate() {
                let wanted = if matches!(import.imported.as_str(), "*" | "") {
                    name
                } else if import.local == name {
                    if matches!(import.imported.as_str(), "default" | "self") {
                        name
                    } else {
                        import.imported.as_str()
                    }
                } else if import.imported == name {
                    import.imported.as_str()
                } else {
                    continue;
                };
                let Some((target, _)) = self.module_file_import(file, ii) else {
                    continue;
                };
                if let Some(def) = self.type_file_in(target, wanted, visited, depth + 1) {
                    result = Some(def);
                    break;
                }
            }
            result
        };
        visited.remove(&file);
        found
    }

    /// `Type::method` for a type imported into `file`.
    fn imported_type_methods(
        &self,
        file: u32,
        local_type: &str,
        method: &str,
    ) -> Option<TypeLookup> {
        let facts = self.file(file);
        let list = self.index(file).imports_by_local.get(local_type)?;
        let mut tried = false;
        let mut found = Vec::new();
        let mut workspace_type = false;
        let mut missing = false;
        let mut external = false;
        for &ii in list {
            let import = &facts.imports[ii];
            if matches!(import.imported.as_str(), "*" | "" | "self") {
                continue;
            }
            tried = true;
            let Some((tf, _)) = self.module_file_import(file, ii) else {
                external = true;
                continue;
            };
            let imported = import.imported.as_str();
            let owner = if imported == "default" {
                local_type
            } else {
                imported
            };
            let def_file = self
                .type_defining_file(tf, owner)
                .or_else(|| self.type_defining_file(tf, local_type));
            match def_file {
                Some(def_file) => {
                    workspace_type = true;
                    let mut nodes = self.methods_in_scope(def_file, owner, method);
                    if nodes.is_empty() && owner != local_type {
                        nodes = self.methods_in_scope(def_file, local_type, method);
                    }
                    found.extend(nodes);
                }
                None => missing = true,
            }
        }
        if !tried {
            return None;
        }
        if !found.is_empty() {
            Some(TypeLookup::Found(found))
        } else if workspace_type || (external && !missing) {
            Some(TypeLookup::External)
        } else {
            Some(TypeLookup::Missing)
        }
    }

    /// Methods on a type named by a declared type text, resolving qualified
    /// paths (`crate::tools::Registry`, `std::...`) against `provenance`.
    fn methods_for_type(&self, provenance: u32, type_name: &str, method: &str) -> TypeLookup {
        if let Some((qualifier, short)) = type_name.rsplit_once("::")
            && !qualifier.is_empty()
        {
            if matches!(qualifier.split("::").next(), Some("std" | "core" | "alloc")) {
                return TypeLookup::External;
            }
            let mut paths = vec![qualifier.to_string()];
            paths.extend(self.expand_alias(provenance, qualifier));
            for path in paths {
                let Some(target) = self.module_for_call(provenance, &path, false) else {
                    continue;
                };
                if let Some(def_file) = self.type_defining_file(target, short) {
                    let nodes = self.methods_in_scope(def_file, short, method);
                    return if nodes.is_empty() {
                        TypeLookup::Missing
                    } else {
                        TypeLookup::Found(nodes)
                    };
                }
                let nodes = self.methods_in_scope(target, short, method);
                if !nodes.is_empty() {
                    return TypeLookup::Found(nodes);
                }
            }
            return TypeLookup::Missing;
        }
        self.methods_on_type(provenance, type_name, method)
    }

    fn methods_on_type(&self, caller: u32, type_name: &str, method: &str) -> TypeLookup {
        let index = self.index(caller);
        let facts = self.file(caller);
        if index.types.contains_key(type_name) {
            let nodes = self.methods_in_scope(caller, type_name, method);
            return if nodes.is_empty() {
                TypeLookup::Missing
            } else {
                TypeLookup::Found(nodes)
            };
        }
        let same_file = self.methods_owner_in(caller, type_name, method);
        if !same_file.is_empty() {
            return TypeLookup::Found(same_file);
        }
        let mut found = Vec::new();
        let mut missing = false;
        let mut external = false;
        let mut tried_import = false;
        if let Some(list) = index.imports_by_local.get(type_name) {
            for &ii in list {
                let import = &facts.imports[ii];
                if matches!(import.imported.as_str(), "*" | "" | "self") {
                    continue;
                }
                tried_import = true;
                let Some((tf, _)) = self.module_file_import(caller, ii) else {
                    external = true;
                    continue;
                };
                let imported = import.imported.as_str();
                let owner = if imported == "default" {
                    type_name
                } else {
                    imported
                };
                let def_file = self
                    .type_defining_file(tf, owner)
                    .or_else(|| self.type_defining_file(tf, type_name));
                match def_file {
                    Some(def_file) => {
                        let mut nodes = self.methods_in_scope(def_file, owner, method);
                        if nodes.is_empty() && owner != type_name {
                            nodes = self.methods_in_scope(def_file, type_name, method);
                        }
                        if nodes.is_empty() {
                            missing = true;
                        } else {
                            found.extend(nodes);
                        }
                    }
                    None => missing = true,
                }
            }
        }
        if !found.is_empty() {
            dedupe(&mut found);
            return TypeLookup::Found(found);
        }
        let mut glob_missing = false;
        if facts.language == GraphLanguage::Rust {
            for (ii, import) in facts.imports.iter().enumerate() {
                if import.imported != "*" {
                    continue;
                }
                let Some((tf, _)) = self.module_file_import(caller, ii) else {
                    continue;
                };
                let def_file = self.type_defining_file(tf, type_name);
                if let Some(def_file) = def_file {
                    let nodes = self.methods_in_scope(def_file, type_name, method);
                    if !nodes.is_empty() {
                        found.extend(nodes);
                        break;
                    }
                    glob_missing = true;
                }
            }
            if !found.is_empty() {
                dedupe(&mut found);
                return TypeLookup::Found(found);
            }
        }
        if tried_import {
            return if external && !missing && !glob_missing {
                TypeLookup::External
            } else {
                TypeLookup::Missing
            };
        }
        if glob_missing {
            return TypeLookup::Missing;
        }
        if is_known_std_type(type_name) && facts.language == GraphLanguage::Rust {
            return TypeLookup::External;
        }
        TypeLookup::Missing
    }

    /// Symbol node named by an RPC channel fact: handler or constant.
    pub(super) fn resolve_channel_symbol(&self, file: u32, symbol: &str) -> Option<Node> {
        let symbol = symbol.trim();
        if symbol.is_empty() {
            return None;
        }
        if let Some((module_part, last)) = symbol.rsplit_once("::") {
            let mut module_paths = vec![module_part.to_string()];
            module_paths.extend(self.expand_alias(file, module_part));
            for path in module_paths {
                let Some(target) = self.module_for_call(file, &path, false) else {
                    continue;
                };
                if let Some(node) = self.lookup_exported(target, last).into_iter().next() {
                    return Some(node);
                }
            }
            return None;
        }
        let facts = self.file(file);
        if let Some(si) = facts
            .symbols
            .iter()
            .position(|s| s.owner.is_none() && s.name == symbol)
        {
            return Some(Node {
                file,
                symbol: Some(si as u32),
            });
        }
        let imports = &self.index(file).imports_by_local.get(symbol)?;
        for &ii in *imports {
            let import = &facts.imports[ii];
            if matches!(import.imported.as_str(), "*" | "") {
                continue;
            }
            if let Some(node) = self
                .resolve_import_symbol(file, ii, symbol)
                .into_iter()
                .next()
            {
                return Some(node);
            }
        }
        None
    }

    /// Rust has no optional arguments: a call with another number of them
    /// cannot mean `node`.
    fn takes_arguments(&self, file: u32, call: &CallFacts, node: Node) -> bool {
        if self.file(file).language != GraphLanguage::Rust {
            return true;
        }
        let Some(sym) = self.sym(node).filter(|sym| {
            matches!(
                sym.kind,
                GraphSymbolKind::Function | GraphSymbolKind::Method
            )
        }) else {
            return true;
        };
        let (given, wanted) = (call.args.len(), sym.params.len());
        // `Type::method(value, ..)` passes `self` as an ordinary argument.
        given == wanted || (matches!(call.callee, Callee::Path(_)) && given == wanted + 1)
    }

    fn name_only(&self, file: u32, call: &CallFacts, name: &str, pool: Pool) -> Outcome {
        let family = family_of(self.file(file).language);
        let pools = match pool {
            Pool::Free => &self.by_name_free,
            Pool::Method => &self.by_name_method,
        };
        let Some(candidates) = pools.get(&family).and_then(|map| map.get(name)) else {
            return Outcome::Counted;
        };
        if candidates.is_empty() {
            return Outcome::Counted;
        }
        if COMMON_STD_METHODS.contains(&name) || candidates.len() > MAX_CANDIDATES {
            return Outcome::Counted;
        }
        let mut nodes = self.filter_candidates(file, call, candidates.clone());
        let before = nodes.len();
        nodes.retain(|&node| self.takes_arguments(file, call, node));
        let wrong_arity = nodes.len() < before;
        let (nodes, filtered) = self.filter_by_dependencies(file, pool, nodes);
        let filtered = filtered || wrong_arity;
        if nodes.is_empty() {
            return if filtered {
                Outcome::External
            } else {
                Outcome::Counted
            };
        }
        Outcome::Ambiguous {
            nodes,
            basis: GraphEdgeBasis::NameOnly,
        }
    }
}

#[derive(Clone, Copy)]
enum Pool {
    Free,
    Method,
}

fn is_simple_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn is_unwrap_method(name: &str) -> bool {
    matches!(
        name,
        "unwrap" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else" | "expect"
    )
}

/// Removes one `Result<T, E>` / `Option<T>` layer from a declared type.
fn unwrap_result_option(text: &str) -> String {
    let s = text.trim();
    let Some(lt) = s.find('<') else {
        return text.to_string();
    };
    let head = s[..lt].trim();
    let head_name = head.rsplit("::").next().unwrap_or(head).trim();
    if !matches!(head_name, "Result" | "Option") {
        return text.to_string();
    }
    let tail = &s[lt + 1..];
    let Some(close) = matching_angle(tail) else {
        return text.to_string();
    };
    let inner = &tail[..close];
    let args = split_top_level_args(inner);
    let picked = if head_name == "Result" {
        args.first().copied()
    } else {
        args.iter().rev().find(|a| !a.is_empty()).copied()
    };
    picked.unwrap_or("").trim().to_string()
}

fn is_known_std_type(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "str"
            | "Vec"
            | "VecDeque"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "Option"
            | "Result"
            | "Box"
            | "Rc"
            | "Arc"
            | "Path"
            | "PathBuf"
            | "OsStr"
            | "OsString"
            | "Mutex"
            | "RwLock"
            | "RefCell"
            | "Cell"
            | "Pin"
            | "Cow"
            | "Duration"
            | "Instant"
            | "SystemTime"
            | "State"
            | "Command"
            | "ExitStatus"
            | "Child"
            | "BufReader"
            | "BufWriter"
            | "Read"
            | "Write"
            | "Iterator"
            | "IntoIterator"
            | "Default"
            | "Clone"
            | "Debug"
            | "Display"
            | "Send"
            | "Sync"
            | "Future"
            | "Error"
            | "Regex"
            | "Value"
    )
}

fn file_is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let python = name.ends_with(".py") || name.ends_with(".pyi");
    path.split('/').any(|s| s == "tests" || s == "__tests__")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (python && (name.starts_with("test_") || name.ends_with("_test.py")))
}

fn is_web_std_method(name: &str) -> bool {
    const METHODS: &[&str] = &[
        "addEventListener",
        "removeEventListener",
        "dispatchEvent",
        "preventDefault",
        "stopPropagation",
        "stopImmediatePropagation",
        "querySelector",
        "querySelectorAll",
        "getElementById",
        "getElementsByClassName",
        "getElementsByTagName",
        "getElementsByName",
        "createElement",
        "createElementNS",
        "createTextNode",
        "appendChild",
        "removeChild",
        "replaceChild",
        "insertBefore",
        "append",
        "prepend",
        "remove",
        "cloneNode",
        "contains",
        "matches",
        "closest",
        "getAttribute",
        "setAttribute",
        "removeAttribute",
        "hasAttribute",
        "toggleAttribute",
        "getBoundingClientRect",
        "getClientRects",
        "scrollIntoView",
        "scrollTo",
        "scrollBy",
        "focus",
        "blur",
        "click",
        "select",
        "setSelectionRange",
        "checkValidity",
        "reportValidity",
        "requestSubmit",
        "reset",
        "submit",
        "play",
        "pause",
        "load",
        "reload",
        "showModal",
        "close",
        "show",
        "connect",
        "disconnect",
        "send",
        "postMessage",
        "setPointerCapture",
        "releasePointerCapture",
        "requestFullscreen",
        "exitFullscreen",
        "requestAnimationFrame",
        "cancelAnimationFrame",
        "setTimeout",
        "clearTimeout",
        "setInterval",
        "clearInterval",
        "fetch",
        "open",
        "pushState",
        "replaceState",
        "map",
        "then",
        "catch",
        "finally",
        "forEach",
        "filter",
        "reduce",
        "reduceRight",
        "some",
        "every",
        "flat",
        "flatMap",
        "includes",
        "indexOf",
        "lastIndexOf",
        "slice",
        "splice",
        "concat",
        "join",
        "split",
        "trim",
        "trimStart",
        "trimEnd",
        "toLowerCase",
        "toUpperCase",
        "startsWith",
        "endsWith",
        "padStart",
        "padEnd",
        "replaceAll",
        "repeat",
        "charAt",
        "charCodeAt",
        "push",
        "pop",
        "shift",
        "unshift",
        "sort",
        "reverse",
        "find",
        "findIndex",
        "findLast",
        "keys",
        "values",
        "entries",
        "assign",
        "freeze",
        "stringify",
        "parse",
        "log",
        "warn",
        "error",
        "info",
        "debug",
        "write",
        "writeFile",
        "readFile",
        "existsSync",
        "mkdirSync",
        "statSync",
        "readdirSync",
    ];
    METHODS.contains(&name)
}

fn dedupe(nodes: &mut Vec<Node>) {
    nodes.sort();
    nodes.dedup();
}

fn decide(mut nodes: Vec<Node>, basis: GraphEdgeBasis) -> Option<Outcome> {
    dedupe(&mut nodes);
    match nodes.len() {
        0 => None,
        1 => Some(Outcome::Resolved {
            node: nodes[0],
            basis,
        }),
        n if n > MAX_CANDIDATES => Some(Outcome::Counted),
        _ => Some(Outcome::Ambiguous { nodes, basis }),
    }
}

fn split_top_level_args(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(text[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

fn peel_type(text: &str, method: &str) -> Option<Peeled> {
    peel_type_mode(text, method, true)
}

/// Reduces a declared type to the type that receives the call. `&`, `Box`,
/// `Rc`, `Arc`, `Pin`, `Cow`, guards and `Ref`/`RefMut` always deref; `Option`,
/// `Result`, `Mutex`, `RwLock` and `RefCell` keep their own methods unless
/// `peel_result` is false (an unknown local without `?`/`unwrap`/`expect`).
fn peel_type_mode(text: &str, method: &str, peel_result: bool) -> Option<Peeled> {
    let mut s = text.trim();
    for _ in 0..32 {
        s = s.trim();
        s = s.trim_start_matches("&").trim_start();
        if let Some(rest) = s.strip_prefix("mut ") {
            s = rest.trim_start();
            continue;
        }
        if s.starts_with('\'') {
            // Lifetime: skip it, the type follows.
            match s.split_once(char::is_whitespace) {
                Some((_, rest)) => {
                    s = rest.trim_start();
                    continue;
                }
                None => return None,
            }
        }
        if let Some(rest) = s.strip_prefix("dyn ").or_else(|| s.strip_prefix("impl ")) {
            s = rest.trim_start();
            continue;
        }
        if let Some(lt) = s.find('<') {
            let head = s[..lt].trim();
            let tail = &s[lt + 1..];
            let close = matching_angle(tail)?;
            let inner = &tail[..close];
            let head_name = head.rsplit("::").next().unwrap_or(head).trim();
            if matches!(
                head_name,
                "Box"
                    | "Rc"
                    | "Arc"
                    | "Pin"
                    | "Cow"
                    | "MutexGuard"
                    | "RwLockReadGuard"
                    | "RwLockWriteGuard"
                    | "Ref"
                    | "RefMut"
                    | "State"
                    | "Res"
            ) {
                let args = split_top_level_args(inner);
                let picked = args.iter().rev().find(|a| !a.is_empty()).copied();
                s = picked?.trim();
                continue;
            }
            if matches!(head_name, "Option" | "Result") && !peel_result {
                return Some(Peeled::Type(head_name.to_string()));
            }
            if matches!(
                head_name,
                "Option" | "Result" | "Mutex" | "RwLock" | "RefCell" | "Cell"
            ) {
                if is_own_method(head_name, method) {
                    return Some(Peeled::External);
                }
                let args = split_top_level_args(inner);
                let picked = if head_name == "Result" {
                    args.first().copied()
                } else {
                    args.iter().rev().find(|a| !a.is_empty()).copied()
                };
                s = picked?.trim();
                continue;
            }
            return Some(Peeled::Type(head.to_string()));
        }
        let raw = s.trim();
        if !raw.is_empty()
            && raw
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        {
            return Some(Peeled::Type(raw.to_string()));
        }
        let raw = s.rsplit("::").next().unwrap_or(s).trim();
        let name: String = raw
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            return None;
        }
        return Some(Peeled::Type(name));
    }
    None
}

fn matching_angle(tail: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, ch) in tail.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}
