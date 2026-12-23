//! Bounded queries over a [`Graph`], returning protocol types.
//!
//! Every function is pure: it reads facts, never the disk. `snapshot` is only
//! copied into the result.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use windagent_code_api::*;
use windagent_types::SafeU64;

use crate::facts::{Callee, ChannelRole, TEXT_MAX_CHARS};
use crate::graph::{CallCheck, Edge, Graph, Node};

/// `(caller, callee)` pairs seen in runtime traces of this snapshot.
pub type Observed = HashSet<(Node, Node)>;

/// `map` must stay under 900 KB serialized (RPC frame limit is 1 MiB).
const MAP_JSON_LIMIT: usize = 900_000;
/// Edges listed per direction by `inspect`; totals stay exact.
const INSPECT_EDGE_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// No such file or symbol, or a short name that fits several. At most
    /// five ids that the caller probably meant.
    UnknownTarget {
        target: String,
        suggestions: Vec<String>,
    },
    InvalidParams(String),
}

fn s64(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

fn clip(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_ref(graph: &Graph, file: u32) -> GraphNodeRef {
    let facts = &graph.files[file as usize];
    GraphNodeRef {
        file: facts.path.clone(),
        symbol_id: None,
        name: file_name(&facts.path).to_string(),
        line: s64(1),
    }
}

pub(crate) fn node_ref(graph: &Graph, node: Node) -> GraphNodeRef {
    let facts = &graph.files[node.file as usize];
    match node.symbol.and_then(|si| facts.symbols.get(si as usize)) {
        Some(sym) => GraphNodeRef {
            file: facts.path.clone(),
            symbol_id: graph.node_ids.get(&node).cloned().or_else(|| {
                Some(match &sym.owner {
                    Some(owner) => format!("{}#{owner}.{}", facts.path, sym.name),
                    None => format!("{}#{}", facts.path, sym.name),
                })
            }),
            name: sym.name.clone(),
            line: s64(u64::from(sym.start_line)),
        },
        None => file_ref(graph, node.file),
    }
}

fn graph_file(graph: &Graph, fi: u32) -> GraphFile {
    let facts = &graph.files[fi as usize];
    GraphFile {
        path: facts.path.clone(),
        language: facts.language,
        boundary: graph.boundaries[fi as usize],
        lines: s64(u64::from(facts.lines)),
        symbols: s64(facts.symbols.len() as u64),
        partial: facts.partial,
    }
}

fn graph_symbol(graph: &Graph, node: Node) -> Option<GraphSymbol> {
    let facts = &graph.files[node.file as usize];
    let si = node.symbol?;
    let sym = facts.symbols.get(si as usize)?;
    let id = graph
        .node_ids
        .get(&node)
        .cloned()
        .unwrap_or_else(|| match &sym.owner {
            Some(owner) => format!("{}#{owner}.{}", facts.path, sym.name),
            None => format!("{}#{}", facts.path, sym.name),
        });
    Some(GraphSymbol {
        id,
        name: sym.name.clone(),
        owner: sym.owner.clone(),
        kind: sym.kind,
        start_line: s64(u64::from(sym.start_line)),
        end_line: s64(u64::from(sym.end_line)),
        signature: clip(&sym.signature, crate::facts::SIGNATURE_MAX_CHARS),
        exported: sym.exported,
        is_test: sym.is_test,
    })
}

fn snippet_of(graph: &Graph, edge: &Edge) -> String {
    let Some(ci) = edge.call else {
        return String::new();
    };
    let facts = &graph.files[edge.from.file as usize];
    facts
        .calls
        .get(ci as usize)
        .map(|call| clip(&call.snippet, crate::facts::SNIPPET_MAX_CHARS))
        .unwrap_or_default()
}

fn proto_edge(graph: &Graph, edge: &Edge, observed: &Observed) -> GraphEdge {
    GraphEdge {
        from: node_ref(graph, edge.from),
        to: node_ref(graph, edge.to),
        kind: edge.kind,
        status: edge.status,
        basis: edge.basis,
        line: s64(u64::from(edge.line)),
        snippet: snippet_of(graph, edge),
        observed: observed.contains(&(edge.from, edge.to)),
    }
}

/// A resolved query target: a whole file or one symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    File(u32),
    Symbol(Node),
}

impl Target {
    pub(crate) fn nodes(&self, graph: &Graph) -> Vec<Node> {
        match self {
            Target::File(fi) => {
                let facts = &graph.files[*fi as usize];
                let mut out = Vec::with_capacity(facts.symbols.len() + 1);
                out.push(Node {
                    file: *fi,
                    symbol: None,
                });
                for si in 0..facts.symbols.len() {
                    out.push(Node {
                        file: *fi,
                        symbol: Some(si as u32),
                    });
                }
                out
            }
            Target::Symbol(node) => vec![*node],
        }
    }

    fn contains(&self, node: Node) -> bool {
        match self {
            Target::File(fi) => node.file == *fi,
            Target::Symbol(target) => node == *target,
        }
    }
}

pub(crate) fn resolve_target(graph: &Graph, target: &str) -> Result<Target, QueryError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(QueryError::UnknownTarget {
            target: target.to_string(),
            suggestions: suggest(graph, trimmed, 5),
        });
    }
    if let Ok(fi) = graph
        .files
        .binary_search_by(|f| f.path.as_str().cmp(trimmed))
    {
        return Ok(Target::File(fi as u32));
    }
    if let Some(&node) = graph.ids.get(trimmed) {
        return Ok(Target::Symbol(node));
    }
    // Id without the path prefix: `Owner.name` or `name`.
    let mut matches: Vec<String> = graph
        .node_ids
        .iter()
        .filter(|(node, id)| {
            node.symbol.is_some()
                && id
                    .split_once('#')
                    .is_some_and(|(_, suffix)| suffix == trimmed)
        })
        .map(|(_, id)| id.clone())
        .collect();
    matches.sort();
    match matches.len() {
        1 => {
            if let Some(&node) = graph.ids.get(&matches[0]) {
                return Ok(Target::Symbol(node));
            }
            Err(QueryError::UnknownTarget {
                target: target.to_string(),
                suggestions: Vec::new(),
            })
        }
        n if n > 1 => Err(QueryError::UnknownTarget {
            target: target.to_string(),
            suggestions: matches.into_iter().take(5).collect(),
        }),
        _ => Err(QueryError::UnknownTarget {
            target: target.to_string(),
            suggestions: suggest(graph, trimmed, 5),
        }),
    }
}

fn similarity(query: &str, candidate: &str) -> i64 {
    let c = candidate.to_lowercase();
    if c == query {
        return 100_000;
    }
    if c.starts_with(query) {
        return 90_000 - c.len() as i64;
    }
    if c.ends_with(query) {
        return 80_000 - c.len() as i64;
    }
    if c.contains(query) {
        return 70_000 - c.len() as i64;
    }
    let last = c.rsplit(['#', '/', '.']).next().unwrap_or(&c);
    let mut best = -1_000_000i64;
    for part in [c.as_str(), last] {
        let prefix = part
            .chars()
            .zip(query.chars())
            .take_while(|(a, b)| a == b)
            .count() as i64;
        let suffix = part
            .chars()
            .rev()
            .zip(query.chars().rev())
            .take_while(|(a, b)| a == b)
            .count() as i64;
        let overlap = query
            .chars()
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| {
                let pair: String = w.iter().collect();
                part.contains(&pair)
            })
            .count() as i64;
        let length_gap = (part.len() as i64 - query.len() as i64).abs();
        let score = prefix * 30 + suffix * 20 + overlap * 10 - length_gap;
        if score > best {
            best = score;
        }
    }
    best
}

