//! P18.4 L3 architecture: a deterministic model derived from L1 facts and L2
//! relations.
//!
//! The model is pure data plus derivation: facts in (capabilities, packages,
//! module layout, symbols, routing rows, invariants, dependencies), entities
//! out (`Capability`, `Subsystem`, `Responsibility`, `Boundary`, `Flow`,
//! `EntryPoint`, `Invariant`). Nothing here reads the filesystem or a model;
//! the adapter maps a [`crate::planner::ArchitectureFacts`] bundle from the
//! code index.
//!
//! Routing is deterministic token scoring over the derived vocabulary:
//!
//! ```text
//! package name (8) > responsibility label (4) > symbol name (2) > path (1)
//!
//! score(area) = Σ over task tokens of max-weight match × idf(token)
//! ```
//!
//! `idf` counts how many areas know the token, so a token that names every
//! capability cannot push any of them up. The same facts always produce the
//! same ranking (P18 exit gate).

use std::collections::{BTreeMap, BTreeSet};

/// One architecture fact bundle handed to the model by the adapter (P18.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchitectureFacts {
    pub workspace: String,
    pub capabilities: Vec<CapabilityFacts>,
}

impl ArchitectureFacts {
    pub fn new(workspace: impl Into<String>) -> Self {
        Self {
            workspace: workspace.into(),
            capabilities: Vec::new(),
        }
    }
}

/// Facts for one package: its capability area, layout and documented
/// responsibilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityFacts {
    pub package: String,
    /// Capability area, e.g. `core/agent` or `adapters`.
    pub area: String,
    /// Package root directory, e.g. `core/agent/wind-agent`.
    pub root: String,
    /// Declared dependency package names.
    pub dependencies: Vec<String>,
    /// Package names this capability's files import (cross-capability, from
    /// resolved L2 import edges).
    pub imports: Vec<String>,
    /// Package names this capability's symbols call (cross-capability, from
    /// resolved L2 call edges).
    pub calls: Vec<String>,
    /// Module directories under the package root (`src/execution`, ...).
    pub modules: Vec<String>,
    pub files: Vec<FactFile>,
    pub symbols: Vec<FactSymbol>,
    pub documents: Vec<FactDocument>,
    /// Crate entry files (`src/lib.rs`, `src/main.rs`, `src/bin/*.rs`).
    pub entry_points: Vec<String>,
}

/// One L1 file fact. `test` files never contribute routing vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactFile {
    pub path: String,
    pub content_hash: String,
    pub test: bool,
}

/// One L1 symbol fact. `test` symbols never contribute routing vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactSymbol {
    pub name: String,
    pub qualified_name: String,
    pub path: String,
    pub test: bool,
}

/// One documentation fact: headings, routing rows and invariants (P17.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactDocument {
    pub path: String,
    pub headings: Vec<String>,
    pub responsibilities: Vec<FactResponsibility>,
    pub invariants: Vec<String>,
}

/// One routing row: responsibility label plus resolved target paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactResponsibility {
    pub label: String,
    pub targets: Vec<String>,
}

/// One module directory inside a capability.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Subsystem {
    pub path: String,
}

/// One documented responsibility: a routing-row label plus its targets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Responsibility {
    pub label: String,
    pub targets: Vec<String>,
    /// Document the row came from (audit trail; documentation authority).
    pub source: String,
}

/// One directory a capability owns. Boundaries never cross capabilities.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Boundary {
    pub path: String,
    pub capability: String,
}

/// One crate entry point.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EntryPoint {
    pub path: String,
    pub capability: String,
}

/// One documented invariant of a capability.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Invariant {
    pub text: String,
    pub source: String,
}

/// How one capability depends on another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FlowKind {
    /// Declared package dependency.
    DependsOn,
    /// Resolved cross-capability import edge.
    Imports,
    /// Resolved cross-capability call edge.
    Calls,
}

impl FlowKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::Imports => "imports",
            Self::Calls => "calls",
        }
    }
}

/// One capability-level flow (P18.4).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flow {
    pub from: String,
    pub to: String,
    pub kind: FlowKind,
}

/// One non-test symbol of a capability.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CapabilitySymbol {
    pub name: String,
    pub qualified_name: String,
    pub path: String,
}

