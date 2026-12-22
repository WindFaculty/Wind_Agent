//! Resolves one call site to workspace symbols.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use windagent_protocol::v3::{GraphEdgeBasis, GraphLanguage, GraphSymbolKind};

use crate::facts::{CallFacts, Callee, FileFacts, ImportFacts, Receiver, SymbolFacts};
use crate::graph::Node;
use crate::semantic::SemanticIndex;

use super::MAX_CANDIDATES;
use super::module::{self, Paths};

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

/// Per-file lookup tables built once before resolving calls.
#[derive(Default)]
pub(super) struct FileIndex {
    /// Symbols called by bare name: no owner.
    pub(super) free_by_name: HashMap<String, Vec<u32>>,
    /// All symbols by name.
    pub(super) by_name: HashMap<String, Vec<u32>>,
    /// `(owner, name)` to symbol indexes.
    owner_name: HashMap<(String, String), Vec<u32>>,
    /// Struct/class/trait/interface/type-alias symbols by name.
    types: HashMap<String, u32>,
    /// `(owner, field)` to declared type text.
    fields: HashMap<(String, String), String>,
    /// Import index by local name.
    imports_by_local: HashMap<String, Vec<usize>>,
    /// Type name to trait names of its implementations in this file.
    implementing: HashMap<String, Vec<String>>,
}

