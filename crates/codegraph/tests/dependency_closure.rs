//! Name-only candidates are limited to crates/packages the caller depends on.

use std::sync::Arc;

use windagent_codegraph::extract::extract;
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::{Edge, Graph};
use windagent_codegraph::project::{is_manifest, read_manifest};
use windagent_codegraph::resolve::build_project;
use windagent_protocol::v3::{GraphEdgeBasis, GraphEdgeStatus, GraphLanguage, GraphLanguageStats};

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;

fn line_of(src: &str, needle: &str) -> u32 {
    src.lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("missing line {needle}")) as u32
        + 1
}

fn build_repo(sources: &[(&str, GraphLanguage, &str)], manifests: &[(&str, &str)]) -> Graph {
    let files: Vec<Arc<FileFacts>> = sources
        .iter()
        .map(|(path, language, text)| Arc::new(extract(path, *language, text)))
        .collect();
    let manifest_facts: Vec<Arc<_>> = manifests
        .iter()
        .map(|(path, text)| {
            assert!(is_manifest(path), "{path}");
            Arc::new(read_manifest(path, text).unwrap_or_else(|| panic!("manifest {path}")))
        })
        .collect();
    build_project(files, &manifest_facts, None)
}

fn call_edges<'g>(
    graph: &'g Graph,
    path: &str,
    src: &str,
    needle: &str,
    name: &str,
) -> Vec<&'g Edge> {
    let file = graph
        .files
        .iter()
        .position(|file| file.path == path)
        .unwrap_or_else(|| panic!("missing file {path}"));
    let line = line_of(src, needle);
    let call = graph.files[file]
        .calls
        .iter()
        .position(|call| call.line == line && call.name == name)
        .unwrap_or_else(|| panic!("missing call {name} at {path}:{line}"));
    graph
        .edges
        .iter()
        .filter(|edge| edge.from.file == file as u32 && edge.call == Some(call as u32))
        .collect()
}

fn target_paths<'a>(graph: &'a Graph, edges: &[&Edge]) -> Vec<&'a str> {
    let mut paths: Vec<&str> = edges
        .iter()
        .map(|edge| graph.files[edge.to.file as usize].path.as_str())
        .collect();
    paths.sort();
    paths
}

fn stats(graph: &Graph, language: GraphLanguage) -> &GraphLanguageStats {
    graph
        .stats
        .iter()
        .find(|row| row.language == language)
        .unwrap_or_else(|| panic!("missing stats for {language:?}"))
}

fn name_only(call: &str) -> String {
    format!(
        r#"
pub fn caller() {{
    {call}();
}}
"#
    )
}

#[test]
fn rust_caller_direct_dependencies_dev_and_build_are_allowed() {
    let caller = name_only("runtime_fn") + "\npub fn more() { dev_fn(); build_fn(); }\n";
    let runtime = "pub fn runtime_fn() {}\n";
    let dev = "pub fn dev_fn() {}\n";
    let build = "pub fn build_fn() {}\n";
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, &caller),
            ("crates/runtime/src/lib.rs", RUST, runtime),
            ("crates/dev/src/lib.rs", RUST, dev),
            ("crates/build/src/lib.rs", RUST, build),
        ],
        &[
            (
                "crates/a/Cargo.toml",
                r#"[package]
name = "a"
[dependencies]
runtime = { path = "../runtime" }
[dev-dependencies]
dev = { path = "../dev" }
[build-dependencies]
build = { path = "../build" }
"#,
            ),
            (
                "crates/runtime/Cargo.toml",
                "[package]\nname = \"runtime\"\n",
            ),
            ("crates/dev/Cargo.toml", "[package]\nname = \"dev\"\n"),
            ("crates/build/Cargo.toml", "[package]\nname = \"build\"\n"),
        ],
    );
    for (needle, name, target) in [
        ("runtime_fn();", "runtime_fn", "crates/runtime/src/lib.rs"),
        ("dev_fn();", "dev_fn", "crates/dev/src/lib.rs"),
        ("build_fn();", "build_fn", "crates/build/src/lib.rs"),
    ] {
        let edges = call_edges(&graph, "crates/a/src/lib.rs", &caller, needle, name);
        assert_eq!(target_paths(&graph, &edges), [target], "{needle}");
        assert!(edges.iter().all(|edge| {
            edge.status == GraphEdgeStatus::Ambiguous && edge.basis == GraphEdgeBasis::NameOnly
        }));
    }
}

