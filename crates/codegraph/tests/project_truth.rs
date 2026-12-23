//! CG10 measurement copy of repo_truth with project manifests. Ignored: needs `CODEGRAPH_REPO`
//! and, for the comparison, `CODEGRAPH_SCIP` exported from the same content.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use windagent_codegraph::{
    extract::{extract, language_of},
    facts::{Callee, FileFacts, Receiver},
    graph::Graph,
    project::{ManifestFacts, is_manifest, read_manifest},
    resolve::build_project,
    semantic::decode_scip,
};
use windagent_protocol::v3::{GraphBoundary, GraphEdgeStatus, GraphLanguage};

fn load(root: &Path) -> (Vec<Arc<FileFacts>>, Vec<Arc<ManifestFacts>>) {
    let listed = std::process::Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .expect("git ls-files");
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let paths: Vec<&str> = listed.split('\0').collect();
    let (files, manifests) = std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(paths.len().div_ceil(8))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut files = Vec::new();
                    let mut manifests = Vec::new();
                    for path in chunk {
                        let Some(text) = std::fs::read_to_string(root.join(path)).ok() else {
                            continue;
                        };
                        if let Some(language) = language_of(path) {
                            files
                                .push((path.to_string(), Arc::new(extract(path, language, &text))));
                        } else if is_manifest(path)
                            && let Some(facts) = read_manifest(path, &text)
                        {
                            manifests.push(Arc::new(facts));
                        }
                    }
                    (files, manifests)
                })
            })
            .collect();
        let mut files = Vec::new();
        let mut manifests = Vec::new();
        for worker in workers {
            let (f, m) = worker.join().expect("extract");
            files.extend(f);
            manifests.extend(m);
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        (
            files.into_iter().map(|(_, f)| f).collect::<Vec<_>>(),
            manifests,
        )
    });
    (files, manifests)
}

/// `(file, call)` to the targets drawn for it.
fn targets(graph: &Graph) -> BTreeMap<(u32, u32), Vec<&windagent_codegraph::graph::Edge>> {
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for edge in &graph.edges {
        if let Some(call) = edge.call {
            out.entry((edge.from.file, call)).or_default().push(edge);
        }
    }
    out
}

/// One edge per line: caller, callee, kind, status, basis, call line.
fn dump(graph: &Graph) -> String {
    let name = |node: windagent_codegraph::graph::Node| {
        let file = &graph.files[node.file as usize];
        match node.symbol.map(|s| &file.symbols[s as usize]) {
            None => file.path.clone(),
            Some(s) => format!(
                "{}#{}{}{}@{}",
                file.path,
                s.owner.as_deref().unwrap_or(""),
                if s.owner.is_some() { "." } else { "" },
                s.name,
                s.start_line
            ),
        }
    };
    let mut out = String::new();
    for edge in &graph.edges {
        out.push_str(&format!(
            "{}\t{}\t{:?}\t{:?}\t{:?}\t{}\n",
            name(edge.from),
            name(edge.to),
            edge.kind,
            edge.status,
            edge.basis,
            edge.line
        ));
    }
    out
}

fn missed_kind(callee: &Callee) -> String {
    match callee {
        Callee::Bare => "Bare".into(),
        Callee::Path(_) => "Path".into(),
        Callee::Jsx => "Jsx".into(),
        Callee::Method(receiver) => match receiver {
            Receiver::SelfValue => "self".into(),
            Receiver::SelfField(_) => "self.field".into(),
            Receiver::Local {
                type_text, fields, ..
            } => format!(
                "local typed={} fields={}",
                type_text.is_some(),
                !fields.is_empty()
            ),
            Receiver::CallResult(_) => "call result".into(),
            Receiver::Other => "other".into(),
        },
    }
}