fn suggest(graph: &Graph, target: &str, limit: usize) -> Vec<String> {
    let query = target.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i64, &str)> = graph
        .node_ids
        .values()
        .map(|id| (similarity(&query, id), id.as_str()))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, id)| id.to_string())
        .collect()
}

/// Whole graph folded to file level; under 900 KB once serialized.
pub fn map(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphMapParams,
) -> Result<CodegraphMapResult, QueryError> {
    let prefix = params
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.trim_end_matches('/'));
    let mut file_index: Vec<Option<u32>> = vec![None; graph.files.len()];
    let mut files = Vec::new();
    for (fi, facts) in graph.files.iter().enumerate() {
        if !params.include_tests && graph.boundaries[fi] == GraphBoundary::Test {
            continue;
        }
        if let Some(prefix) = prefix
            && facts.path != prefix
            && !facts.path.starts_with(&format!("{prefix}/"))
        {
            continue;
        }
        file_index[fi] = Some(files.len() as u32);
        files.push(graph_file(graph, fi as u32));
    }

    let mut folded: BTreeMap<(u32, u32, GraphEdgeKind), (u64, u64)> = BTreeMap::new();
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (
            file_index[edge.from.file as usize],
            file_index[edge.to.file as usize],
        ) else {
            continue;
        };
        let counts = folded.entry((from, to, edge.kind)).or_default();
        match edge.status {
            GraphEdgeStatus::Resolved => counts.0 += 1,
            GraphEdgeStatus::Ambiguous => counts.1 += 1,
        }
    }
    let links: Vec<GraphFileLink> = folded
        .into_iter()
        .map(|((from, to, kind), (resolved, ambiguous))| GraphFileLink {
            from: s64(u64::from(from)),
            to: s64(u64::from(to)),
            kind,
            resolved: s64(resolved),
            ambiguous: s64(ambiguous),
        })
        .collect();

    Ok(fit_map(snapshot, files, links))
}

/// Serialized size of one array element, with its comma.
fn element_bytes<T: serde::Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(MAP_JSON_LIMIT, |bytes| bytes.len() + 1)
}

/// The whole map when it fits [`MAP_JSON_LIMIT`]. Otherwise every folder keeps
/// its busiest file, then files are taken by number of edges and the heaviest
/// links between the kept ones fill what is left.
fn fit_map(
    snapshot: SafeU64,
    files: Vec<GraphFile>,
    links: Vec<GraphFileLink>,
) -> CodegraphMapResult {
    let files_total = s64(files.len() as u64);
    let mut result = CodegraphMapResult {
        snapshot,
        files: Vec::new(),
        links: Vec::new(),
        truncated: true,
        files_total,
    };
    let room = MAP_JSON_LIMIT.saturating_sub(element_bytes(&result));
    let file_bytes: Vec<usize> = files.iter().map(element_bytes).collect();
    let link_bytes: Vec<usize> = links.iter().map(element_bytes).collect();
    let all_links: usize = link_bytes.iter().sum();
    if file_bytes.iter().sum::<usize>() + all_links <= room {
        result.files = files;
        result.links = links;
        result.truncated = false;
        return result;
    }

    let weight_of = |link: &GraphFileLink| link.resolved.get() + link.ambiguous.get();
    let mut weight = vec![0u64; files.len()];
    for link in &links {
        for end in [link.from, link.to] {
            weight[end.get() as usize] += weight_of(link);
        }
    }
    let mut ranked: Vec<usize> = (0..files.len()).collect();
    ranked.sort_by_key(|&i| (Reverse(weight[i]), i));

    // Links are worth little without their files, and files little without links.
    let file_room = (room * 6 / 10).max(room.saturating_sub(all_links));
    let mut kept = vec![false; files.len()];
    let mut used = 0;
    for i in folder_representatives(&files, &ranked, &file_bytes, file_room) {
        kept[i] = true;
        used += file_bytes[i];
    }
    for &i in &ranked {
        if !kept[i] && used + file_bytes[i] <= file_room {
            kept[i] = true;
            used += file_bytes[i];
        }
    }

    let mut candidates: Vec<usize> = (0..links.len())
        .filter(|&i| {
            let link = &links[i];
            kept[link.from.get() as usize] && kept[link.to.get() as usize]
        })
        .collect();
    candidates.sort_by_key(|&i| (Reverse(weight_of(&links[i])), i));
    let mut taken = vec![false; links.len()];
    for i in candidates {
        // Positions only get smaller, so the size measured before still holds.
        if used + link_bytes[i] <= room {
            taken[i] = true;
            used += link_bytes[i];
        }
    }
    // Room the links did not need goes back to files.
    for &i in &ranked {
        if !kept[i] && used + file_bytes[i] <= room {
            kept[i] = true;
            used += file_bytes[i];
        }
    }
    let mut position = vec![0u64; files.len()];
    for (i, file) in files.into_iter().enumerate() {
        if kept[i] {
            position[i] = result.files.len() as u64;
            result.files.push(file);
        }
    }
    result.links = links
        .into_iter()
        .zip(taken)
        .filter(|(_, taken)| *taken)
        .map(|(mut link, _)| {
            link.from = s64(position[link.from.get() as usize]);
            link.to = s64(position[link.to.get() as usize]);
            link
        })
        .collect();
    result
}

/// The first file in `ranked` of every folder. When folders alone overflow,
/// they are merged into their parents until they fit.
fn folder_representatives(
    files: &[GraphFile],
    ranked: &[usize],
    bytes: &[usize],
    room: usize,
) -> Vec<usize> {
    let folder = |i: usize| {
        files[i]
            .path
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder)
    };
    let deepest = (0..files.len())
        .map(|i| folder(i).split('/').count())
        .max()
        .unwrap_or(0);
    for depth in (0..=deepest).rev() {
        let mut seen = HashSet::new();
        let mut chosen = Vec::new();
        let mut used = 0;
        for &i in ranked {
            let group: Vec<&str> = folder(i).split('/').take(depth).collect();
            if seen.insert(group) {
                used += bytes[i];
                chosen.push(i);
            }
        }
        if used <= room {
            return chosen;
        }
    }
    Vec::new()
}