pub(super) struct Resolver<'a> {
    pub(super) files: &'a [Arc<FileFacts>],
    pub(super) paths: Paths,
    pub(super) indexes: Vec<FileIndex>,
    by_name_free: HashMap<String, Vec<Node>>,
    by_name_method: HashMap<String, Vec<Node>>,
    /// Rust crate root (`crates/x/src`) to its files.
    crate_files: HashMap<String, Vec<u32>>,
    /// `(crate root, type name)` to files that define the type.
    crate_types: HashMap<(String, String), Vec<u32>>,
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
    pub(super) fn new(files: &'a [Arc<FileFacts>], paths: Paths) -> Self {
        let mut indexes = Vec::with_capacity(files.len());
        let mut by_name_free: HashMap<String, Vec<Node>> = HashMap::new();
        let mut by_name_method: HashMap<String, Vec<Node>> = HashMap::new();
        let mut crate_files: HashMap<String, Vec<u32>> = HashMap::new();
        let mut crate_types: HashMap<(String, String), Vec<u32>> = HashMap::new();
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
                if let Some(owner) = &sym.owner {
                    index
                        .owner_name
                        .entry((owner.clone(), sym.name.clone()))
                        .or_default()
                        .push(sidx);
                    by_name_method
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
                    by_name_free.entry(sym.name.clone()).or_default().push(node);
                }
                if is_type_kind(sym.kind) && sym.owner.is_none() {
                    index.types.entry(sym.name.clone()).or_insert(sidx);
                }
            }
            for field in &file.fields {
                index
                    .fields
                    .entry((field.owner.clone(), field.name.clone()))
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
                && let Some(root) = module::rust_src_root(&file.path)
            {
                crate_files.entry(root.clone()).or_default().push(fidx);
                for sym in &file.symbols {
                    if is_type_kind(sym.kind) && sym.owner.is_none() {
                        crate_types
                            .entry((root.clone(), sym.name.clone()))
                            .or_default()
                            .push(fidx);
                    }
                }
            }
            indexes.push(index);
        }
        Self {
            files,
            paths,
            indexes,
            by_name_free,
            by_name_method,
            crate_files,
            crate_types,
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

    fn line_in_inline_test(facts: &FileFacts, line: u32) -> bool {
        facts
            .symbols
            .iter()
            .any(|s| s.is_test && s.start_line <= line && line <= s.end_line)
    }

    /// Module file for an import, plus the symbol name to look up inside it.
    pub(super) fn module_file_import(
        &self,
        cur_file: u32,
        import: &ImportFacts,
    ) -> Option<(u32, String)> {
        let facts = self.file(cur_file);
        let inside_test =
            facts.language == GraphLanguage::Rust && Self::line_in_inline_test(facts, import.line);
        let explicit = match import.imported.as_str() {
            "*" | "" | "self" => None,
            other => Some(other.to_string()),
        };
        let resolve = |module: &str| -> Option<u32> {
            if inside_test
                && module.split("::").next() == Some("super")
                && let Some(found) =
                    module::module_file_super_test(&self.paths, &facts.path, module)
            {
                return Some(found);
            }
            module::module_file(&self.paths, &facts.path, facts.language, module)
        };
        if let Some(target) = resolve(&import.module) {
            return Some((target, explicit.unwrap_or_default()));
        }
        if facts.language == GraphLanguage::Rust
            && let Some((prefix, last)) = import.module.rsplit_once("::")
            && let Some(target) = resolve(prefix)
        {
            return Some((target, explicit.unwrap_or_else(|| last.to_string())));
        }
        None
    }

    fn module_for_call(&self, cur_file: u32, module: &str, inside_test: bool) -> Option<u32> {
        let facts = self.file(cur_file);
        if facts.language == GraphLanguage::Rust
            && inside_test
            && module.split("::").next() == Some("super")
            && let Some(found) = module::module_file_super_test(&self.paths, &facts.path, module)
        {
            return Some(found);
        }
        if let Some(found) = module::module_file(&self.paths, &facts.path, facts.language, module) {
            return Some(found);
        }
        if facts.language == GraphLanguage::Rust
            && let Some(found) = module::rust_relative_module_file(&self.paths, &facts.path, module)
        {
            return Some(found);
        }
        None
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
            Callee::Method(receiver) => self.resolve_method(file, call, receiver, prior),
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
        if let Some(outcome) = decide(local, GraphEdgeBasis::SameFile) {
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
                if self.module_file_import(file, import).is_some() {
                    imported.extend(self.resolve_import_symbol(file, import, &call.name));
                } else {
                    external_import = true;
                }
            }
        }
        for import in facts.imports.iter().filter(|i| i.imported == "*") {
            imported.extend(self.resolve_import_symbol(file, import, &call.name));
        }
        dedupe(&mut imported);
        if let Some(outcome) = decide(imported, GraphEdgeBasis::Import) {
            return outcome;
        }
        if external_import {
            return Outcome::External;
        }
        self.name_only(&call.name, Pool::Free)
    }

    /// Symbols an import brings into `cur_file`, for a use of `wanted`.
    fn resolve_import_symbol(
        &self,
        cur_file: u32,
        import: &ImportFacts,
        wanted: &str,
    ) -> Vec<Node> {
        let Some((target, name)) = self.module_file_import(cur_file, import) else {
            return Vec::new();
        };
        let name = if name.is_empty() { wanted } else { &name };
        self.lookup_exported(target, name)
    }

    fn lookup_exported(&self, file: u32, name: &str) -> Vec<Node> {
        let mut visited = HashSet::new();
        self.lookup_exported_inner(file, name, &mut visited, 0)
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
        for import in facts.imports.iter().filter(|i| i.reexport) {
            let wanted = if import.imported == "*" {
                name
            } else if import.imported == name || import.local == name {
                import.imported.as_str()
            } else {
                continue;
            };
            if let Some((target, _)) = self.module_file_import(file, import) {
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
            return self.name_only_for_path(&call.name);
        }
        let last = q.rsplit("::").next().unwrap_or(q);
        let upper_last = last.chars().next().is_some_and(|c| c.is_uppercase());

        // `Self::f`.
        if last == "Self" {
            if let Some(owner) = self.enclosing_owner(file, call) {
                let cands = self.methods_in_scope(file, &owner, &call.name);
                if let Some(outcome) = decide(cands, GraphEdgeBasis::Path) {
                    return outcome;
                }
            }
            return Outcome::External;
        }

        // Single-segment type: `Type::f`.
        if !q.contains("::") {
            if self.index(file).types.contains_key(q) {
                let cands = self.methods_in_scope(file, q, &call.name);
                if let Some(outcome) = decide(cands, GraphEdgeBasis::Path) {
                    return outcome;
                }
            }
            if upper_last {
                match self.imported_type_methods(file, q, &call.name) {
                    Some(TypeLookup::Found(nodes)) => {
                        if let Some(outcome) = decide(nodes, GraphEdgeBasis::Path) {
                            return outcome;
                        }
                    }
                    Some(TypeLookup::Missing) => {}
                    Some(TypeLookup::External) => return Outcome::External,
                    None => return Outcome::External,
                }
            }
        }

        // Module path as written (`module::f`, `crate::x::f`, `module::Type::f`).
        if q.contains("::") || q.chars().next().is_some_and(|c| c.is_lowercase()) {
            let cands = self.call_in_module(file, q, &call.name, inside_test);
            if let Some(outcome) = decide(cands, GraphEdgeBasis::Path) {
                return outcome;
            }
        }

        // Qualifier starts with an imported alias (module or imported type).
        for expanded in self.expand_alias(file, q) {
            let cands = self.call_in_module(file, &expanded, &call.name, inside_test);
            if let Some(outcome) = decide(cands, GraphEdgeBasis::Path) {
                return outcome;
            }
        }
        if !q.contains("::")
            && let Some(lookup) = self.imported_type_methods(file, q, &call.name)
        {
            match lookup {
                TypeLookup::Found(nodes) => {
                    if let Some(outcome) = decide(nodes, GraphEdgeBasis::Path) {
                        return outcome;
                    }
                }
                TypeLookup::External => return Outcome::External,
                TypeLookup::Missing => {}
            }
        }
        if upper_last {
            Outcome::External
        } else {
            self.name_only_for_path(&call.name)
        }
    }

    fn name_only_for_path(&self, name: &str) -> Outcome {
        self.name_only(name, Pool::Free)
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
            match rest {
                Some(tail) => {
                    out.push(format!("{module}::{tail}"));
                    if facts.language == GraphLanguage::Rust && imported != "self" {
                        out.push(format!("{module}::{imported}::{tail}"));
                    }
                }
                None => {
                    if facts.language == GraphLanguage::Rust && imported != "self" {
                        out.push(format!("{module}::{imported}"));
                    }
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
        call: &CallFacts,
        receiver: &Receiver,
        prior: &[Option<Node>],
    ) -> Outcome {
        match receiver {
            Receiver::SelfValue => {
                let Some(owner) = self.enclosing_owner(file, call) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                let cands = self.methods_in_scope(file, &owner, &call.name);
                decide(cands, GraphEdgeBasis::SelfType)
                    .unwrap_or_else(|| self.name_only(&call.name, Pool::Method))
            }
            Receiver::SelfField(path) => {
                let Some(owner) = self.enclosing_owner(file, call) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                if path.is_empty() {
                    let cands = self.methods_in_scope(file, &owner, &call.name);
                    return decide(cands, GraphEdgeBasis::SelfType)
                        .unwrap_or_else(|| self.name_only(&call.name, Pool::Method));
                }
                let Some(text) = self.final_field_text(file, owner, path) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                self.finish_peeled(file, call, &text, GraphEdgeBasis::TypeHint)
            }
            Receiver::Local {
                type_text, fields, ..
            } => {
                let Some(text) = type_text else {
                    return self.name_only(&call.name, Pool::Method);
                };
                if fields.is_empty() {
                    return self.finish_peeled(file, call, text, GraphEdgeBasis::TypeHint);
                }
                let Some(Peeled::Type(base)) = peel_type(text, "") else {
                    return self.name_only(&call.name, Pool::Method);
                };
                let Some(final_text) = self.final_field_text(file, base, fields) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                self.finish_peeled(file, call, &final_text, GraphEdgeBasis::TypeHint)
            }
            Receiver::CallResult(index) => {
                let Some(target) = prior.get(*index as usize).and_then(|n| *n) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                let Some(ret) = self.sym(target).and_then(|s| s.return_type.as_deref()) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                let name = match peel_type(ret, &call.name) {
                    Some(Peeled::Type(name)) => name,
                    Some(Peeled::External) => return Outcome::External,
                    None => return self.name_only(&call.name, Pool::Method),
                };
                let Some(current) = self.self_or(name, file, call) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                match self.methods_on_type(file, &current, &call.name) {
                    TypeLookup::Found(nodes) => decide(nodes, GraphEdgeBasis::TypeHint)
                        .unwrap_or_else(|| self.name_only(&call.name, Pool::Method)),
                    other => {
                        if target.file != file
                            && let TypeLookup::Found(nodes) =
                                self.methods_on_type(target.file, &current, &call.name)
                        {
                            return decide(nodes, GraphEdgeBasis::TypeHint)
                                .unwrap_or_else(|| self.name_only(&call.name, Pool::Method));
                        }
                        match other {
                            TypeLookup::External => Outcome::External,
                            _ => self.name_only(&call.name, Pool::Method),
                        }
                    }
                }
            }
            Receiver::Other => self.name_only(&call.name, Pool::Method),
        }
    }

    fn finish_peeled(
        &self,
        file: u32,
        call: &CallFacts,
        text: &str,
        basis: GraphEdgeBasis,
    ) -> Outcome {
        match peel_type(text, &call.name) {
            Some(Peeled::Type(name)) => {
                let Some(current) = self.self_or(name, file, call) else {
                    return self.name_only(&call.name, Pool::Method);
                };
                match self.methods_on_type(file, &current, &call.name) {
                    TypeLookup::Found(nodes) => decide(nodes, basis)
                        .unwrap_or_else(|| self.name_only(&call.name, Pool::Method)),
                    TypeLookup::Missing => self.name_only(&call.name, Pool::Method),
                    TypeLookup::External => Outcome::External,
                }
            }
            Some(Peeled::External) => Outcome::External,
            None => self.name_only(&call.name, Pool::Method),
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

    /// Declared type text of the last field in `owner.a.b`.
    fn final_field_text(&self, file: u32, owner: String, fields: &[String]) -> Option<String> {
        let mut current = owner;
        let (last, intermediates) = fields.split_last()?;
        for segment in intermediates {
            let text = self.field_text(file, &current, segment)?;
            match peel_type(&text, "") {
                Some(Peeled::Type(next)) => current = next,
                _ => return None,
            }
        }
        self.field_text(file, &current, last)
    }

    fn field_text(&self, file: u32, owner: &str, field: &str) -> Option<String> {
        let key = (owner.to_string(), field.to_string());
        if let Some(text) = self.index(file).fields.get(&key) {
            return Some(text.clone());
        }
        let facts = self.file(file);
        for import in &facts.imports {
            if import.local != owner && import.imported != owner {
                continue;
            }
            if let Some((target, _)) = self.module_file_import(file, import)
                && let Some(text) = self.index(target).fields.get(&key)
            {
                return Some(text.clone());
            }
        }
        if facts.language == GraphLanguage::Rust
            && let Some(root) = module::rust_src_root(&facts.path)
            && let Some(files) = self.crate_types.get(&(root, owner.to_string()))
        {
            for &fi in files {
                if fi != file
                    && let Some(text) = self.index(fi).fields.get(&key)
                {
                    return Some(text.clone());
                }
            }
        }
        None
    }

    /// Methods named `name` on `owner` in `file`, including default methods
    /// of traits implemented for `owner`.
    fn methods_owner_in(&self, file: u32, owner: &str, name: &str) -> Vec<Node> {
        let index = self.index(file);
        let mut out = Vec::new();
        if let Some(list) = index.owner_name.get(&(owner.to_string(), name.to_string())) {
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
                    .get(&(trait_name.clone(), name.to_string()))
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
        let Some(root) = module::rust_src_root(&facts.path) else {
            return first;
        };
        let Some(files) = self.crate_files.get(&root) else {
            return first;
        };
        let mut out = Vec::new();
        for &fi in files {
            if fi != anchor_file {
                out.extend(self.methods_owner_in(fi, owner, name));
            }
        }
        dedupe(&mut out);
        out
    }

    /// File that defines the type `type_name` reachable from module file `tf`.
    fn type_defining_file(&self, tf: u32, type_name: &str) -> Option<u32> {
        let facts = self.file(tf);
        let has_type = facts
            .symbols
            .iter()
            .any(|s| s.owner.is_none() && s.name == type_name && is_type_kind(s.kind));
        if has_type {
            return Some(tf);
        }
        for node in self.lookup_exported(tf, type_name) {
            if let Some(sym) = self.sym(node)
                && is_type_kind(sym.kind)
                && sym.owner.is_none()
            {
                return Some(node.file);
            }
        }
        if facts.language == GraphLanguage::Rust
            && let Some(root) = module::rust_src_root(&facts.path)
            && let Some(files) = self.crate_types.get(&(root, type_name.to_string()))
            && let Some(&fi) = files.first()
        {
            return Some(fi);
        }
        None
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
        let mut missing = false;
        let mut external = false;
        for &ii in list {
            let import = &facts.imports[ii];
            if matches!(import.imported.as_str(), "*" | "" | "self") {
                continue;
            }
            tried = true;
            let Some((tf, _)) = self.module_file_import(file, import) else {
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
                    let nodes = self.methods_in_scope(def_file, owner, method);
                    let nodes = if nodes.is_empty() && owner != local_type {
                        self.methods_in_scope(def_file, local_type, method)
                    } else {
                        nodes
                    };
                    if nodes.is_empty() {
                        missing = true;
                    } else {
                        found.extend(nodes);
                    }
                }
                None => missing = true,
            }
        }
        if !tried {
            return None;
        }
        if !found.is_empty() {
            Some(TypeLookup::Found(found))
        } else if external && !missing {
            Some(TypeLookup::External)
        } else {
            Some(TypeLookup::Missing)
        }
    }

    fn methods_on_type(&self, caller: u32, type_name: &str, method: &str) -> TypeLookup {
        if self.index(caller).types.contains_key(type_name) {
            let nodes = self.methods_in_scope(caller, type_name, method);
            return if nodes.is_empty() {
                TypeLookup::Missing
            } else {
                TypeLookup::Found(nodes)
            };
        }
        // Methods with this owner in the caller's crate prove the type lives here
        // even when a partial parse lost its type declaration.
        let local = self.methods_in_scope(caller, type_name, method);
        if !local.is_empty() {
            return TypeLookup::Found(local);
        }
        if let Some(lookup) = self.imported_type_methods(caller, type_name, method) {
            return lookup;
        }
        let facts = self.file(caller);
        if facts.language == GraphLanguage::Rust
            && let Some(root) = module::rust_src_root(&facts.path)
            && let Some(files) = self.crate_types.get(&(root, type_name.to_string()))
        {
            for &fi in files {
                let nodes = self.methods_in_scope(fi, type_name, method);
                if !nodes.is_empty() {
                    return TypeLookup::Found(nodes);
                }
            }
            return TypeLookup::Missing;
        }
        TypeLookup::External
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
                .resolve_import_symbol(file, import, symbol)
                .into_iter()
                .next()
            {
                return Some(node);
            }
        }
        None
    }

    fn name_only(&self, name: &str, pool: Pool) -> Outcome {
        let map = match pool {
            Pool::Free => &self.by_name_free,
            Pool::Method => &self.by_name_method,
        };
        let Some(candidates) = map.get(name) else {
            return Outcome::External;
        };
        if candidates.is_empty() {
            return Outcome::External;
        }
        if COMMON_STD_METHODS.contains(&name) || candidates.len() > MAX_CANDIDATES {
            return Outcome::Counted;
        }
        Outcome::Ambiguous {
            nodes: candidates.clone(),
            basis: GraphEdgeBasis::NameOnly,
        }
    }
}

#[derive(Clone, Copy)]
enum Pool {
    Free,
    Method,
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

/// Reduces a declared type to the type that receives the call. `&`, `Box`,
/// `Rc`, `Arc`, `Pin`, `Cow`, guards and `Ref`/`RefMut` always deref; `Option`,
/// `Result`, `Mutex`, `RwLock` and `RefCell` keep their own methods.
fn peel_type(text: &str, method: &str) -> Option<Peeled> {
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
            ) {
                let args = split_top_level_args(inner);
                let picked = args.iter().rev().find(|a| !a.is_empty()).copied();
                s = picked?.trim();
                continue;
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
            return Some(Peeled::Type(head_name.to_string()));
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