#[test]
fn rust_transitive_closure_follows_only_normal_dependencies() {
    let caller = r#"
pub fn caller() {
    in_b();
    in_c();
    in_d();
    in_e();
    in_f();
    in_g();
}
"#;
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, caller),
            ("crates/b/src/lib.rs", RUST, "pub fn in_b() {}\n"),
            ("crates/c/src/lib.rs", RUST, "pub fn in_c() {}\n"),
            ("crates/d/src/lib.rs", RUST, "pub fn in_d() {}\n"),
            ("crates/e/src/lib.rs", RUST, "pub fn in_e() {}\n"),
            ("crates/f/src/lib.rs", RUST, "pub fn in_f() {}\n"),
            ("crates/g/src/lib.rs", RUST, "pub fn in_g() {}\n"),
        ],
        &[
            (
                "crates/a/Cargo.toml",
                r#"[package]
name = "a"
[dependencies]
b = { path = "../b" }
"#,
            ),
            (
                "crates/b/Cargo.toml",
                r#"[package]
name = "b"
[dependencies]
c = { path = "../c" }
[dev-dependencies]
d = { path = "../d" }
[build-dependencies]
e = { path = "../e" }
"#,
            ),
            (
                "crates/c/Cargo.toml",
                r#"[package]
name = "c"
[dependencies]
f = { path = "../f" }
[dev-dependencies]
g = { path = "../g" }
"#,
            ),
            ("crates/d/Cargo.toml", "[package]\nname = \"d\"\n"),
            ("crates/e/Cargo.toml", "[package]\nname = \"e\"\n"),
            ("crates/f/Cargo.toml", "[package]\nname = \"f\"\n"),
            ("crates/g/Cargo.toml", "[package]\nname = \"g\"\n"),
        ],
    );
    for (needle, name, target) in [
        ("in_b();", "in_b", Some("crates/b/src/lib.rs")),
        ("in_c();", "in_c", Some("crates/c/src/lib.rs")),
        ("in_d();", "in_d", None),
        ("in_e();", "in_e", None),
        ("in_f();", "in_f", Some("crates/f/src/lib.rs")),
        ("in_g();", "in_g", None),
    ] {
        let edges = call_edges(&graph, "crates/a/src/lib.rs", caller, needle, name);
        assert_eq!(
            target_paths(&graph, &edges),
            target.into_iter().collect::<Vec<_>>(),
            "{needle}"
        );
    }
}

#[test]
fn rust_removed_candidates_make_the_call_external_not_resolved() {
    let caller = name_only("orphan_fn");
    let orphan = "pub fn orphan_fn() {}\n";
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, &caller),
            ("crates/b/src/lib.rs", RUST, orphan),
        ],
        &[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
        ],
    );
    let edges = call_edges(
        &graph,
        "crates/a/src/lib.rs",
        &caller,
        "orphan_fn();",
        "orphan_fn",
    );
    assert!(
        edges.is_empty(),
        "filtered call must draw no edge: {edges:?}"
    );
    assert_eq!(stats(&graph, RUST).external.get(), 1);
    assert_eq!(stats(&graph, RUST).resolved.get(), 0);
}