fn name_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev_lower_or_digit = false;
    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower_or_digit = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower_or_digit && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
        prev_lower_or_digit = ch.is_lowercase() || ch.is_ascii_digit();
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// RPC handler and callers for a query naming a channel; higher than every
/// name-match score so they lead the result.
fn rpc_search_nodes(graph: &Graph, query: &str) -> HashMap<Node, (u64, &'static str)> {
    let query_lower = query.to_lowercase();
    let mut keys: HashSet<String> = HashSet::new();
    let mut matched = false;
    for facts in &graph.files {
        for fact in &facts.channels {
            let by_channel = fact.channel.to_lowercase() == query_lower;
            // Only a constant names the channel; a handler's name is an ordinary name.
            let by_symbol = fact.role == ChannelRole::Name
                && fact
                    .symbol
                    .as_deref()
                    .is_some_and(|symbol| symbol.to_lowercase() == query_lower);
            if by_channel || by_symbol {
                matched = true;
                keys.insert(fact.channel.clone());
                if fact.role == ChannelRole::Name
                    && let Some(symbol) = &fact.symbol
                {
                    keys.insert(symbol.clone());
                }
            }
        }
    }
    if !matched {
        return HashMap::new();
    }
    // Constants name the same channel in Rust.
    for facts in &graph.files {
        for fact in &facts.channels {
            if fact.role == ChannelRole::Name
                && (keys.contains(&fact.channel)
                    || fact
                        .symbol
                        .as_deref()
                        .is_some_and(|symbol| keys.contains(symbol)))
            {
                keys.insert(fact.channel.clone());
                if let Some(symbol) = &fact.symbol {
                    keys.insert(symbol.clone());
                }
            }
        }
    }
    let mut found: HashMap<Node, (u64, &'static str)> = HashMap::new();
    let mut note = |node: Node, score: u64, reason: &'static str| {
        let replace = found.get(&node).is_none_or(|(old, _)| score > *old);
        if replace {
            found.insert(node, (score, reason));
        }
    };
    for (fi, facts) in graph.files.iter().enumerate() {
        for fact in &facts.channels {
            if fact.role != ChannelRole::Request || !keys.contains(&fact.channel) {
                continue;
            }
            let node = Node {
                file: fi as u32,
                symbol: fact
                    .enclosing
                    .filter(|&si| (si as usize) < facts.symbols.len()),
            };
            note(node, 1900, "rpc caller");
        }
        for fact in &facts.channels {
            if fact.role != ChannelRole::Handler || !keys.contains(&fact.channel) {
                continue;
            }
            let Some(name) = fact.symbol.as_deref() else {
                continue;
            };
            let direct = facts
                .symbols
                .iter()
                .position(|symbol| symbol.owner.is_none() && symbol.name == name);
            if let Some(si) = direct {
                note(
                    Node {
                        file: fi as u32,
                        symbol: Some(si as u32),
                    },
                    2000,
                    "rpc handler",
                );
            }
        }
    }
    for edge in &graph.edges {
        if edge.kind != GraphEdgeKind::Rpc {
            continue;
        }
        let source = &graph.files[edge.from.file as usize];
        if source.channels.iter().any(|fact| {
            fact.role == ChannelRole::Request
                && fact.line == edge.line
                && keys.contains(&fact.channel)
        }) {
            note(edge.to, 2000, "rpc handler");
            note(edge.from, 1900, "rpc caller");
        }
    }
    found
}

fn score_candidate(
    name: &str,
    path: &str,
    is_test: bool,
    query_lower: &str,
    query_words: &[String],
) -> Option<(u64, String)> {
    let name_lower = name.to_lowercase();
    let path_lower = path.to_lowercase();
    let (base, reason) = if name_lower == query_lower {
        (1000u64, "exact name".to_string())
    } else if name_lower.starts_with(query_lower) {
        (800, "name prefix".to_string())
    } else {
        let words = name_words(name);
        let matched = query_words
            .iter()
            .filter(|qw| words.iter().any(|w| w.starts_with(qw.as_str())))
            .count();
        if !query_words.is_empty() && matched == query_words.len() {
            (600, format!("words {matched}/{}", query_words.len()))
        } else if name_lower.contains(query_lower) {
            (500, "name contains".to_string())
        } else if matched > 0 && matched * 2 >= query_words.len() {
            let score = 300 + 100 * matched as u64 / query_words.len() as u64;
            (score, format!("words {matched}/{}", query_words.len()))
        } else if path_lower.contains(query_lower)
            || (!query_words.is_empty()
                && query_words
                    .iter()
                    .all(|qw| path_lower.contains(qw.as_str())))
        {
            (150, "path".to_string())
        } else {
            return None;
        }
    };
    let score = if is_test { (base / 4).max(1) } else { base };
    Some((score, reason))
}

/// `Owner::name`, `Owner.name`, `module::name` or `path/module.rs#name` into
/// the owner or module and the name.
fn split_qualified(query: &str) -> Option<(&str, &str)> {
    let at = query.rfind([':', '.', '#'])?;
    let (rest, name) = (&query[..at], &query[at + 1..]);
    let rest = if query[at..].starts_with('#') {
        rest.rsplit_once('.').map_or(rest, |(stem, _)| stem)
    } else {
        rest.trim_end_matches(':')
    };
    let owner = rest.rsplit([':', '.', '#', '/']).next()?;
    let plain =
        |text: &str| !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_');
    (plain(owner) && plain(name)).then_some((owner, name))
}

/// Scores a symbol by its owner (or module) together with its name.
fn score_owner(
    sym: &crate::facts::SymbolFacts,
    path: &str,
    is_test: bool,
    qualified: Option<(&str, &str)>,
    query_words: &[String],
) -> Option<(u64, String)> {
    let owner = sym.owner.as_deref();
    let (base, reason) = if let Some((qualifier, name)) = qualified
        && sym.name.eq_ignore_ascii_case(name)
    {
        let module = || {
            let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
            stem.split('/')
                .any(|part| part.replace('-', "_").eq_ignore_ascii_case(qualifier))
        };
        if owner.is_some_and(|owner| owner.eq_ignore_ascii_case(qualifier)) {
            (1050u64, "exact owner and name")
        } else if owner.is_none() && module() {
            (900, "exact name in that module")
        } else {
            (700, "exact name, other owner")
        }
    } else {
        // `workspace commit` for `Workspace.commit`.
        let owner_words = name_words(owner?);
        let name = name_words(&sym.name);
        if query_words.len() == owner_words.len() + name.len()
            && query_words.starts_with(&owner_words)
            && query_words.ends_with(&name)
        {
            (950, "owner and name")
        } else {
            return None;
        }
    };
    let score = if is_test { base / 4 } else { base };
    Some((score, reason.to_string()))
}

/// `query` is this path, or its last segments with at least one folder.
fn is_path_of(path: &str, query_lower: &str) -> bool {
    let query = query_lower.replace('\\', "/");
    let query = query.trim_start_matches("./");
    let path = path.to_lowercase();
    query.contains('/')
        && path
            .strip_suffix(query)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
}