/// One derived capability (P18.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// Packages that share this capability area, sorted.
    pub packages: Vec<String>,
    pub area: String,
    pub root: String,
    pub subsystems: Vec<Subsystem>,
    pub responsibilities: Vec<Responsibility>,
    pub symbols: Vec<CapabilitySymbol>,
    pub entry_points: Vec<EntryPoint>,
    pub boundaries: Vec<Boundary>,
    /// Areas this capability depends on, sorted.
    pub depends_on: Vec<String>,
}

impl Capability {
    /// True when `path` sits inside this capability's root boundary.
    pub fn owns(&self, path: &str) -> bool {
        self.root.is_empty() || path == self.root || path.starts_with(&format!("{}/", self.root))
    }
}

/// Where a routing token was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RouteSource {
    Package,
    Responsibility,
    Symbol,
    Path,
}

impl RouteSource {
    pub const fn weight(self) -> u8 {
        match self {
            Self::Package => 8,
            Self::Responsibility => 4,
            Self::Symbol => 2,
            Self::Path => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Responsibility => "responsibility",
            Self::Symbol => "symbol",
            Self::Path => "path",
        }
    }
}

/// One token match contributing to a capability score.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RouteHit {
    pub token: String,
    pub source: RouteSource,
    pub weight: u8,
}

/// Ranked routing result for one area.
#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityMatch {
    pub area: String,
    pub score: f64,
    pub evidence: Vec<RouteHit>,
}

#[derive(Debug, Clone, Default)]
struct AreaVocabulary {
    package: BTreeSet<String>,
    responsibility: BTreeSet<String>,
    symbol: BTreeSet<String>,
    path: BTreeSet<String>,
}

impl AreaVocabulary {
    fn contains(&self, source: RouteSource, token: &str) -> bool {
        match source {
            RouteSource::Package => self.package.contains(token),
            RouteSource::Responsibility => self.responsibility.contains(token),
            RouteSource::Symbol => self.symbol.contains(token),
            RouteSource::Path => self.path.contains(token),
        }
    }

    /// How many distinct tokens this area knows. Used only to break exact
    /// score ties: the narrower the area, the more a matched token says about
    /// it (see [`ArchitectureModel::route`]).
    fn len(&self) -> usize {
        self.package.len() + self.responsibility.len() + self.symbol.len() + self.path.len()
    }
}

/// P18.4: the deterministic architecture model.
#[derive(Debug, Clone, Default)]
pub struct ArchitectureModel {
    workspace: String,
    capabilities: Vec<Capability>,
    flows: Vec<Flow>,
    boundaries: Vec<Boundary>,
    entry_points: Vec<EntryPoint>,
    invariants: Vec<Invariant>,
    vocabulary: BTreeMap<String, AreaVocabulary>,
}