#[test]
fn rust_one_remaining_name_candidate_stays_ambiguous() {
    let caller = name_only("only_name");
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, &caller),
            ("crates/b/src/lib.rs", RUST, "pub fn only_name() {}\n"),
            ("crates/c/src/lib.rs", RUST, "pub fn only_name() {}\n"),
        ],
        &[
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\n[dependencies]\nb = { path = \"../b\" }\n",
            ),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
            ("crates/c/Cargo.toml", "[package]\nname = \"c\"\n"),
        ],
    );
    let edges = call_edges(
        &graph,
        "crates/a/src/lib.rs",
        &caller,
        "only_name();",
        "only_name",
    );
    assert_eq!(target_paths(&graph, &edges), ["crates/b/src/lib.rs"]);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].status, GraphEdgeStatus::Ambiguous);
    assert_eq!(edges[0].basis, GraphEdgeBasis::NameOnly);
}

#[test]
fn rust_unknown_caller_or_target_crate_keeps_name_candidates() {
    let no_manifest_caller = name_only("in_manifest_crate");
    let in_manifest = "pub fn in_manifest_crate() {}\n";
    let in_orphan = "pub fn orphan_target() {}\n";
    let caller = name_only("orphan_target");
    let graph = build_repo(
        &[
            ("loose/caller.rs", RUST, &no_manifest_caller),
            ("crates/b/src/lib.rs", RUST, in_manifest),
            ("misc/orphan.rs", RUST, in_orphan),
            ("crates/a/src/lib.rs", RUST, &caller),
        ],
        &[
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ],
    );
    let no_caller = call_edges(
        &graph,
        "loose/caller.rs",
        &no_manifest_caller,
        "in_manifest_crate();",
        "in_manifest_crate",
    );
    assert_eq!(
        target_paths(&graph, &no_caller),
        ["crates/b/src/lib.rs"],
        "unknown caller crate keeps the candidate"
    );
    let no_target = call_edges(
        &graph,
        "crates/a/src/lib.rs",
        &caller,
        "orphan_target();",
        "orphan_target",
    );
    assert_eq!(
        target_paths(&graph, &no_target),
        ["misc/orphan.rs"],
        "unknown target crate keeps the candidate"
    );
}

#[test]
fn dynamic_trait_calls_still_reach_impls_in_unrelated_crates() {
    let caller = r#"
pub fn run(value: &dyn Greeter) {
    value.greet();
}
"#;
    let unrelated = r#"
pub trait Greeter {
    fn greet(&self);
}
pub struct English;
impl Greeter for English {
    fn greet(&self) {}
}
pub struct Jumper;
impl Jumper {
    pub fn jump(&self) {}
}
"#;
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, caller),
            ("crates/c/src/lib.rs", RUST, unrelated),
        ],
        &[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/c/Cargo.toml", "[package]\nname = \"c\"\n"),
        ],
    );
    let edges = call_edges(
        &graph,
        "crates/a/src/lib.rs",
        caller,
        "value.greet();",
        "greet",
    );
    assert!(
        !edges.is_empty(),
        "trait method candidate in unrelated crate must stay"
    );
    assert!(
        edges
            .iter()
            .all(|edge| edge.to.file == 1 && edge.status == GraphEdgeStatus::Ambiguous),
        "{edges:?}"
    );
    assert!(
        !graph.implementations.is_empty(),
        "trait links are untouched"
    );

    let inherent_caller = r#"
pub fn run(worker: &Worker) {
    worker.jump();
}
"#;
    let inherent = "pub struct Worker;\nimpl Worker { pub fn jump(&self) {} }\n";
    let inherent_graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, inherent_caller),
            ("crates/c/src/lib.rs", RUST, inherent),
        ],
        &[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/c/Cargo.toml", "[package]\nname = \"c\"\n"),
        ],
    );
    let inherent_edges = call_edges(
        &inherent_graph,
        "crates/a/src/lib.rs",
        inherent_caller,
        "worker.jump();",
        "jump",
    );
    assert!(
        inherent_edges.is_empty(),
        "inherent method in unrelated crate is not a trait exemption: {inherent_edges:?}"
    );
}