pub fn search(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphSearchParams,
) -> Result<CodegraphSearchResult, QueryError> {
    let query = params.query.trim();
    if query.is_empty() {
        return Err(QueryError::InvalidParams("query is empty".to_string()));
    }
    let limit = match params.limit {
        Some(value) => {
            let value = value.get();
            if value == 0 {
                return Err(QueryError::InvalidParams(
                    "limit must be at least 1".to_string(),
                ));
            }
            value.min(200) as usize
        }
        None => 20,
    };
    let query_lower = query.to_lowercase();
    let query_words = name_words(query);
    let rpc_nodes = rpc_search_nodes(graph, query);
    let mut hits: Vec<(u64, GraphSearchHit, usize, u32)> = Vec::new();
    let qualified = split_qualified(query);
    for (fi, facts) in graph.files.iter().enumerate() {
        let boundary = graph.boundaries[fi];
        let file_test = boundary == GraphBoundary::Test;
        let found = if is_path_of(&facts.path, &query_lower) {
            Some((1100, "path".to_string()))
        } else {
            score_candidate(
                file_name(&facts.path),
                &facts.path,
                file_test,
                &query_lower,
                &query_words,
            )
        };
        if let Some((score, reason)) = found {
            let node = Node {
                file: fi as u32,
                symbol: None,
            };
            if !rpc_nodes.contains_key(&node) {
                hits.push((
                    score,
                    GraphSearchHit {
                        node: node_ref(graph, node),
                        kind: None,
                        boundary,
                        score: s64(score),
                        reason,
                    },
                    fi,
                    0,
                ));
            }
        }
        for (si, sym) in facts.symbols.iter().enumerate() {
            let is_test = sym.is_test || file_test;
            let by_name =
                score_candidate(&sym.name, &facts.path, is_test, &query_lower, &query_words);
            let by_owner = score_owner(sym, &facts.path, is_test, qualified, &query_words);
            // The first of two equal scores keeps its reason.
            let best = match (by_name, by_owner) {
                (Some(name), Some(owner)) if owner.0 > name.0 => Some(owner),
                (name, owner) => name.or(owner),
            };
            if let Some((score, reason)) = best {
                let node = Node {
                    file: fi as u32,
                    symbol: Some(si as u32),
                };
                if !rpc_nodes.contains_key(&node) {
                    hits.push((
                        score,
                        GraphSearchHit {
                            node: node_ref(graph, node),
                            kind: Some(sym.kind),
                            boundary,
                            score: s64(score),
                            reason,
                        },
                        fi,
                        si as u32 + 1,
                    ));
                }
            }
        }
    }
    for (&node, &(score, reason)) in &rpc_nodes {
        let fi = node.file as usize;
        let boundary = graph.boundaries[fi];
        let (kind, order) = match node.symbol {
            Some(si) => {
                let facts = &graph.files[fi];
                (facts.symbols.get(si as usize).map(|sym| sym.kind), si + 1)
            }
            None => (None, 0),
        };
        hits.push((
            score,
            GraphSearchHit {
                node: node_ref(graph, node),
                kind,
                boundary,
                score: s64(score),
                reason: reason.to_string(),
            },
            fi,
            order,
        ));
    }
    hits.sort_by(|a, b| {
        Reverse(a.0)
            .cmp(&Reverse(b.0))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    let total = hits.len();
    let hits: Vec<GraphSearchHit> = hits
        .into_iter()
        .take(limit)
        .map(|(_, hit, _, _)| hit)
        .collect();
    Ok(CodegraphSearchResult {
        snapshot,
        hits,
        total: s64(total as u64),
    })
}

pub fn inspect(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphInspectParams,
    observed: &Observed,
) -> Result<CodegraphInspectResult, QueryError> {
    let target = resolve_target(graph, &params.target)?;
    let (file_idx, symbol_nodes): (u32, Vec<Node>) = match target {
        Target::File(fi) => {
            let facts = &graph.files[fi as usize];
            let nodes = (0..facts.symbols.len())
                .map(|si| Node {
                    file: fi,
                    symbol: Some(si as u32),
                })
                .collect();
            (fi, nodes)
        }
        Target::Symbol(node) => (node.file, vec![node]),
    };
    let symbols: Vec<GraphSymbol> = symbol_nodes
        .iter()
        .filter_map(|&node| graph_symbol(graph, node))
        .collect();
    let matches = |node: Node| -> bool {
        match target {
            Target::File(fi) => node.file == fi,
            Target::Symbol(sym) => node == sym,
        }
    };
    let outgoing_all: Vec<&Edge> = graph
        .edges
        .iter()
        .filter(|edge| matches(edge.from))
        .collect();
    let incoming_all: Vec<&Edge> = graph.edges.iter().filter(|edge| matches(edge.to)).collect();
    let outgoing_total = outgoing_all.len();
    let incoming_total = incoming_all.len();
    let outgoing: Vec<GraphEdge> = outgoing_all
        .into_iter()
        .take(INSPECT_EDGE_LIMIT)
        .map(|edge| proto_edge(graph, edge, observed))
        .collect();
    let incoming: Vec<GraphEdge> = incoming_all
        .into_iter()
        .take(INSPECT_EDGE_LIMIT)
        .map(|edge| proto_edge(graph, edge, observed))
        .collect();
    Ok(CodegraphInspectResult {
        snapshot,
        file: graph_file(graph, file_idx),
        symbols,
        incoming,
        outgoing,
        incoming_total: s64(incoming_total as u64),
        outgoing_total: s64(outgoing_total as u64),
    })
}

pub fn neighbors(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphNeighborsParams,
    observed: &Observed,
) -> Result<CodegraphNeighborsResult, QueryError> {
    neighbors_with(graph, snapshot, params, observed, true).map(|found| found.result)
}

/// Neighbors with what a reader needs to trust the list.
pub struct Neighbors {
    pub result: CodegraphNeighborsResult,
    /// Edges left out because they touch a test.
    pub hidden_tests: u64,
    /// Ids (paths for whole files) of the nodes in `result` that are tests.
    pub test_nodes: HashSet<String>,
    /// For the callers of one Rust function.
    pub calls: Option<NamedCalls>,
}

/// How every call written with one function's name was settled, tests included.
/// Without open calls the function's list of callers is complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedCalls {
    pub name: String,
    pub typed: u64,
    pub syntax: u64,
    /// `(path, line)` of the calls nobody could settle.
    pub open: Vec<(String, u32)>,
    /// The trait methods the function implements, or its implementations:
    /// calls through them are their edges, not this function's.
    pub related: Vec<GraphNodeRef>,
}

fn named_calls(graph: &Graph, node: Node) -> Option<NamedCalls> {
    let symbol = graph.files[node.file as usize]
        .symbols
        .get(node.symbol? as usize)?;
    if graph.files[node.file as usize].language != GraphLanguage::Rust
        || !matches!(
            symbol.kind,
            GraphSymbolKind::Function | GraphSymbolKind::Method
        )
    {
        return None;
    }
    let mut found = NamedCalls {
        name: symbol.name.clone(),
        typed: 0,
        syntax: 0,
        open: Vec::new(),
        related: [&graph.trait_method, &graph.implementations]
            .into_iter()
            .filter_map(|links| links.get(&node))
            .flatten()
            .map(|&other| node_ref(graph, other))
            .collect(),
    };
    for (file, checks) in graph.files.iter().zip(&graph.checks) {
        if file.language != GraphLanguage::Rust {
            continue;
        }
        for (call, check) in file.calls.iter().zip(checks) {
            if call.name != symbol.name {
                continue;
            }
            match check {
                CallCheck::Typed => found.typed += 1,
                CallCheck::Syntax => found.syntax += 1,
                CallCheck::Open => found.open.push((file.path.clone(), call.line)),
            }
        }
    }
    Some(found)
}

/// [`neighbors`] that can leave out edges to and from tests. A test that is
/// itself the target keeps all its edges.
pub fn neighbors_with(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphNeighborsParams,
    observed: &Observed,
    tests: bool,
) -> Result<Neighbors, QueryError> {
    let depth = params.depth.map(|v| v.get()).unwrap_or(1);
    if !(1..=4).contains(&depth) {
        return Err(QueryError::InvalidParams(
            "depth must be between 1 and 4".to_string(),
        ));
    }
    let limit = params.limit.map(|v| v.get()).unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(QueryError::InvalidParams(
            "limit must be between 1 and 500".to_string(),
        ));
    }
    let target = resolve_target(graph, &params.target)?;
    let kinds: HashSet<GraphEdgeKind> = params.kinds.iter().copied().collect();
    let kind_allowed = |kind: GraphEdgeKind| kinds.is_empty() || kinds.contains(&kind);

    let mut start = target.nodes(graph);
    start.sort();
    start.dedup();
    let calls = match start.as_slice() {
        [node] if !matches!(params.direction, GraphDirection::Out) => named_calls(graph, *node),
        _ => None,
    };
    let mut distance: HashMap<Node, u32> = HashMap::new();
    let mut queue: VecDeque<Node> = VecDeque::new();
    for node in start {
        distance.insert(node, 0);
        queue.push_back(node);
    }
    let mut collected: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut hidden: HashSet<u32> = HashSet::new();
    while let Some(node) = queue.pop_front() {
        let d = distance[&node];
        if d >= depth as u32 {
            continue;
        }
        let out_indices: &[u32] = if matches!(params.direction, GraphDirection::In) {
            &[]
        } else {
            graph.outgoing.get(&node).map_or(&[], Vec::as_slice)
        };
        let in_indices: &[u32] = if matches!(params.direction, GraphDirection::Out) {
            &[]
        } else {
            graph.incoming.get(&node).map_or(&[], Vec::as_slice)
        };
        for (indices, forward) in [(out_indices, true), (in_indices, false)] {
            for &ei in indices {
                let edge = &graph.edges[ei as usize];
                if !kind_allowed(edge.kind) {
                    continue;
                }
                let next = if forward { edge.to } else { edge.from };
                if !tests && node_is_test(graph, next) && !node_is_test(graph, node) {
                    hidden.insert(ei);
                    continue;
                }
                if seen.insert(ei) {
                    collected.push(ei);
                }
                if let std::collections::hash_map::Entry::Vacant(e) = distance.entry(next) {
                    e.insert(d + 1);
                    queue.push_back(next);
                }
            }
        }
    }
    let total = collected.len();
    let offset = params.offset.map(|v| v.get()).unwrap_or(0) as usize;
    let start_at = offset.min(total);
    let end_at = start_at.saturating_add(limit as usize).min(total);
    let edges: Vec<GraphEdge> = collected[start_at..end_at]
        .iter()
        .map(|&ei| proto_edge(graph, &graph.edges[ei as usize], observed))
        .collect();
    let test_nodes = collected[start_at..end_at]
        .iter()
        .flat_map(|&ei| {
            let edge = &graph.edges[ei as usize];
            [edge.from, edge.to]
        })
        .filter(|&node| node_is_test(graph, node))
        .filter_map(|node| graph.node_ids.get(&node).cloned())
        .collect();
    let next_offset = if end_at < total {
        Some(s64(end_at as u64))
    } else {
        None
    };
    Ok(Neighbors {
        result: CodegraphNeighborsResult {
            snapshot,
            edges,
            total: s64(total as u64),
            next_offset,
        },
        hidden_tests: hidden.len() as u64,
        test_nodes,
        calls,
    })
}