impl ArchitectureModel {
    /// Derive the model from facts. Deterministic: capability, boundary, flow,
    /// entry-point and invariant order is canonical.
    pub fn derive(facts: ArchitectureFacts) -> Self {
        let mut by_area: BTreeMap<String, Vec<CapabilityFacts>> = BTreeMap::new();
        for capability in facts.capabilities {
            by_area
                .entry(capability.area.clone())
                .or_default()
                .push(capability);
        }

        let package_area: BTreeMap<String, String> = by_area
            .values()
            .flatten()
            .map(|capability| (capability.package.clone(), capability.area.clone()))
            .collect();

        let mut capabilities = Vec::new();
        let mut flows = BTreeSet::new();
        let mut boundaries = BTreeSet::new();
        let mut entry_points = BTreeSet::new();
        let mut invariants = BTreeSet::new();
        let mut vocabulary: BTreeMap<String, AreaVocabulary> = BTreeMap::new();

        for (area, parts) in &by_area {
            let mut subsystem_paths = BTreeSet::new();
            let mut responsibilities = BTreeSet::new();
            let mut symbols = BTreeSet::new();
            let mut entry_paths = BTreeSet::new();
            let mut depends_on = BTreeSet::new();
            let entry = vocabulary.entry(area.clone()).or_default();

            for part in parts {
                for token in tokens(&part.package) {
                    entry.package.insert(token);
                }
                for module in &part.modules {
                    subsystem_paths.insert(module.clone());
                }
                for file in &part.files {
                    if file.test {
                        continue;
                    }
                    for token in tokens(&file.path) {
                        entry.path.insert(token);
                    }
                }
                for symbol in &part.symbols {
                    if symbol.test {
                        continue;
                    }
                    for token in tokens(&symbol.name) {
                        entry.symbol.insert(token);
                    }
                    symbols.insert(CapabilitySymbol {
                        name: symbol.name.clone(),
                        qualified_name: symbol.qualified_name.clone(),
                        path: symbol.path.clone(),
                    });
                }
                for document in &part.documents {
                    for row in &document.responsibilities {
                        for token in tokens(&row.label) {
                            entry.responsibility.insert(token);
                        }
                        responsibilities.insert(Responsibility {
                            label: row.label.clone(),
                            targets: row.targets.clone(),
                            source: document.path.clone(),
                        });
                    }
                    for text in &document.invariants {
                        invariants.insert(Invariant {
                            text: text.clone(),
                            source: document.path.clone(),
                        });
                    }
                }
                for path in &part.entry_points {
                    entry_paths.insert(path.clone());
                }
                for dependency in &part.dependencies {
                    if let Some(target_area) = package_area.get(dependency) {
                        if target_area != area {
                            depends_on.insert(target_area.clone());
                            flows.insert(Flow {
                                from: area.clone(),
                                to: target_area.clone(),
                                kind: FlowKind::DependsOn,
                            });
                        }
                    }
                }
                for imported in &part.imports {
                    if let Some(target_area) = package_area.get(imported) {
                        if target_area != area {
                            depends_on.insert(target_area.clone());
                            flows.insert(Flow {
                                from: area.clone(),
                                to: target_area.clone(),
                                kind: FlowKind::Imports,
                            });
                        }
                    }
                }
                for called in &part.calls {
                    if let Some(target_area) = package_area.get(called) {
                        if target_area != area {
                            depends_on.insert(target_area.clone());
                            flows.insert(Flow {
                                from: area.clone(),
                                to: target_area.clone(),
                                kind: FlowKind::Calls,
                            });
                        }
                    }
                }
            }

            for path in &subsystem_paths {
                boundaries.insert(Boundary {
                    path: path.clone(),
                    capability: area.clone(),
                });
            }
            for path in &entry_paths {
                entry_points.insert(EntryPoint {
                    path: path.clone(),
                    capability: area.clone(),
                });
            }

            for part in parts {
                boundaries.insert(Boundary {
                    path: part.root.clone(),
                    capability: area.clone(),
                });
            }

            capabilities.push(Capability {
                packages: parts
                    .iter()
                    .map(|part| part.package.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                area: area.clone(),
                root: parts
                    .iter()
                    .map(|part| part.root.clone())
                    .min()
                    .unwrap_or_default(),
                subsystems: subsystem_paths
                    .into_iter()
                    .map(|path| Subsystem { path })
                    .collect(),
                responsibilities: responsibilities.into_iter().collect(),
                symbols: symbols.into_iter().collect(),
                entry_points: entry_paths
                    .into_iter()
                    .map(|path| EntryPoint {
                        path,
                        capability: area.clone(),
                    })
                    .collect(),
                boundaries: boundaries
                    .iter()
                    .filter(|boundary| boundary.capability == *area)
                    .cloned()
                    .collect(),
                depends_on: depends_on.into_iter().collect(),
            });
        }

        capabilities.sort_by(|a, b| a.area.cmp(&b.area).then_with(|| a.root.cmp(&b.root)));

        Self {
            workspace: facts.workspace,
            capabilities,
            flows: flows.into_iter().collect(),
            boundaries: boundaries.into_iter().collect(),
            entry_points: entry_points.into_iter().collect(),
            invariants: invariants.into_iter().collect(),
            vocabulary,
        }
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    pub fn capabilities(&self) -> &[Capability] {
        &self.capabilities
    }

    pub fn capability(&self, area: &str) -> Option<&Capability> {
        self.capabilities
            .iter()
            .find(|capability| capability.area == area)
    }

    pub fn flows(&self) -> &[Flow] {
        &self.flows
    }

    pub fn boundaries(&self) -> &[Boundary] {
        &self.boundaries
    }

    pub fn entry_points(&self) -> &[EntryPoint] {
        &self.entry_points
    }

    pub fn invariants(&self) -> &[Invariant] {
        &self.invariants
    }

    /// P18.4: rank capabilities for a task text. Only areas with at least one
    /// matched token are returned, ordered by score descending.
    ///
    /// Exact score ties are real: two areas that know the same task tokens at
    /// the same [`RouteSource`] weight accumulate the same `weight × idf`
    /// sum, and `idf` only knows how *many* areas share a token, never how
    /// much the token means *inside* one area. A catch-all area that happens
    /// to own the words is indistinguishable from a focused area those words
    /// define. So the tie breaks on vocabulary breadth: the narrower area
    /// wins, because a token is stronger evidence in the area it characterises
    /// than in the area it merely appears in. The area name stays the last key
    /// so the order is total and reproducible.
    pub fn route(&self, task: &str) -> Vec<CapabilityMatch> {
        let task_tokens = routing_tokens(task);
        if task_tokens.is_empty() {
            return Vec::new();
        }
        let total_areas = self.vocabulary.len();
        let mut ranked: Vec<(CapabilityMatch, usize)> = Vec::new();
        for (area, vocabulary) in &self.vocabulary {
            let mut score = 0.0f64;
            let mut evidence = Vec::new();
            for token in &task_tokens {
                let matched = [
                    RouteSource::Package,
                    RouteSource::Responsibility,
                    RouteSource::Symbol,
                    RouteSource::Path,
                ]
                .into_iter()
                .find(|source| vocabulary.contains(*source, token));
                let Some(source) = matched else { continue };
                let df = self.document_frequency(token);
                let idf = (1.0 + total_areas as f64 / (1.0 + df as f64)).ln();
                score += f64::from(source.weight()) * idf;
                evidence.push(RouteHit {
                    token: token.clone(),
                    source,
                    weight: source.weight(),
                });
            }
            if score > 0.0 {
                ranked.push((
                    CapabilityMatch {
                        area: area.clone(),
                        score,
                        evidence,
                    },
                    vocabulary.len(),
                ));
            }
        }
        ranked.sort_by(|(a, a_vocabulary), (b, b_vocabulary)| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a_vocabulary.cmp(b_vocabulary))
                .then_with(|| a.area.cmp(&b.area))
        });
        ranked.into_iter().map(|(matched, _)| matched).collect()
    }