#[test]
#[ignore = "needs CODEGRAPH_REPO"]
fn project_syntax_edges_agree_with_the_type_checker() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let started = Instant::now();
    let (files, manifests) = load(Path::new(&root));
    println!(
        "extract {} files {} manifests {:?}",
        files.len(),
        manifests.len(),
        started.elapsed()
    );
    let started = Instant::now();
    let syntax = build_project(files.clone(), &manifests, None);
    println!(
        "build {:?}, edges {}",
        started.elapsed(),
        syntax.edges.len()
    );
    for row in &syntax.stats {
        println!("syntax   {row:?}");
    }
    let Ok(scip) = std::env::var("CODEGRAPH_SCIP") else {
        return;
    };
    let hashes: BTreeMap<_, _> = files
        .iter()
        .map(|f| (f.path.clone(), f.content_hash.clone()))
        .collect();
    let bytes = std::fs::read(scip).expect("scip");
    let semantic = decode_scip(&bytes, |path| hashes.get(path).cloned()).expect("decode");
    let proven = build_project(files, &manifests, Some(&semantic));
    for row in &proven.stats {
        println!("semantic {row:?}");
    }

    if let Ok(path) = std::env::var("CODEGRAPH_DUMP") {
        std::fs::write(format!("{path}.syntax"), dump(&syntax)).expect("dump");
        std::fs::write(path, dump(&proven)).expect("dump");
    }

    let (by_syntax, by_type) = (targets(&syntax), targets(&proven));
    // basis -> (agree, wrong)
    let mut score: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut ambiguous = (0u32, 0u32);
    let mut missed = BTreeMap::<String, u32>::new();
    let mut shown = BTreeMap::<String, u32>::new();
    for (fi, file) in syntax.files.iter().enumerate() {
        if file.language != GraphLanguage::Rust {
            continue;
        }
        let Some(known) = semantic.files.get(&file.path) else {
            continue;
        };
        for (ci, call) in file.calls.iter().enumerate() {
            let Some(truth) = known.targets.get(&(call.line, call.column)) else {
                continue;
            };
            let key = (fi as u32, ci as u32);
            let right = by_type.get(&key).filter(|_| truth.is_some());
            let guess = by_syntax.get(&key);
            let Some(guess) = guess else {
                if right.is_some() {
                    let kind = missed_kind(&call.callee);
                    let count = missed.entry(kind.clone()).or_default();
                    *count += 1;
                    if *count % 97 == 1 && *count < 1000 {
                        println!(
                            "MISSED {kind} {}:{} {} {:?} truth {truth:?}",
                            file.path, call.line, call.name, call.callee
                        );
                    }
                }
                continue;
            };
            let hit = right.is_some_and(|r| guess.iter().any(|g| g.to == r[0].to));
            if guess[0].status == GraphEdgeStatus::Ambiguous {
                if hit {
                    ambiguous.0 += 1
                } else {
                    ambiguous.1 += 1
                }
                continue;
            }
            let basis = format!("{:?}", guess[0].basis);
            let entry = score.entry(basis.clone()).or_default();
            if hit {
                entry.0 += 1;
                continue;
            }
            entry.1 += 1;
            let count = shown.entry(basis.clone()).or_default();
            *count += 1;
            if *count <= 8 {
                let to = guess[0].to;
                println!(
                    "WRONG {basis} {}:{} {} {} -> {} truth {truth:?}",
                    file.path,
                    call.line,
                    call.name,
                    match &call.callee {
                        Callee::Path(q) => q.clone(),
                        other => format!("{other:?}"),
                    },
                    syntax.files[to.file as usize].path,
                );
            }
        }
    }
    println!("resolved by basis (agree, wrong): {score:?}");
    println!(
        "ambiguous (contains truth, not): {ambiguous:?}; workspace calls without edge: {missed:?}"
    );
}