struct FlowContext<'a> {
    graph: &'a Graph,
    params: &'a CodegraphFlowParams,
    observed: &'a Observed,
    max_depth: u32,
    limit: usize,
    /// Distance from each node to the goal within `max_depth`; `None` keeps
    /// every branch.
    goal_allowed: Option<HashMap<Node, u32>>,
    goal_nodes: Option<HashSet<Node>>,
    steps: Vec<GraphFlowStep>,
    truncated: bool,
}

/// One candidate child produced by expanding a node, before it is selected.
struct ChildDraft {
    step: GraphFlowStep,
    to: Node,
}

/// One selected step while the shallow-first selection is being built.
struct WorkStep {
    step: GraphFlowStep,
    parent: Option<usize>,
    order: usize,
    depth: u32,
    node: Node,
    path: Vec<Node>,
    stop: Option<GraphFlowStop>,
}

impl<'a> FlowContext<'a> {
    /// A step to `node` at `depth` can still reach the goal in time.
    fn allowed_node(&self, node: Node, depth: u32) -> bool {
        match &self.goal_allowed {
            None => true,
            Some(allowed) => {
                depth <= self.max_depth
                    && allowed
                        .get(&node)
                        .is_some_and(|distance| *distance <= self.max_depth - depth)
            }
        }
    }

    fn control(&self, call: &crate::facts::CallFacts) -> Vec<GraphControlFrame> {
        call.control
            .iter()
            .map(|frame| GraphControlFrame {
                kind: frame.kind,
                label: clip(&frame.label, TEXT_MAX_CHARS),
                line: s64(u64::from(frame.line)),
            })
            .collect()
    }

    fn edge_child(&self, edge_index: u32, depth: u32, path: &[Node]) -> Option<ChildDraft> {
        let edge = &self.graph.edges[edge_index as usize];
        if !self.allowed_node(edge.to, depth) {
            return None;
        }
        let call = edge.call.and_then(|ci| {
            self.graph.files[edge.from.file as usize]
                .calls
                .get(ci as usize)
        });
        let source_file = self.graph.files[edge.from.file as usize].path.clone();
        let (control, awaited, args, bound_to) = match call {
            Some(call) => (
                self.control(call),
                call.awaited,
                call.args.iter().map(|a| clip(a, TEXT_MAX_CHARS)).collect(),
                call.bound_to.clone(),
            ),
            None => (Vec::new(), false, Vec::new(), None),
        };
        let stop = if edge.status == GraphEdgeStatus::Ambiguous {
            Some(GraphFlowStop::Ambiguous)
        } else {
            let cycle = path.contains(&edge.to);
            if cycle {
                Some(GraphFlowStop::Cycle)
            } else if depth >= self.max_depth {
                Some(GraphFlowStop::Depth)
            } else {
                None
            }
        };
        Some(ChildDraft {
            step: GraphFlowStep {
                index: s64(0),
                parent: None,
                depth: s64(u64::from(depth)),
                node: node_ref(self.graph, edge.to),
                call_file: source_file,
                call_line: s64(u64::from(edge.line)),
                kind: edge.kind,
                status: edge.status,
                control,
                awaited,
                args,
                bound_to,
                stop,
                observed: self.observed.contains(&(edge.from, edge.to)),
            },
            to: edge.to,
        })
    }

