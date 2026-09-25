//! P21 closed-loop planner: the adapter that turns the code intelligence
//! index into everything the context pack and the anti-hallucination gate
//! need.
//!
//! ```text
//! index snapshot ──► ArchitectureModel (L3)
//!                        │
//!                        ▼
//!                   analyze_task ──► TaskAnalysis (intent/scope/risk/targets)
//!                        │
//!                        ▼
//!                    build_plan ──► RetrievalPlan
//!                        │
//!                        ▼
//!                  resolve_evidence ──► L1 facts + L2 relations + tests
//! ```
//!
//! Everything here is deterministic and read-only. The planning view is cached
//! per `(index generation, task)`; a refresh invalidates it, so the model can
//! never be served architecture or evidence older than the index it came from.
//! The same adapter implements [`MutationGatePort`] (P21.2): a mutation target
//! must be identified, fresh and evidenced before it may dispatch.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use wind_agent::ports::mutation_gate::{
    GateRequirement, MutationGatePort, MutationGateRequest, MutationVerdict,
};
use wind_code_intelligence::{
    CodeIndex, CodeIntelligencePort, FileRecord, IntelligenceError, NodeRef, ParseStatus,
    SymbolRecord,
};
use wind_context::planner::{
    analyze_task, build_plan, ArchitectureModel, PlanRequest, RetrievalPlan, TargetKind,
    TaskAnalysis, TaskRequest,
};
use wind_context::{
    AgentPhase, ContentHash, Evidence, EvidenceKind, EvidenceSet, EvidenceSource, Provenance,
    ScopeLevel, WorkingSet,
};
use wind_kernel::{ErrorCode, RuntimeError};

use crate::intelligence::architecture::{architecture_facts, workspace_member_roots};
use crate::intelligence::index::WorkspaceIntelligence;

/// How many symbols one planning view may carry as evidence.
const MAX_TARGET_SYMBOLS: usize = 16;
/// How many symbols one primary file contributes without an explicit target.
const MAX_FILE_SYMBOLS: usize = 3;
/// How many subsystem member files one target expands to.
const MAX_SUBSYSTEM_FILES: usize = 4;
/// How many relation edges (imports/calls) one view may carry.
const MAX_RELATIONS: usize = 16;
/// How many test links one view may carry.
const MAX_TESTS: usize = 8;
/// One evidence payload never exceeds this many characters.
const MAX_PAYLOAD_CHARS: usize = 240;

/// The cached planning view of one `(index generation, task)` pair.
#[derive(Default)]
struct AnalysisCache {
    generation: u64,
    task: String,
    model: Option<Arc<ArchitectureModel>>,
    analysis: Option<Arc<TaskAnalysis>>,
}

/// Everything the P19 context pack needs from the planner.
pub struct PlannerContext {
    pub plan: RetrievalPlan,
    pub analysis: Arc<TaskAnalysis>,
    pub architecture: Arc<ArchitectureModel>,
    pub evidence: EvidenceSet,
}

/// P21.1/P21.2: the closed-loop planner over one workspace index.
pub struct IntelligencePlanner {
    intelligence: Arc<WorkspaceIntelligence>,
    workspace: String,
    member_roots: Vec<String>,
    cache: Mutex<AnalysisCache>,
}

impl IntelligencePlanner {
    pub fn new(
        intelligence: Arc<WorkspaceIntelligence>,
        workspace: impl Into<String>,
    ) -> Result<Self, IntelligenceError> {
        let member_roots = workspace_member_roots(intelligence.root())?;
        Ok(Self {
            intelligence,
            workspace: workspace.into(),
            member_roots,
            cache: Mutex::new(AnalysisCache::default()),
        })
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    /// The L3 model and the task analysis, cached until the index changes.
    fn analysis(
        &self,
        task: &str,
    ) -> Result<(Arc<ArchitectureModel>, Arc<TaskAnalysis>), IntelligenceError> {
        let generation = self.intelligence.generation();
        {
            let cache = self
                .cache
                .lock()
                .map_err(|_| unavailable("planner cache"))?;
            if cache.generation == generation && cache.task == task {
                if let (Some(model), Some(analysis)) = (&cache.model, &cache.analysis) {
                    return Ok((Arc::clone(model), Arc::clone(analysis)));
                }
            }
        }
        let index = self.intelligence.index()?;
        let model = Arc::new(ArchitectureModel::derive(architecture_facts(
            &index,
            &self.workspace,
            &self.member_roots,
        )));
        let analysis = Arc::new(analyze_task(&model, &TaskRequest::new(task)));
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| unavailable("planner cache"))?;
        cache.generation = generation;
        cache.task = task.to_string();
        cache.model = Some(Arc::clone(&model));
        cache.analysis = Some(Arc::clone(&analysis));
        Ok((model, analysis))
    }

