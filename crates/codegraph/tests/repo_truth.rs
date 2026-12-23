//! Measures the graph on a real checkout. Ignored: needs `CODEGRAPH_REPO`
//! and, for the comparison, `CODEGRAPH_SCIP` exported from the same content.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use windagent_codegraph::{
    extract::{extract, language_of},
    facts::{Callee, FileFacts, Receiver},
    graph::Graph,
    resolve::build,
    semantic::decode_scip,
};
use windagent_protocol::v3::{GraphEdgeStatus, GraphLanguage};

fn load(root: &Path) -> Vec<Arc<FileFacts>> {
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
    std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(paths.len().div_ceil(8))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|path| {
                            let language = language_of(path)?;
                            let text = std::fs::read_to_string(root.join(path)).ok()?;
                            Some(Arc::new(extract(path, language, &text)))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("extract"))
            .collect()
    })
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
fn syntax_edges_agree_with_the_type_checker() {
    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let started = Instant::now();
    let files = load(Path::new(&root));
    println!("extract {} files {:?}", files.len(), started.elapsed());
    let started = Instant::now();
    let syntax = build(files.clone(), None);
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
    let proven = build(files, Some(&semantic));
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
fn web_edges_agree_with_the_typescript_checker() {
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
    let graph = build(load(Path::new(&root)), None);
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

/// "No caller is missing" must hold: every call the type checker saw, written
/// as `name(`, is one of the extracted calls. Also checks that the number of
/// arguments of a call fits the parameters of its proven target.
#[test]
#[ignore = "needs CODEGRAPH_REPO and CODEGRAPH_SCIP"]
fn every_typed_call_is_extracted_and_fits_its_target() {
    use windagent_codegraph::graph::CallCheck;

    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let files = load(Path::new(&root));
    let hashes: BTreeMap<_, _> = files
        .iter()
        .map(|f| (f.path.clone(), f.content_hash.clone()))
        .collect();
    let bytes = std::fs::read(std::env::var("CODEGRAPH_SCIP").expect("scip")).expect("scip");
    let semantic = decode_scip(&bytes, |path| hashes.get(path).cloned()).expect("decode");
    let graph = build(files, Some(&semantic));

    let (mut seen, mut missing) = (0u32, 0u32);
    let mut settled = [0u32; 3];
    for (file, checks) in graph.files.iter().zip(&graph.checks) {
        if file.language != GraphLanguage::Rust {
            continue;
        }
        for check in checks {
            settled[match check {
                CallCheck::Typed => 0,
                CallCheck::Syntax => 1,
                CallCheck::Open => 2,
            }] += 1;
        }
        let Some(known) = semantic.files.get(&file.path) else {
            continue;
        };
        let text = std::fs::read_to_string(Path::new(&root).join(&file.path)).expect("source");
        let lines: Vec<&str> = text.lines().collect();
        let calls: std::collections::BTreeSet<_> =
            file.calls.iter().map(|c| (c.line, c.column)).collect();
        for (&(line, column), target) in &known.targets {
            let Some(target) = target else { continue };
            let rest = &lines[line as usize - 1][column as usize - 1..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let after = rest[name.len()..].trim_start();
            let lower = name.starts_with(|c: char| c.is_lowercase() || c == '_');
            if !lower || !(after.starts_with('(') || after.starts_with("::<")) {
                continue;
            }
            seen += 1;
            if !calls.contains(&(line, column)) {
                missing += 1;
                if missing <= 25 {
                    println!(
                        "NOT EXTRACTED {}:{line} {} -> {}",
                        file.path,
                        lines[line as usize - 1].trim(),
                        target.path
                    );
                }
            }
        }
    }
    println!("typed calls {seen}, not extracted {missing}");
    println!(
        "Rust calls: typed {}, syntax {}, open {}",
        settled[0], settled[1], settled[2]
    );

    let (mut fits, mut differs) = (0u32, 0u32);
    for edge in &graph.edges {
        let (Some(call), Some(si)) = (edge.call, edge.to.symbol) else {
            continue;
        };
        let (from, to) = (
            &graph.files[edge.from.file as usize],
            &graph.files[edge.to.file as usize],
        );
        if from.language != GraphLanguage::Rust
            || edge.basis != windagent_protocol::v3::GraphEdgeBasis::Semantic
        {
            continue;
        }
        let (call, symbol) = (&from.calls[call as usize], &to.symbols[si as usize]);
        if !matches!(
            symbol.kind,
            windagent_protocol::v3::GraphSymbolKind::Function
                | windagent_protocol::v3::GraphSymbolKind::Method
        ) {
            continue;
        }
        let (given, wanted) = (call.args.len(), symbol.params.len());
        if given == wanted || (matches!(call.callee, Callee::Path(_)) && given == wanted + 1) {
            fits += 1;
        } else {
            differs += 1;
            if differs <= 15 {
                println!(
                    "ARITY {}:{} {} given {:?} wanted {:?}",
                    from.path, call.line, call.name, call.args, symbol.signature
                );
            }
        }
    }
    println!("arguments fit {fits}, differ {differs}");
}