    /// Every child DFS would create for `node`, in the same call order.
    fn children_of(&self, node: Node, depth: u32, path: &[Node]) -> (Vec<ChildDraft>, bool) {
        let out_indices: &[u32] = self.graph.outgoing.get(&node).map_or(&[], Vec::as_slice);
        let facts = &self.graph.files[node.file as usize];
        let mut calls: Vec<usize> = Vec::new();
        if let Some(si) = node.symbol {
            for (ci, call) in facts.calls.iter().enumerate() {
                if call.enclosing == Some(si) {
                    calls.push(ci);
                }
            }
        }
        let mut by_call: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut non_call: Vec<u32> = Vec::new();
        for &ei in out_indices {
            let edge = &self.graph.edges[ei as usize];
            if edge.kind == GraphEdgeKind::Import {
                continue;
            }
            match edge.call {
                Some(ci) => by_call.entry(ci).or_default().push(ei),
                None => non_call.push(ei),
            }
        }
        let mut children = Vec::new();
        for ci in calls {
            let ci32 = ci as u32;
            match by_call.get(&ci32) {
                Some(edges) => {
                    for &ei in edges {
                        if let Some(child) = self.edge_child(ei, depth + 1, path) {
                            children.push(child);
                        }
                    }
                }
                None => {
                    if self.params.include_external && self.goal_allowed.is_none() {
                        let call = &facts.calls[ci];
                        let kind = match call.callee {
                            Callee::Jsx => GraphEdgeKind::Render,
                            _ => GraphEdgeKind::Call,
                        };
                        let node_ref = GraphNodeRef {
                            file: facts.path.clone(),
                            symbol_id: None,
                            name: call.name.clone(),
                            line: s64(u64::from(call.line)),
                        };
                        let control = self.control(call);
                        let args: Vec<String> =
                            call.args.iter().map(|a| clip(a, TEXT_MAX_CHARS)).collect();
                        children.push(ChildDraft {
                            step: GraphFlowStep {
                                index: s64(0),
                                parent: None,
                                depth: s64(u64::from(depth + 1)),
                                node: node_ref,
                                call_file: facts.path.clone(),
                                call_line: s64(u64::from(call.line)),
                                kind,
                                status: GraphEdgeStatus::Resolved,
                                control,
                                awaited: call.awaited,
                                args,
                                bound_to: call.bound_to.clone(),
                                stop: Some(GraphFlowStop::External),
                                observed: false,
                            },
                            to: Node {
                                file: node.file,
                                symbol: None,
                            },
                        });
                    }
                }
            }
        }
        for ei in non_call {
            if let Some(child) = self.edge_child(ei, depth + 1, path) {
                children.push(child);
            }
        }
        let mut extra_truncated = false;
        if is_bodyless_trait_method(self.graph, node)
            && let Some(impls) = self.graph.implementations.get(&node)
        {
            let facts = &self.graph.files[node.file as usize];
            let Some(sym) = symbol_at(self.graph, node) else {
                return (children, extra_truncated);
            };
            let call_file = facts.path.clone();
            let call_line = s64(u64::from(sym.start_line));
            let child_depth = depth + 1;
            if let Some(target) = single_non_test_impl(self.graph, node) {
                if self.allowed_node(target, child_depth) {
                    let cycle = path.contains(&target);
                    let stop = if cycle {
                        Some(GraphFlowStop::Cycle)
                    } else if child_depth >= self.max_depth {
                        Some(GraphFlowStop::Depth)
                    } else {
                        None
                    };
                    children.push(ChildDraft {
                        step: GraphFlowStep {
                            index: s64(0),
                            parent: None,
                            depth: s64(u64::from(child_depth)),
                            node: node_ref(self.graph, target),
                            call_file,
                            call_line,
                            kind: GraphEdgeKind::Call,
                            status: GraphEdgeStatus::Ambiguous,
                            control: Vec::new(),
                            awaited: false,
                            args: Vec::new(),
                            bound_to: None,
                            stop,
                            observed: false,
                        },
                        to: target,
                    });
                }
            } else {
                if impls.len() > 5 {
                    extra_truncated = true;
                }
                for &target in impls.iter().take(5) {
                    if !self.allowed_node(target, child_depth) {
                        continue;
                    }
                    children.push(ChildDraft {
                        step: GraphFlowStep {
                            index: s64(0),
                            parent: None,
                            depth: s64(u64::from(child_depth)),
                            node: node_ref(self.graph, target),
                            call_file: call_file.clone(),
                            call_line,
                            kind: GraphEdgeKind::Call,
                            status: GraphEdgeStatus::Ambiguous,
                            control: Vec::new(),
                            awaited: false,
                            args: Vec::new(),
                            bound_to: None,
                            stop: Some(GraphFlowStop::Ambiguous),
                            observed: false,
                        },
                        to: target,
                    });
                }
            }
        }
        (children, extra_truncated)
    }

    /// Breadth-first selection: keep at most `limit` shallowest steps, reserving
    /// one goal path when a goal is set. The returned steps are in DFS order.
    fn select(&mut self, entry: Node) {
        let mut work: Vec<WorkStep> = Vec::new();
        let mut forced: HashMap<(Option<usize>, usize), usize> = HashMap::new();
        let mut forced_count = 0usize;

        if let (Some(allowed), Some(goal_nodes)) = (&self.goal_allowed, &self.goal_nodes)
            && !goal_nodes.contains(&entry)
            && let Some(mut dist) = allowed.get(&entry).copied()
        {
            let mut node = entry;
            let mut depth = 0u32;
            let mut path = vec![entry];
            let mut parent = None;
            while dist > 0 && depth < self.max_depth {
                let (children, _) = self.children_of(node, depth, &path);
                let Some((order, child)) = children.into_iter().enumerate().find(|(_, child)| {
                    allowed
                        .get(&child.to)
                        .is_some_and(|distance| *distance + 1 == dist)
                }) else {
                    break;
                };
                let id = work.len();
                let next_dist = allowed[&child.to];
                let stop = child.step.stop;
                let target = child.to;
                let mut child_path = path.clone();
                child_path.push(target);
                work.push(WorkStep {
                    step: child.step,
                    parent,
                    order,
                    depth: depth + 1,
                    node: target,
                    path: child_path.clone(),
                    stop,
                });
                forced.insert((parent, order), id);
                forced_count += 1;
                parent = Some(id);
                depth += 1;
                dist = next_dist;
                let reached = goal_nodes.contains(&target);
                node = target;
                path = child_path;
                if reached || stop.is_some() {
                    break;
                }
            }
        }

        let capacity = self.limit.saturating_sub(forced_count);
        if capacity > 0 {
            let mut selected_nonforced = 0usize;
            let mut queue: VecDeque<(Node, Option<usize>, u32, Vec<Node>)> = VecDeque::new();
            queue.push_back((entry, None, 0, vec![entry]));
            while let Some((node, parent, depth, path)) = queue.pop_front() {
                if selected_nonforced >= capacity {
                    break;
                }
                let (children, extra_truncated) = self.children_of(node, depth, &path);
                if extra_truncated {
                    self.truncated = true;
                }
                for (order, child) in children.into_iter().enumerate() {
                    if let Some(&id) = forced.get(&(parent, order)) {
                        if child.step.stop.is_none() && selected_nonforced < capacity {
                            let step = &work[id];
                            queue.push_back((step.node, Some(id), step.depth, step.path.clone()));
                        }
                        continue;
                    }
                    if selected_nonforced >= capacity {
                        break;
                    }
                    let id = work.len();
                    let stop = child.step.stop;
                    let target = child.to;
                    let child_depth = depth + 1;
                    let mut child_path = path.clone();
                    child_path.push(target);
                    work.push(WorkStep {
                        step: child.step,
                        parent,
                        order,
                        depth: child_depth,
                        node: target,
                        path: child_path.clone(),
                        stop,
                    });
                    selected_nonforced += 1;
                    if stop.is_none() {
                        queue.push_back((target, Some(id), child_depth, child_path));
                    }
                }
            }
        }

        let mut child_lists: Vec<Vec<usize>> = vec![Vec::new(); work.len()];
        let mut roots: Vec<usize> = Vec::new();
        for (id, step) in work.iter().enumerate() {
            match step.parent {
                Some(parent) => child_lists[parent].push(id),
                None => roots.push(id),
            }
        }
        for list in &mut child_lists {
            list.sort_by_key(|&id| work[id].order);
        }
        roots.sort_by_key(|&id| work[id].order);

        let (root_children, root_extra) = self.children_of(entry, 0, &[entry]);
        if root_extra {
            self.truncated = true;
        }
        let mut limit_cut = root_children.len() > roots.len();
        for id in 0..work.len() {
            if work[id].stop.is_some() {
                continue;
            }
            let (valid, extra_truncated) =
                self.children_of(work[id].node, work[id].depth, &work[id].path);
            if extra_truncated {
                self.truncated = true;
            }
            if valid.len() > child_lists[id].len() {
                work[id].stop = Some(GraphFlowStop::Limit);
                limit_cut = true;
            }
        }
        if limit_cut {
            self.truncated = true;
        }

        let mut ordered = Vec::with_capacity(work.len());
        let mut remap = vec![usize::MAX; work.len()];
        fn visit(
            id: usize,
            work: &[WorkStep],
            children: &[Vec<usize>],
            ordered: &mut Vec<GraphFlowStep>,
            remap: &mut [usize],
        ) {
            let index = ordered.len();
            remap[id] = index;
            let mut step = work[id].step.clone();
            step.index = s64(index as u64);
            step.parent = work[id].parent.map(|parent| s64(remap[parent] as u64));
            step.stop = work[id].stop;
            ordered.push(step);
            for &child in &children[id] {
                visit(child, work, children, ordered, remap);
            }
        }
        for root in roots {
            visit(root, &work, &child_lists, &mut ordered, &mut remap);
        }
        self.steps = ordered;
    }
}