    fn document_frequency(&self, token: &str) -> usize {
        self.vocabulary
            .values()
            .filter(|vocabulary| {
                [
                    RouteSource::Package,
                    RouteSource::Responsibility,
                    RouteSource::Symbol,
                    RouteSource::Path,
                ]
                .iter()
                .any(|source| vocabulary.contains(*source, token))
            })
            .count()
    }

    /// True when any capability's vocabulary contains the token. Unknown
    /// tokens are reported by the analyzer, never guessed into a plan.
    pub fn knows_token(&self, token: &str) -> bool {
        self.document_frequency(token) > 0
    }
}

/// Normalize a text into unique lowercase tokens of at least 3 characters.
/// CamelCase is split (`ContextPort` -> `context`, `port`); Unicode letters
/// are kept so Vietnamese task words survive as single tokens.
pub fn tokens(text: &str) -> Vec<String> {
    let mut unique = BTreeSet::new();
    let mut current = String::new();
    let mut previous: Option<char> = None;
    for character in text.chars() {
        if !character.is_alphanumeric() {
            flush(&mut current, &mut unique);
            previous = None;
            continue;
        }
        let boundary = character.is_uppercase()
            && previous
                .is_some_and(|previous| previous.is_lowercase() || previous.is_ascii_digit());
        if boundary {
            flush(&mut current, &mut unique);
        }
        current.extend(character.to_lowercase());
        previous = Some(character);
    }
    flush(&mut current, &mut unique);
    unique.into_iter().collect()
}

/// Tokens that never route: task meta-words and English glue.
pub fn routing_tokens(text: &str) -> Vec<String> {
    tokens(text)
        .into_iter()
        .filter(|token| !ROUTING_STOPWORDS.contains(&token.as_str()))
        .collect()
}