/// `CODEGRAPH_TS_TRUTH` lists one call per line: path, line, column, name,
/// target path (`EXT` outside the repository, `?` unknown), target line and
/// declaration kind, as reported by the TypeScript type checker.
#[test]
#[ignore = "needs CODEGRAPH_REPO and CODEGRAPH_TS_TRUTH"]
fn project_web_edges_agree_with_the_typescript_checker() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let truth =
        std::fs::read_to_string(std::env::var("CODEGRAPH_TS_TRUTH").expect("CODEGRAPH_TS_TRUTH"))
            .expect("truth");
    let truth: BTreeMap<(&str, u32, u32), (&str, u32, &str)> = truth
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            let [path, line, column, _, target, target_line, kind] = f[..] else {
                return None;
            };
            Some((
                (path, line.parse().ok()?, column.parse().ok()?),
                (target, target_line.parse().ok()?, kind),
            ))
        })
        .collect();
    let (files, manifests) = load(Path::new(&root));
    let graph = build_project(files, &manifests, None);
    let edges = targets(&graph);
    let mut score = BTreeMap::<String, (u32, u32)>::new();
    let mut missed = BTreeMap::<String, u32>::new();
    let mut shown = BTreeMap::<String, u32>::new();
    let mut seen = 0u32;
    for (fi, file) in graph.files.iter().enumerate() {
        for (ci, call) in file.calls.iter().enumerate() {
            let Some(&(path, line, kind)) =
                truth.get(&(file.path.as_str(), call.line, call.column))
            else {
                continue;
            };
            seen += 1;
            let Some(guess) = edges.get(&(fi as u32, ci as u32)) else {
                if matches!(
                    kind,
                    "FunctionDeclaration" | "MethodDeclaration" | "ClassDeclaration"
                ) && path != "EXT"
                {
                    *missed.entry(missed_kind(&call.callee)).or_default() += 1;
                }
                continue;
            };
            if path == "?" {
                continue;
            }
            let hit = guess.iter().any(|edge| {
                let target = &graph.files[edge.to.file as usize];
                target.path == path
                    && edge.to.symbol.is_some_and(|s| {
                        let symbol = &target.symbols[s as usize];
                        symbol.start_line <= line && line <= symbol.start_line + 3
                    })
            });
            let basis = format!("{:?} {:?}", guess[0].status, guess[0].basis);
            let entry = score.entry(basis.clone()).or_default();
            if hit {
                entry.0 += 1;
                continue;
            }
            entry.1 += 1;
            let count = shown.entry(basis.clone()).or_default();
            *count += 1;
            if *count <= 12 {
                let to = guess[0].to;
                println!(
                    "WRONG {basis} {}:{} {} {:?} -> {} {:?} truth {path}:{line} {kind}",
                    file.path,
                    call.line,
                    call.name,
                    call.callee,
                    graph.files[to.file as usize].path,
                    to.symbol
                        .map(|s| &graph.files[to.file as usize].symbols[s as usize].name),
                );
            }
        }
    }
    println!("{seen} calls matched of {} known", truth.len());
    println!("(agree, wrong): {score:?}");
    println!("declared in the repository without edge: {missed:?}");
}

fn summarize(graph: &Graph) -> String {
    let mut files = 0u64;
    let mut symbols = 0u64;
    let mut calls = 0u64;
    let mut resolved = 0u64;
    let mut ambiguous = 0u64;
    let mut external = 0u64;
    for row in &graph.stats {
        files += row.files.get();
        symbols += row.symbols.get();
        calls += row.calls.get();
        resolved += row.resolved.get();
        ambiguous += row.ambiguous.get();
        external += row.external.get();
    }
    let pct = |n: u64| {
        if calls == 0 {
            0.0
        } else {
            n as f64 * 100.0 / calls as f64
        }
    };
    format!(
        "files={files} symbols={symbols} calls={calls} resolved={resolved} ({:.1}%) ambiguous={ambiguous} ({:.1}%) external={external} ({:.1}%) edges={}",
        pct(resolved),
        pct(ambiguous),
        pct(external),
        graph.edges.len()
    )
}

#[test]
#[ignore = "needs CODEGRAPH_REPO"]
fn project_repo_metrics_before_after() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let t = Instant::now();
    let (files, manifests) = load(Path::new(&root));
    let extract = t.elapsed();
    let partial = files.iter().filter(|f| f.partial).count();
    let t = Instant::now();
    let before = build_project(files.clone(), &[], None);
    let before_time = t.elapsed();
    let t = Instant::now();
    let after = build_project(files, &manifests, None);
    let after_time = t.elapsed();
    println!(
        "repo={root} manifests={} extract={:?} partial={partial}",
        manifests.len(),
        extract
    );
    println!("before ({:?}): {}", before_time, summarize(&before));
    println!("after  ({:?}): {}", after_time, summarize(&after));
    for row in &after.stats {
        println!("after   {row:?}");
    }
}