    /// P21.1: the full planning input of one context build. `failure` expands
    /// relations after a failing verification (P18.7).
    pub fn context(
        &self,
        task: &str,
        phase: AgentPhase,
        failure: bool,
        working_set: Option<&WorkingSet>,
    ) -> Result<PlannerContext, IntelligenceError> {
        let (architecture, analysis) = self.analysis(task)?;
        let plan = build_plan(
            &analysis,
            PlanRequest {
                phase,
                failure,
                architectural_surprise: false,
            },
        );
        let index = self.intelligence.index()?;
        let evidence = resolve_evidence(&index, &self.workspace, &plan, working_set);
        Ok(PlannerContext {
            plan,
            analysis,
            architecture,
            evidence,
        })
    }
}

/// P21.2: the anti-hallucination gate.
impl MutationGatePort for IntelligencePlanner {
    fn gate(&self, request: &MutationGateRequest) -> Result<MutationVerdict, RuntimeError> {
        let (_, analysis) = self.analysis(&request.task).map_err(gate_unavailable)?;
        // The planner has no opinion when nothing routed: unindexed task texts
        // (fixture workspaces, scratch files) keep the pre-P21 behavior. When
        // it has an opinion, the gate is enforced.
        if analysis.targets.is_empty() {
            return Ok(MutationVerdict::Allow { impact: Vec::new() });
        }
        let index = self.intelligence.index().map_err(gate_unavailable)?;
        let snapshot = index.snapshot();
        let path = request.path.replace('\\', "/");
        let file = snapshot.file(&path);
        let indexed = file.is_some();
        let plan_target = plan_target_for(&index, &analysis, &path);
        let index_hash = file.map(|record| record.content_hash.to_string());

        let mut missing = Vec::new();
        // Target identified: observed in this task, one of the analyzed
        // targets, or a path the index has never seen (creation).
        if !(request.observed || plan_target || !indexed) {
            missing.push(GateRequirement::TargetIdentified);
        }
        // Current hash/freshness known: a plan target carries the index hash;
        // an observed file must carry the hash the runtime captured and still
        // agree with the index.
        let fresh = if !indexed {
            true
        } else if request.observed {
            match &request.observed_hash {
                Some(hash) => Some(hash.as_str()) == index_hash.as_deref(),
                None => false,
            }
        } else {
            plan_target
        };
        if !fresh {
            missing.push(GateRequirement::FreshHash);
        }
        // Relevant L1 evidence: the target must be parsable, or the model must
        // have read it directly.
        let l1_ready = file
            .map(|record| {
                request.observed
                    || !matches!(
                        record.parse_status,
                        ParseStatus::Failed | ParseStatus::Skipped
                    )
            })
            .unwrap_or(true);
        if !l1_ready {
            missing.push(GateRequirement::L1Evidence);
        }
        // Risk classification always exists once a plan exists; high risk adds
        // the L2 impact analysis (P21.2). Both are reported with the verdict.
        let mandatory_impact =
            analysis.risk.requires_l1_verification() || analysis.scope == ScopeLevel::CrossSystem;

        if !missing.is_empty() {
            return Ok(MutationVerdict::Block {
                reason: block_reason(&path, &missing, request, index_hash.as_deref()),
                missing,
            });
        }
        let impact = if mandatory_impact {
            impact_lines(&index, &path)
        } else {
            Vec::new()
        };
        Ok(MutationVerdict::Allow { impact })
    }
}

/// True when `path` is one of the analyzed targets. Symbol targets resolve to
/// their defining file; subsystem and capability targets cover their subtree.
fn plan_target_for(index: &CodeIndex, analysis: &TaskAnalysis, path: &str) -> bool {
    analysis.targets.iter().any(|target| match target.kind {
        TargetKind::File | TargetKind::Document => target.value == path,
        TargetKind::Subsystem | TargetKind::Capability => {
            let root = target.value.trim_end_matches('/');
            path == root || path.starts_with(&format!("{root}/"))
        }
        TargetKind::Symbol => index
            .definition(&target.value)
            .iter()
            .find(|symbol| symbol.qualified_name == target.value)
            .is_some_and(|symbol| symbol.path == path),
    })
}