pub fn flow(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphFlowParams,
    observed: &Observed,
) -> Result<CodegraphFlowResult, QueryError> {
    let depth = params.depth.map(|v| v.get()).unwrap_or(5);
    if !(1..=12).contains(&depth) {
        return Err(QueryError::InvalidParams(
            "depth must be between 1 and 12".to_string(),
        ));
    }
    let limit = params.limit.map(|v| v.get()).unwrap_or(120);
    if !(1..=400).contains(&limit) {
        return Err(QueryError::InvalidParams(
            "limit must be between 1 and 400".to_string(),
        ));
    }
    let entry = match resolve_target(graph, &params.entry)? {
        Target::Symbol(node) => node,
        Target::File(_) => {
            return Err(QueryError::InvalidParams(
                "entry must be a symbol id".to_string(),
            ));
        }
    };
    let goal = match &params.goal {
        Some(text) => Some(resolve_target(graph, text)?),
        None => None,
    };
    let goal_nodes = goal
        .as_ref()
        .map(|goal| goal.nodes(graph).into_iter().collect());
    let goal_allowed = match goal {
        Some(goal) if !goal.contains(entry) => Some(reverse_reachable(graph, &goal, depth as u32)),
        _ => None,
    };
    let entry_params: Vec<String> = graph.files[entry.file as usize]
        .symbols
        .get(entry.symbol.unwrap_or(0) as usize)
        .map(|sym| {
            sym.params
                .iter()
                .map(|p| match &p.type_text {
                    Some(ty) => format!("{}: {}", p.name, ty),
                    None => p.name.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let mut context = FlowContext {
        graph,
        params,
        observed,
        max_depth: depth as u32,
        limit: limit as usize,
        goal_allowed,
        goal_nodes,
        steps: Vec::new(),
        truncated: false,
    };
    context.select(entry);
    Ok(CodegraphFlowResult {
        snapshot,
        entry: node_ref(graph, entry),
        entry_params,
        steps: context.steps,
        truncated: context.truncated,
    })
}

/// Nodes that can reach `goal` in at most `max_depth` flow edges. Ambiguous
/// edges only count when they point straight at the goal.
fn reverse_reachable(graph: &Graph, goal: &Target, max_depth: u32) -> HashMap<Node, u32> {
    let mut distance: HashMap<Node, u32> = HashMap::new();
    let mut queue: VecDeque<Node> = VecDeque::new();
    for node in goal.nodes(graph) {
        if let std::collections::hash_map::Entry::Vacant(slot) = distance.entry(node) {
            slot.insert(0);
            queue.push_back(node);
        }
    }
    while let Some(current) = queue.pop_front() {
        let d = distance[&current];
        if d >= max_depth {
            continue;
        }
        if let Some(in_edges) = graph.incoming.get(&current) {
            for &ei in in_edges {
                let edge = &graph.edges[ei as usize];
                if edge.kind == GraphEdgeKind::Import {
                    continue;
                }
                if edge.status != GraphEdgeStatus::Resolved && d != 0 {
                    continue;
                }
                let previous = edge.from;
                if let std::collections::hash_map::Entry::Vacant(slot) = distance.entry(previous) {
                    slot.insert(d + 1);
                    queue.push_back(previous);
                }
            }
        }
        // A trait -> impl step exists in the flow either because that impl is
        // the goal itself or because it is the only non-test impl.
        if let Some(trait_nodes) = graph.trait_method.get(&current) {
            for &trait_node in trait_nodes {
                if !is_bodyless_trait_method(graph, trait_node) {
                    continue;
                }
                let single = single_non_test_impl(graph, trait_node) == Some(current);
                if (d == 0 || single)
                    && let std::collections::hash_map::Entry::Vacant(slot) =
                        distance.entry(trait_node)
                {
                    slot.insert(d + 1);
                    queue.push_back(trait_node);
                }
            }
        }
    }
    distance
}

pub fn impact(
    graph: &Graph,
    snapshot: SafeU64,
    params: &CodegraphImpactParams,
) -> Result<CodegraphImpactResult, QueryError> {
    let depth = params.depth.map(|v| v.get()).unwrap_or(3);
    if !(1..=6).contains(&depth) {
        return Err(QueryError::InvalidParams(
            "depth must be between 1 and 6".to_string(),
        ));
    }
    let limit = params.limit.map(|v| v.get()).unwrap_or(200);
    if !(1..=500).contains(&limit) {
        return Err(QueryError::InvalidParams(
            "limit must be between 1 and 500".to_string(),
        ));
    }
    if params.targets.is_empty() {
        return Ok(CodegraphImpactResult {
            snapshot,
            changed: Vec::new(),
            items: Vec::new(),
            total: s64(0),
            truncated: false,
        });
    }
    let mut targets = Vec::with_capacity(params.targets.len());
    for text in &params.targets {
        targets.push(resolve_target(graph, text)?);
    }
    let changed: Vec<GraphNodeRef> = targets
        .iter()
        .map(|target| match target {
            Target::File(fi) => file_ref(graph, *fi),
            Target::Symbol(node) => node_ref(graph, *node),
        })
        .collect();
    let mut sources: Vec<Node> = Vec::new();
    for target in &targets {
        sources.extend(target.nodes(graph));
    }
    sources.sort();
    sources.dedup();
    let source_set: HashSet<Node> = sources.iter().copied().collect();

    // Trait method targets drag their implementations in: changing a trait
    // signature forces every impl to be edited. That link is certain.
    let trait_sources: Vec<Node> = sources
        .iter()
        .copied()
        .filter(|node| graph.implementations.contains_key(node))
        .collect();

    // Pass one: resolved edges and certain trait -> impl links, so anything
    // found here has an all-certain path to a changed target.
    let mut resolved_distance: HashMap<Node, u32> = HashMap::new();
    let mut resolved_path: HashMap<Node, Vec<Node>> = HashMap::new();
    let mut resolved_order: Vec<Node> = Vec::new();
    let mut queue: VecDeque<Node> = VecDeque::new();
    for &source in &sources {
        resolved_distance.insert(source, 0);
        resolved_path.insert(source, vec![source]);
        queue.push_back(source);
    }
    for &trait_node in &trait_sources {
        if let Some(impls) = graph.implementations.get(&trait_node) {
            for &impl_node in impls {
                if source_set.contains(&impl_node) || resolved_distance.contains_key(&impl_node) {
                    continue;
                }
                resolved_distance.insert(impl_node, 1);
                resolved_path.insert(impl_node, vec![impl_node, trait_node]);
                resolved_order.push(impl_node);
                queue.push_back(impl_node);
            }
        }
    }
    while let Some(current) = queue.pop_front() {
        let d = resolved_distance[&current];
        if d >= depth as u32 {
            continue;
        }
        let Some(in_edges) = graph.incoming.get(&current) else {
            continue;
        };
        let current_path = resolved_path[&current].clone();
        for &ei in in_edges {
            let edge = &graph.edges[ei as usize];
            if edge.status != GraphEdgeStatus::Resolved {
                continue;
            }
            let caller = edge.from;
            if source_set.contains(&caller) || resolved_distance.contains_key(&caller) {
                continue;
            }
            let mut path = Vec::with_capacity(current_path.len() + 1);
            path.push(caller);
            path.extend_from_slice(&current_path);
            resolved_distance.insert(caller, d + 1);
            resolved_path.insert(caller, path);
            resolved_order.push(caller);
            queue.push_back(caller);
        }
    }

    // Pass two: all edges, plus callers of the trait method when the
    // impacted node is an impl method (dynamic dispatch, never certain).
    let mut all_distance: HashMap<Node, u32> = HashMap::new();
    let mut all_path: HashMap<Node, Vec<Node>> = HashMap::new();
    let mut all_order: Vec<Node> = Vec::new();
    let mut queue: VecDeque<Node> = VecDeque::new();
    for &source in &sources {
        all_distance.insert(source, 0);
        all_path.insert(source, vec![source]);
        queue.push_back(source);
    }
    for &trait_node in &trait_sources {
        if let Some(impls) = graph.implementations.get(&trait_node) {
            for &impl_node in impls {
                if source_set.contains(&impl_node) || all_distance.contains_key(&impl_node) {
                    continue;
                }
                all_distance.insert(impl_node, 1);
                all_path.insert(impl_node, vec![impl_node, trait_node]);
                all_order.push(impl_node);
                queue.push_back(impl_node);
            }
        }
    }
    while let Some(current) = queue.pop_front() {
        let d = all_distance[&current];
        if d >= depth as u32 {
            continue;
        }
        let current_path = all_path[&current].clone();
        if let Some(in_edges) = graph.incoming.get(&current) {
            for &ei in in_edges {
                let edge = &graph.edges[ei as usize];
                let caller = edge.from;
                if source_set.contains(&caller) || all_distance.contains_key(&caller) {
                    continue;
                }
                let mut path = Vec::with_capacity(current_path.len() + 1);
                path.push(caller);
                path.extend_from_slice(&current_path);
                all_distance.insert(caller, d + 1);
                all_path.insert(caller, path);
                all_order.push(caller);
                queue.push_back(caller);
            }
        }
        if let Some(trait_nodes) = graph.trait_method.get(&current) {
            for &trait_node in trait_nodes {
                let Some(trait_in) = graph.incoming.get(&trait_node) else {
                    continue;
                };
                for &ei in trait_in {
                    let edge = &graph.edges[ei as usize];
                    let caller = edge.from;
                    if source_set.contains(&caller) || all_distance.contains_key(&caller) {
                        continue;
                    }
                    let mut path = Vec::with_capacity(current_path.len() + 2);
                    path.push(caller);
                    path.push(trait_node);
                    path.extend_from_slice(&current_path);
                    all_distance.insert(caller, d + 1);
                    all_path.insert(caller, path);
                    all_order.push(caller);
                    queue.push_back(caller);
                }
            }
        }
    }

    let mut ordered: Vec<Node> = resolved_order.clone();
    ordered.extend(
        all_order
            .iter()
            .filter(|node| !resolved_distance.contains_key(node))
            .copied(),
    );

    let mut items: Vec<(u32, GraphImpactItem)> = Vec::with_capacity(ordered.len());
    for (seq, node) in ordered.iter().enumerate() {
        let (d, certain, path) = match (resolved_distance.get(node), resolved_path.get(node)) {
            (Some(&d), Some(path)) => (d, true, path),
            _ => (all_distance[node], false, &all_path[node]),
        };
        let level = if d == 1 {
            GraphImpactLevel::Direct
        } else {
            GraphImpactLevel::Indirect
        };
        let chain: Vec<GraphNodeRef> = path.iter().map(|&n| node_ref(graph, n)).collect();
        let is_test = node_is_test(graph, *node);
        items.push((
            seq as u32,
            GraphImpactItem {
                node: node_ref(graph, *node),
                level,
                is_test,
                certain,
                path: chain,
            },
        ));
    }
    items.sort_by_key(|(seq, item)| {
        let level_rank = match item.level {
            GraphImpactLevel::Changed => 0u8,
            GraphImpactLevel::Direct => 1,
            GraphImpactLevel::Indirect => 2,
        };
        (level_rank, item.is_test, !item.certain, *seq)
    });
    let total = items.len();
    let items = cut_impact(
        items.into_iter().map(|(_, item)| item).collect(),
        limit as usize,
    );
    Ok(CodegraphImpactResult {
        snapshot,
        changed,
        items,
        total: s64(total as u64),
        truncated: total > limit as usize,
    })
}

/// At most `limit` items in their order. Each of direct callers, tests and
/// indirect callers keeps up to a fifth of the room, so that a file used
/// everywhere still says which tests cover it.
fn cut_impact(items: Vec<GraphImpactItem>, limit: usize) -> Vec<GraphImpactItem> {
    let group = |item: &GraphImpactItem| match (item.is_test, item.level) {
        (true, _) => 1,
        (false, GraphImpactLevel::Indirect) => 2,
        (false, _) => 0,
    };
    let mut waiting = [0usize; 3];
    for item in &items {
        waiting[group(item)] += 1;
    }
    let mut room = limit;
    let mut taken = [0usize; 3];
    for share in [limit / 5, limit] {
        for (taken, waiting) in taken.iter_mut().zip(&mut waiting) {
            let more = share.min(*waiting).min(room);
            *taken += more;
            *waiting -= more;
            room -= more;
        }
    }
    items
        .into_iter()
        .filter(|item| {
            let left = &mut taken[group(item)];
            let keep = *left > 0;
            *left = left.saturating_sub(1);
            keep
        })
        .collect()
}

pub(crate) fn node_is_test(graph: &Graph, node: Node) -> bool {
    let facts = &graph.files[node.file as usize];
    if graph.boundaries[node.file as usize] == GraphBoundary::Test {
        return true;
    }
    node.symbol
        .and_then(|si| facts.symbols.get(si as usize))
        .is_some_and(|sym| sym.is_test)
}

fn symbol_at(graph: &Graph, node: Node) -> Option<&crate::facts::SymbolFacts> {
    node.symbol
        .and_then(|si| graph.files[node.file as usize].symbols.get(si as usize))
}

/// A trait method declaration without a body: its signature still ends with
/// the `;` of the declaration.
pub(crate) fn is_bodyless_trait_method(graph: &Graph, node: Node) -> bool {
    graph.implementations.contains_key(&node)
        && symbol_at(graph, node).is_some_and(|sym| sym.signature.trim_end().ends_with(';'))
}

pub(crate) fn single_non_test_impl(graph: &Graph, trait_node: Node) -> Option<Node> {
    let impls = graph.implementations.get(&trait_node)?;
    let mut non_test = impls.iter().copied().filter(|&n| !node_is_test(graph, n));
    let first = non_test.next()?;
    if non_test.next().is_some() {
        None
    } else {
        Some(first)
    }
}