/// Words that never route, in both languages the task text may use.
///
/// The list is deliberately two-sided because the two sides used to disagree.
/// A Vietnamese task says `sửa lỗi cache sau khi file đổi` and every one of
/// those meta-words was dropped, while the English `fix the cache after the
/// file changes` kept `after` and `changes` — the same two words, in the other
/// language. Those survivors then earned a high `idf` against whatever crate
/// happened to contain a matching identifier, so a task about one capability
/// routed to another. Keep the two halves equivalent: a word belongs here on
/// one side if its counterpart is already here on the other.
const ROUTING_STOPWORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "from",
    "into",
    "that",
    "this",
    "are",
    "was",
    "not",
    "but",
    "its",
    "has",
    "have",
    "can",
    "may",
    "one",
    "two",
    "use",
    "used",
    "all",
    "any",
    "out",
    "own",
    "via",
    "per",
    "non",
    "pre",
    "sub",
    "new",
    "old",
    "bug",
    "fix",
    "task",
    "issue",
    "then",
    "than",
    "when",
    "while",
    "during",
    "because",
    "should",
    "must",
    "need",
    "needs",
    "make",
    "made",
    "after",
    "before",
    "back",
    "later",
    "earlier",
    "again",
    "same",
    "still",
    "also",
    "about",
    "only",
    "each",
    "every",
    "other",
    "another",
    "change",
    "changes",
    "changed",
    "add",
    "added",
    "create",
    "created",
    "delete",
    "deleted",
    "remove",
    "removed",
    "check",
    "checked",
    "verify",
    "verified",
    "find",
    "found",
    "understand",
    "solve",
    "correct",
    "correctly",
    "wrong",
    "broken",
    "call",
    "called",
    "repeat",
    "repeated",
    // Vietnamese task meta-words: they describe the action, not the domain.
    "sửa",
    "lỗi",
    "hỏng",
    "sai",
    "thêm",
    "tạo",
    "đổi",
    "xóa",
    "xoá",
    "kiểm",
    "tra",
    "tìm",
    "hiểu",
    "giải",
    "thích",
    "gọi",
    "lặp",
    "cùng",
    "nhưng",
    "đúng",
    "khi",
    "sau",
    "trước",
    "hoạt",
    "động",
    "chuyển",
    "lại",
    "một",
];