/// P21.2: the L2 impact of one mutation target — dependents, imports, callers,
/// callees and covering tests. Deterministic order, bounded.
fn impact_lines(index: &CodeIndex, path: &str) -> Vec<String> {
    let mut lines: BTreeSet<String> = BTreeSet::new();
    for dependent in index.dependents(path) {
        lines.insert(format!("dependent file {} imports {path}", dependent.path));
    }
    for target in index.imports(path) {
        if let Some(file) = target.as_file() {
            lines.insert(format!("{path} imports {file}"));
        }
    }
    for symbol in index.snapshot().symbols_in_file(path) {
        for caller in index.callers(&symbol.symbol_id) {
            lines.insert(format!(
                "{} calls {}",
                caller.qualified_name, symbol.qualified_name
            ));
        }
        for callee in index.callees(&symbol.symbol_id) {
            lines.insert(format!(
                "{} calls {}",
                symbol.qualified_name, callee.qualified_name
            ));
        }
    }
    for test in index.tests_for(&NodeRef::file(path)) {
        lines.insert(format!("test {} covers {path}", test.qualified_name));
    }
    lines.into_iter().take(12).collect()
}

fn block_reason(
    path: &str,
    missing: &[GateRequirement],
    request: &MutationGateRequest,
    index_hash: Option<&str>,
) -> String {
    if missing.contains(&GateRequirement::TargetIdentified) {
        format!(
            "mutation target {path} is not identified: the file is indexed but was never read \
             in this task and is not one of the analyzed targets; read it first (the runtime \
             then knows its content hash), then retry the mutation"
        )
    } else if missing.contains(&GateRequirement::FreshHash) {
        match &request.observed_hash {
            None => format!(
                "mutation target {path} has unknown freshness: the last read did not capture a \
                 content hash; read it again before mutating"
            ),
            Some(hash) => format!(
                "mutation target {path} is stale: it changed since it was read (read hash {hash}, \
                 index hash {}); read it again before mutating",
                index_hash.unwrap_or("unknown")
            ),
        }
    } else if missing.contains(&GateRequirement::L1Evidence) {
        format!(
            "mutation target {path} has no authoritative L1 facts: the parser could not index it \
             `{}`; read it directly before mutating",
            "unparsed"
        )
    } else {
        format!("mutation target {path} did not satisfy the planning gate: {missing:?}")
    }
}