fn fnv1a(seed: u64, parts: &[&str]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64 ^ seed;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[test]
#[ignore = "needs CODEGRAPH_REPO, CODEGRAPH_SAMPLE_LANG"]
fn project_sample_resolved_edges() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let language = match std::env::var("CODEGRAPH_SAMPLE_LANG")
        .unwrap_or_default()
        .as_str()
    {
        "python" => GraphLanguage::Python,
        _ => GraphLanguage::Rust,
    };
    let seed: u64 = std::env::var("CODEGRAPH_SAMPLE_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);
    let count: usize = std::env::var("CODEGRAPH_SAMPLE_COUNT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let (files, manifests) = load(Path::new(&root));
    let graph = build_project(files, &manifests, None);
    let mut rows: Vec<(String, String, String, String, String, String, String)> = Vec::new();
    for edge in &graph.edges {
        if edge.kind != windagent_protocol::v3::GraphEdgeKind::Call
            || edge.status != GraphEdgeStatus::Resolved
        {
            continue;
        }
        let Some(call_index) = edge.call else {
            continue;
        };
        let from_file = &graph.files[edge.from.file as usize];
        let to_file = &graph.files[edge.to.file as usize];
        if from_file.language != language
            || to_file.language != language
            || edge.from.file == edge.to.file
        {
            continue;
        }
        let call = &from_file.calls[call_index as usize];
        let from_id = graph.node_ids.get(&edge.from).cloned().unwrap_or_default();
        let to_id = graph.node_ids.get(&edge.to).cloned().unwrap_or_default();
        let to_line = edge
            .to
            .symbol
            .map(|si| to_file.symbols[si as usize].start_line)
            .unwrap_or(0);
        rows.push((
            from_id,
            format!("{}:{}", from_file.path, call.line),
            call.snippet.clone(),
            to_id,
            format!("{}:{}", to_file.path, to_line),
            format!("{:?}", edge.basis),
            format!("{}:{}", from_file.path, call.line),
        ));
    }
    rows.sort();
    rows.sort_by_key(|row| fnv1a(seed, &[&row.0, &row.3, &row.5]));
    rows.truncate(count);
    let mut out =
        String::from("caller_id\tcall_site\tcall_snippet\tcallee_id\tcallee_def\tbasis\n");
    for row in &rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            row.0, row.1, row.2, row.3, row.4, row.5
        ));
    }
    if let Ok(path) = std::env::var("CODEGRAPH_SAMPLE_OUT") {
        std::fs::write(path, &out).expect("write sample");
    }
    print!("{out}");
}

#[test]
#[ignore = "needs CODEGRAPH_REPO"]
fn project_boundary_changes() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let (files, manifests) = load(Path::new(&root));
    let graph = build_project(files, &manifests, None);
    let has = |path: &str, seg: &str| path.split('/').any(|s| s == seg);
    fn root_of(path: &str) -> &str {
        path.split_once('/').map(|(r, _)| r).unwrap_or("")
    }
    let mut changes = Vec::new();
    for (fi, file) in graph.files.iter().enumerate() {
        let path = file.path.as_str();
        let name = path.rsplit('/').next().unwrap_or(path);
        let old = if (has(path, "tests") && name != "tests") || name.contains(".test.") {
            GraphBoundary::Test
        } else if path.starts_with("apps/desktop/src/ipc")
            || has(path, "src-tauri")
            || path.starts_with("crates/protocol")
            || path.starts_with("crates/runtime-host/src/rpc")
        {
            GraphBoundary::Ipc
        } else if has(path, "generated") && name != "generated" {
            GraphBoundary::Shared
        } else if path.starts_with("apps/desktop/src") {
            GraphBoundary::Ui
        } else if matches!(root_of(path), "tools" | "scripts" | "spikes") {
            GraphBoundary::Tooling
        } else if matches!(
            file.language,
            GraphLanguage::Typescript | GraphLanguage::Tsx
        ) {
            if path.ends_with(".tsx") {
                GraphBoundary::Ui
            } else {
                GraphBoundary::Backend
            }
        } else {
            GraphBoundary::Backend
        };
        let new = graph.boundaries[fi];
        if old != new {
            changes.push(format!("{path}\t{old:?} -> {new:?}"));
        }
    }
    println!("boundary changes: {}", changes.len());
    for change in &changes {
        println!("{change}");
    }
}