#[test]
fn package_dependencies_keep_only_local_dependent_packages() {
    let caller = "export function run() {\n    shared();\n}\n";
    let lib = "export function shared() {}\n";
    let graph = build_repo(
        &[
            ("app/src/main.ts", TS, caller),
            ("packages/lib/src/index.ts", TS, lib),
            ("packages/other/src/index.ts", TS, lib),
        ],
        &[
            (
                "app/package.json",
                r#"{"name":"app","dependencies":{"@org/lib":"1.0.0"}}"#,
            ),
            (
                "packages/lib/package.json",
                r#"{"name":"@org/lib","main":"src/index.ts"}"#,
            ),
            (
                "packages/other/package.json",
                r#"{"name":"@org/other","main":"src/index.ts"}"#,
            ),
        ],
    );
    let edges = call_edges(&graph, "app/src/main.ts", caller, "shared();", "shared");
    assert_eq!(target_paths(&graph, &edges), ["packages/lib/src/index.ts"]);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].status, GraphEdgeStatus::Ambiguous);
    assert_eq!(edges[0].basis, GraphEdgeBasis::NameOnly);
}

#[test]
fn package_unknown_caller_package_keeps_name_candidates() {
    let caller = "export function run() {\n    shared();\n}\n";
    let lib = "export function shared() {}\n";
    let graph = build_repo(
        &[
            ("loose/main.ts", TS, caller),
            ("packages/lib/src/index.ts", TS, lib),
        ],
        &[(
            "packages/lib/package.json",
            r#"{"name":"@org/lib","main":"src/index.ts"}"#,
        )],
    );
    let edges = call_edges(&graph, "loose/main.ts", caller, "shared();", "shared");
    assert_eq!(target_paths(&graph, &edges), ["packages/lib/src/index.ts"]);
}