/// P21.1 evidence resolution: L1 facts for plan targets and observed files, L2
/// relations for the edges that connect them, and the tests that cover them.
/// Only indexed facts are emitted, so every unit carries complete provenance
/// and can become authoritative context (P16.2).
fn resolve_evidence(
    index: &CodeIndex,
    workspace: &str,
    plan: &RetrievalPlan,
    working_set: Option<&WorkingSet>,
) -> EvidenceSet {
    let snapshot = index.snapshot();
    let mut set = EvidenceSet::new();
    let mut files: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut symbol_targets: BTreeSet<String> = BTreeSet::new();

    for target in &plan.targets {
        match target.kind {
            TargetKind::Symbol => {
                if let Some(symbol) = exact_symbol(snapshot, &target.value) {
                    symbol_targets.insert(symbol.qualified_name.clone());
                    files
                        .entry(symbol.path.clone())
                        .or_insert("plan symbol target");
                }
            }
            TargetKind::File | TargetKind::Document => {
                files
                    .entry(target.value.clone())
                    .or_insert("plan file target");
            }
            TargetKind::Subsystem | TargetKind::Capability => {
                let root = target.value.trim_end_matches('/');
                let prefix = format!("{root}/");
                for file in snapshot
                    .files()
                    .iter()
                    .filter(|file| file.path.starts_with(&prefix))
                    .take(MAX_SUBSYSTEM_FILES)
                {
                    files
                        .entry(file.path.clone())
                        .or_insert("plan subsystem target");
                }
            }
        }
    }
    if let Some(working_set) = working_set {
        for file in working_set.active_files() {
            files.entry(file.path.clone()).or_insert("observed file");
        }
    }

    // L1: file facts and the symbols that matter for the task.
    let mut symbol_budget = MAX_TARGET_SYMBOLS;
    for (path, reason) in &files {
        let Some(file) = snapshot.file(path) else {
            continue;
        };
        insert_file_evidence(&mut set, workspace, path, file, reason);
        let mut emitted = 0usize;
        for symbol in snapshot.symbols_in_file(path) {
            if symbol_budget == 0 {
                break;
            }
            let targeted = symbol_targets.contains(&symbol.qualified_name);
            if !targeted && emitted >= MAX_FILE_SYMBOLS {
                break;
            }
            let symbol_reason = if targeted {
                "plan symbol target"
            } else {
                "symbol in primary file"
            };
            if insert_symbol_evidence(&mut set, workspace, file, symbol, symbol_reason) {
                symbol_budget -= 1;
                emitted += 1;
            }
        }
    }
    // L1: symbol targets in files the plan did not name directly.
    for name in &symbol_targets {
        let Some(symbol) = exact_symbol(snapshot, name) else {
            continue;
        };
        if files.contains_key(&symbol.path) {
            continue;
        }
        if let Some(file) = snapshot.file(&symbol.path) {
            insert_symbol_evidence(&mut set, workspace, file, symbol, "plan symbol target");
        }
    }

    // L2: the relations that connect the targets.
    let mut relations = 0usize;
    for path in files.keys() {
        if relations >= MAX_RELATIONS {
            break;
        }
        for dependent in index.dependents(path) {
            if relations >= MAX_RELATIONS {
                break;
            }
            if let Some(file) = snapshot.file(&dependent.path) {
                insert_relation_evidence(
                    &mut set,
                    workspace,
                    file,
                    &format!("{} -> {path} (imports)", dependent.path),
                    &format!("l2_import:{}->{path}", dependent.path),
                    EvidenceKind::Import,
                    None,
                );
                relations += 1;
            }
        }
        for target in index.imports(path) {
            if relations >= MAX_RELATIONS {
                break;
            }
            if let Some(to) = target.as_file() {
                if let Some(file) = snapshot.file(path) {
                    insert_relation_evidence(
                        &mut set,
                        workspace,
                        file,
                        &format!("{path} -> {to} (imports)"),
                        &format!("l2_import:{path}->{to}"),
                        EvidenceKind::Import,
                        None,
                    );
                    relations += 1;
                }
            }
        }
    }
    for name in &symbol_targets {
        if relations >= MAX_RELATIONS {
            break;
        }
        let Some(symbol) = exact_symbol(snapshot, name) else {
            continue;
        };
        let Some(file) = snapshot.file(&symbol.path) else {
            continue;
        };
        for caller in index.callers(&symbol.symbol_id) {
            if relations >= MAX_RELATIONS {
                break;
            }
            insert_relation_evidence(
                &mut set,
                workspace,
                file,
                &format!(
                    "{} -> {} (calls)",
                    caller.qualified_name, symbol.qualified_name
                ),
                &format!(
                    "l2_call:{}->{}",
                    caller.qualified_name, symbol.qualified_name
                ),
                EvidenceKind::Relation,
                Some(caller.qualified_name.clone()),
            );
            relations += 1;
        }
        for callee in index.callees(&symbol.symbol_id) {
            if relations >= MAX_RELATIONS {
                break;
            }
            insert_relation_evidence(
                &mut set,
                workspace,
                file,
                &format!(
                    "{} -> {} (calls)",
                    symbol.qualified_name, callee.qualified_name
                ),
                &format!(
                    "l2_call:{}->{}",
                    symbol.qualified_name, callee.qualified_name
                ),
                EvidenceKind::Relation,
                None,
            );
            relations += 1;
        }
    }

    // L2: tests that cover the targets (P20.4 closure).
    let mut tests = 0usize;
    'tests: for path in files.keys() {
        for test in index.tests_for(&NodeRef::file(path)) {
            if tests >= MAX_TESTS {
                break 'tests;
            }
            insert_test_evidence(&mut set, workspace, snapshot, test, path);
            tests += 1;
        }
    }
    for name in &symbol_targets {
        if tests >= MAX_TESTS {
            break;
        }
        let Some(symbol) = exact_symbol(snapshot, name) else {
            continue;
        };
        for test in index.tests_for(&NodeRef::symbol(symbol.symbol_id.clone())) {
            if tests >= MAX_TESTS {
                break;
            }
            insert_test_evidence(&mut set, workspace, snapshot, test, &symbol.qualified_name);
            tests += 1;
        }
    }
    set
}