fn flush(current: &mut String, unique: &mut BTreeSet<String>) {
    if current.chars().count() >= 3 {
        unique.insert(std::mem::take(current));
    } else {
        current.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact_capability(package: &str, area: &str, root: &str) -> CapabilityFacts {
        CapabilityFacts {
            package: package.to_string(),
            area: area.to_string(),
            root: root.to_string(),
            dependencies: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            modules: Vec::new(),
            files: Vec::new(),
            symbols: Vec::new(),
            documents: Vec::new(),
            entry_points: Vec::new(),
        }
    }

    #[test]
    fn tokenizer_splits_camel_case_and_keeps_unicode() {
        assert_eq!(
            tokens("ContextPort::build sửa lỗi"),
            vec!["build", "context", "lỗi", "port", "sửa"]
        );
        assert_eq!(tokens("HTTP"), vec!["http"]);
        assert!(tokens("a b").is_empty());
    }

    #[test]
    fn routing_drops_meta_words() {
        assert_eq!(routing_tokens("fix the bug in tool"), vec!["tool"]);
    }

    #[test]
    fn routing_drops_meta_words_in_either_language() {
        // The same instruction in both languages must route on the same tokens.
        // A one-sided stopword list lets the surviving side earn an idf against
        // whatever crate owns the word, which is how a task about one
        // capability silently routes to another.
        let english = routing_tokens("fix working set hash after a file changes");
        let vietnamese = routing_tokens("sửa working set hash sau khi một file đổi");
        assert_eq!(english, vec!["file", "hash", "set", "working"]);
        assert_eq!(english, vietnamese);
    }

    #[test]
    fn derivation_is_order_independent() {
        let mut facts = ArchitectureFacts::new("ws");
        facts
            .capabilities
            .push(fact_capability("wind-b", "core/b", "core/b/wind-b"));
        facts
            .capabilities
            .push(fact_capability("wind-a", "core/a", "core/a/wind-a"));
        let first = ArchitectureModel::derive(facts.clone());
        let mut reversed = facts;
        reversed.capabilities.reverse();
        let second = ArchitectureModel::derive(reversed);
        assert_eq!(first.capabilities(), second.capabilities());
        assert_eq!(first.flows(), second.flows());
    }

    #[test]
    fn route_prefers_the_package_name_over_a_shared_path_token() {
        let mut facts = ArchitectureFacts::new("ws");
        let mut alpha = fact_capability("wind-alpha", "core/alpha", "core/alpha/wind-alpha");
        alpha.files.push(FactFile {
            path: "core/alpha/wind-alpha/src/widget.rs".to_string(),
            content_hash: "h".to_string(),
            test: false,
        });
        let mut beta = fact_capability("wind-beta", "core/beta", "core/beta/wind-beta");
        beta.files.push(FactFile {
            path: "core/beta/wind-beta/src/widget.rs".to_string(),
            content_hash: "h".to_string(),
            test: false,
        });
        facts.capabilities.push(alpha);
        facts.capabilities.push(beta);
        let model = ArchitectureModel::derive(facts);

        let by_name = model.route("fix wind-beta");
        assert_eq!(by_name[0].area, "core/beta");
        assert_eq!(by_name[0].evidence[0].source, RouteSource::Package);

        // Both areas know the path token at the same weight, so the scores are
        // exactly equal; the two areas are equally narrow, so the area name is
        // the last key that keeps the order total.
        let tie = model.route("widget");
        assert_eq!(tie.len(), 2, "both areas know the path token");
        assert_eq!(tie[0].score, tie[1].score, "the tie is exact");
        assert_eq!(
            tie[0].area, "core/alpha",
            "equal breadth falls back to area"
        );
    }

    /// A focused capability beats a catch-all that owns the same words: with
    /// equal evidence, the token means more where it characterises the area.
    #[test]
    fn exact_ties_prefer_the_narrower_area_over_the_catch_all() {
        let mut facts = ArchitectureFacts::new("ws");

        // `infrastructure/adapters`-shaped catch-all: a very broad area that
        // happens to mention every routing word.
        let mut broad = fact_capability(
            "wind-adapters",
            "infrastructure/adapters",
            "infrastructure/adapters/wind-adapters",
        );
        for index in 0..40 {
            broad.files.push(FactFile {
                path: format!("infrastructure/adapters/wind-adapters/src/broad_module_{index}.rs"),
                content_hash: "h".to_string(),
                test: false,
            });
        }
        broad.documents.push(FactDocument {
            path: "infrastructure/adapters/wind-adapters/README.md".to_string(),
            headings: Vec::new(),
            responsibilities: vec![FactResponsibility {
                label: "tool file protected adapter".to_string(),
                targets: vec!["infrastructure/adapters/wind-adapters/src/lib.rs".to_string()],
            }],
            invariants: Vec::new(),
        });

        // `runtime/security`-shaped focused area: the same words, and almost
        // nothing else.
        let mut focused = fact_capability(
            "wind-security",
            "runtime/security",
            "runtime/security/wind-security",
        );
        focused.documents.push(FactDocument {
            path: "runtime/security/wind-security/README.md".to_string(),
            headings: Vec::new(),
            responsibilities: vec![FactResponsibility {
                label: "tool file protected security".to_string(),
                targets: vec!["runtime/security/wind-security/src/lib.rs".to_string()],
            }],
            invariants: Vec::new(),
        });

        facts.capabilities.push(broad);
        facts.capabilities.push(focused);
        let model = ArchitectureModel::derive(facts);

        let ranked = model.route("tool file protected");
        assert_eq!(ranked.len(), 2, "both areas know every task token");
        assert_eq!(
            ranked[0].score, ranked[1].score,
            "same tokens at the same weight must score exactly equal: {:?}",
            ranked
        );
        assert_eq!(
            ranked[0].area, "runtime/security",
            "the focused area wins the tie; alphabetical order would pick the catch-all"
        );
        // Deterministic: the same facts always rank the same way.
        assert_eq!(model.route("tool file protected"), ranked);
    }
}