#[test]
fn a_nameless_package_json_is_not_a_package_of_its_own() {
    let caller = "export function run() {\n    shared();\n}\n";
    let lib = "export function shared() {}\n";
    let graph = build_repo(
        &[
            ("app/src/esm/main.ts", TS, caller),
            ("app/src/util.ts", TS, lib),
            ("packages/other/src/index.ts", TS, lib),
        ],
        &[
            ("app/package.json", r#"{"name":"app"}"#),
            (
                "app/src/esm/package.json",
                r#"{"type":"module","main":"main.ts"}"#,
            ),
            ("packages/other/package.json", r#"{"name":"other"}"#),
        ],
    );
    let edges = call_edges(&graph, "app/src/esm/main.ts", caller, "shared();", "shared");
    assert_eq!(target_paths(&graph, &edges), ["app/src/util.ts"]);
}

/// `CODEGRAPH_REPO=<repo> CODEGRAPH_DUMP=<out.tsv> cargo test -p windagent-codegraph
/// --test dependency_closure closure_measurement_dump -- --ignored --nocapture`
#[test]
#[ignore = "needs CODEGRAPH_REPO"]
fn closure_measurement_dump() {
    use std::time::Instant;

    use windagent_codegraph::extract::language_of;
    use windagent_codegraph::project::ManifestFacts;

    let root = std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO");
    let root = std::path::Path::new(&root);
    let output = std::process::Command::new("git")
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
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    let started = Instant::now();
    let paths: Vec<&str> = listed.split('\0').filter(|path| !path.is_empty()).collect();
    let (mut files, mut manifests): (Vec<Arc<FileFacts>>, Vec<Arc<ManifestFacts>>) =
        std::thread::scope(|scope| {
            let workers: Vec<_> = paths
                .chunks(paths.len().div_ceil(8).max(1))
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut files = Vec::new();
                        let mut manifests = Vec::new();
                        for path in chunk {
                            let Some(text) = std::fs::read_to_string(root.join(path)).ok() else {
                                continue;
                            };
                            if let Some(language) = language_of(path) {
                                files.push(Arc::new(extract(path, language, &text)));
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
                let (f, m) = worker.join().expect("load");
                files.extend(f);
                manifests.extend(m);
            }
            (files, manifests)
        });
    files.sort_by(|a, b| a.path.cmp(&b.path));
    manifests.sort_by(|a, b| a.path.cmp(&b.path));
    let extract_time = started.elapsed();
    let started = Instant::now();
    let graph = build_project(files, &manifests, None);
    let build_time = started.elapsed();
    let summary = |status: GraphEdgeStatus| {
        graph
            .edges
            .iter()
            .filter(|edge| edge.status == status)
            .count()
    };
    println!(
        "repo={} files={} manifests={} extract={:?} build={:?} edges={} resolved={} ambiguous={}",
        root.display(),
        graph.files.len(),
        manifests.len(),
        extract_time,
        build_time,
        graph.edges.len(),
        summary(GraphEdgeStatus::Resolved),
        summary(GraphEdgeStatus::Ambiguous),
    );
    let Some(path) = std::env::var_os("CODEGRAPH_DUMP") else {
        return;
    };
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
    let mut out = String::from("from\tto\tkind\tstatus\tbasis\tline\tcall\tfrom_file\tto_file\n");
    for edge in &graph.edges {
        let from_file = &graph.files[edge.from.file as usize];
        let to_file = &graph.files[edge.to.file as usize];
        let call = edge
            .call
            .and_then(|ci| from_file.calls.get(ci as usize))
            .map(|call| format!("{}:{}", call.name, call.line))
            .unwrap_or_default();
        out.push_str(&format!(
            "{}\t{}\t{:?}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\n",
            name(edge.from),
            name(edge.to),
            edge.kind,
            edge.status,
            edge.basis,
            edge.line,
            call,
            from_file.path,
            to_file.path
        ));
    }
    std::fs::write(path, out).expect("write dump");
}

/// `CODEGRAPH_SCIP=<index.scip> CODEGRAPH_BEFORE=<dump> CODEGRAPH_AFTER=<dump>
/// cargo test -p windagent-codegraph --test dependency_closure closure_lost_edges_against_scip -- --ignored --nocapture`
#[test]
#[ignore = "needs CODEGRAPH_SCIP, CODEGRAPH_BEFORE, CODEGRAPH_AFTER"]
fn closure_lost_edges_against_scip() {
    use std::collections::{BTreeMap, HashMap};

    use windagent_codegraph::semantic::decode_scip;

    let scip =
        std::fs::read(std::env::var("CODEGRAPH_SCIP").expect("CODEGRAPH_SCIP")).expect("read scip");
    let semantic = decode_scip(&scip, |_| Some(String::new())).expect("decode scip");
    let before = std::fs::read_to_string(std::env::var("CODEGRAPH_BEFORE").expect("BEFORE"))
        .expect("before");
    let after =
        std::fs::read_to_string(std::env::var("CODEGRAPH_AFTER").expect("AFTER")).expect("after");
    let lines = |text: &str| -> BTreeMap<String, usize> {
        text.lines().fold(BTreeMap::new(), |mut map, line| {
            *map.entry(line.to_string()).or_default() += 1;
            map
        })
    };
    let (b, a) = (lines(&before), lines(&after));
    let mut removed = Vec::new();
    for (line, count) in &b {
        let extra = count.saturating_sub(*a.get(line).unwrap_or(&0));
        for _ in 0..extra {
            removed.push(line.clone());
        }
    }
    let mut added = 0usize;
    for (line, count) in &a {
        added += count.saturating_sub(*b.get(line).unwrap_or(&0));
    }
    let mut truth_by_call: HashMap<(String, u32), Vec<(String, u32)>> = HashMap::new();
    for (path, file) in &semantic.files {
        for ((line, _col), target) in &file.targets {
            if let Some(target) = target {
                truth_by_call
                    .entry((path.clone(), *line))
                    .or_default()
                    .push((target.path.clone(), target.line));
            }
        }
    }
    let (mut resolved_lost, mut truth_lost) = (0usize, Vec::new());
    for line in &removed {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 6 {
            continue;
        }
        let [from, to, _kind, status, basis, call_line] = fields[..6] else {
            continue;
        };
        let from_file = from.split('#').next().unwrap_or(from).to_string();
        let to_file = to.split('#').next().unwrap_or(to).to_string();
        let to_line = to
            .rsplit_once('@')
            .and_then(|(_, line)| line.parse::<u32>().ok())
            .unwrap_or(0);
        if status == "Resolved" {
            resolved_lost += 1;
        }
        let line_no: u32 = call_line.parse().unwrap_or(0);
        if truth_by_call
            .get(&(from_file.clone(), line_no))
            .is_some_and(|truths| truths.iter().any(|(p, l)| *p == to_file && *l == to_line))
        {
            truth_lost.push(format!(
                "LOST_TRUTH {basis} {from_file}:{line_no} -> {to_file}#@{to_line}"
            ));
        }
    }
    println!(
        "removed={} added={} resolved_removed={} truth_lost={}",
        removed.len(),
        added,
        resolved_lost,
        truth_lost.len()
    );
    for line in truth_lost.iter().take(40) {
        println!("{line}");
    }
}

#[test]
fn cargo_manifest_separates_normal_from_dev_and_build_dependencies() {
    use windagent_codegraph::project::Manifest;

    let facts = read_manifest(
        "crates/a/Cargo.toml",
        r#"
[package]
name = "a"
[dependencies]
normal = "1"
renamed = { package = "real", path = "../real" }
[dev-dependencies]
dev = "1"
[build-dependencies]
build = "1"
[target.'cfg(windows)'.dependencies]
win = "1"
"#,
    )
    .expect("manifest");
    let Manifest::Cargo(cargo) = facts.kind else {
        panic!("cargo manifest");
    };
    let names = |list: &[windagent_codegraph::project::CargoDependency]| {
        list.iter().map(|dep| dep.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        names(&cargo.dependencies),
        ["build", "dev", "normal", "renamed", "win"]
    );
    assert_eq!(
        names(&cargo.normal_dependencies),
        ["normal", "renamed", "win"]
    );
}

#[test]
fn rpc_edges_do_not_use_the_dependency_filter() {
    use windagent_protocol::v3::GraphEdgeKind;

    let host = r#"
pub const PING: &str = "demo/ping";

pub fn register(router: &mut Router) {
    router.register(PING, "demo", |ctx, params| Box::pin(ping(ctx, params)));
}

async fn ping(_ctx: Ctx, _params: Value) {}
"#;
    let ui = "export function call(host: Host) {\n    return host.call(\"demo/ping\", {});\n}\n";
    let graph = build_repo(
        &[
            ("crates/host/src/lib.rs", RUST, host),
            ("apps/ui/src/main.ts", TS, ui),
        ],
        &[
            ("crates/host/Cargo.toml", "[package]\nname = \"host\"\n"),
            ("apps/ui/package.json", r#"{"name":"ui"}"#),
        ],
    );
    let edge = graph.edges.iter().find(|edge| {
        edge.kind == GraphEdgeKind::Rpc
            && edge.status == GraphEdgeStatus::Resolved
            && graph.files[edge.from.file as usize].path == "apps/ui/src/main.ts"
            && graph.files[edge.to.file as usize].path == "crates/host/src/lib.rs"
            && edge.to.symbol.is_some_and(|symbol| {
                graph.files[edge.to.file as usize].symbols[symbol as usize].name == "ping"
            })
    });
    assert!(edge.is_some(), "RPC edge must remain: {:?}", graph.edges);
}