fn exact_symbol<'a>(
    snapshot: &'a wind_code_intelligence::IndexSnapshot,
    qualified_name: &str,
) -> Option<&'a SymbolRecord> {
    snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == qualified_name)
}

fn insert_file_evidence(
    set: &mut EvidenceSet,
    workspace: &str,
    path: &str,
    file: &FileRecord,
    reason: &str,
) {
    let language = file
        .language
        .map(|language| language.as_str())
        .unwrap_or("file");
    let payload = cap(&format!(
        "{language} file {path} ({} bytes, hash {})",
        file.size,
        &file.content_hash.as_str()[..file.content_hash.as_str().len().min(12)]
    ));
    if let Some(unit) = evidence_unit(
        format!("l1_file:{path}"),
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        workspace,
        path,
        file.content_hash.as_str(),
        None,
        reason,
        payload,
    ) {
        set.insert(unit);
    }
}

fn insert_symbol_evidence(
    set: &mut EvidenceSet,
    workspace: &str,
    file: &FileRecord,
    symbol: &SymbolRecord,
    reason: &str,
) -> bool {
    let payload = cap(&format!(
        "{} {} :: {}",
        symbol.kind.as_str(),
        symbol.qualified_name,
        symbol.signature
    ));
    let Some(unit) = evidence_unit(
        format!("l1_symbol:{}#{}", symbol.path, symbol.qualified_name),
        EvidenceKind::Symbol,
        EvidenceSource::SourceAst,
        workspace,
        &symbol.path,
        file.content_hash.as_str(),
        Some(symbol.qualified_name.clone()),
        reason,
        payload,
    ) else {
        return false;
    };
    set.insert(unit);
    true
}

fn insert_relation_evidence(
    set: &mut EvidenceSet,
    workspace: &str,
    file: &FileRecord,
    payload: &str,
    id: &str,
    kind: EvidenceKind,
    symbol: Option<String>,
) {
    if let Some(unit) = evidence_unit(
        id.to_string(),
        kind,
        EvidenceSource::StaticRelation,
        workspace,
        &file.path,
        file.content_hash.as_str(),
        symbol,
        "relation of a planned target",
        cap(payload),
    ) {
        set.insert(unit);
    }
}

fn insert_test_evidence(
    set: &mut EvidenceSet,
    workspace: &str,
    snapshot: &wind_code_intelligence::IndexSnapshot,
    test: &SymbolRecord,
    target: &str,
) {
    let Some(file) = snapshot.file(&test.path) else {
        return;
    };
    let payload = cap(&format!("{} covers {target}", test.qualified_name));
    if let Some(unit) = evidence_unit(
        format!("l2_test:{}->{target}", test.qualified_name),
        EvidenceKind::Test,
        EvidenceSource::StaticRelation,
        workspace,
        &test.path,
        file.content_hash.as_str(),
        Some(test.qualified_name.clone()),
        "test of a planned target",
        payload,
    ) {
        set.insert(unit);
    }
}

#[allow(clippy::too_many_arguments)]
fn evidence_unit(
    id: String,
    kind: EvidenceKind,
    source: EvidenceSource,
    workspace: &str,
    path: &str,
    hash: &str,
    symbol: Option<String>,
    reason: &str,
    payload: String,
) -> Option<Evidence> {
    let hash = ContentHash::new(hash).ok()?;
    let mut provenance =
        Provenance::complete(workspace.to_string(), path.to_string(), hash).with_reason(reason);
    if let Some(symbol) = symbol {
        provenance = provenance.with_symbol(symbol);
    }
    Some(Evidence::new(id, kind, source, provenance, payload))
}

fn cap(text: &str) -> String {
    if text.chars().count() <= MAX_PAYLOAD_CHARS {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(MAX_PAYLOAD_CHARS - 3).collect();
    capped.push_str("...");
    capped
}

fn unavailable(what: &str) -> IntelligenceError {
    IntelligenceError::Unavailable {
        reason: format!("{what} is unavailable"),
    }
}

fn gate_unavailable(error: IntelligenceError) -> RuntimeError {
    RuntimeError::new(
        ErrorCode::CapabilityUnsupported,
        format!("mutation gate planner unavailable: {error}"),
        "corr_agent",
    )
}
