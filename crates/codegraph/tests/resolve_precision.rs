//! Source-level resolution rules built through `extract` + `build`.

use std::sync::Arc;

use windagent_codegraph::extract::extract;
use windagent_codegraph::facts::{Callee, FileFacts, Receiver};
use windagent_codegraph::graph::{Edge, Graph};
use windagent_codegraph::project::{ManifestFacts, read_manifest};
use windagent_codegraph::resolve::{build, build_project};
use windagent_protocol::v3::{GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage};

fn build_sources(sources: &[(&str, GraphLanguage, &str)]) -> Graph {
    build_sources_with_manifests(sources, &[])
}

fn build_sources_with_manifests(
    sources: &[(&str, GraphLanguage, &str)],
    manifests: &[(&str, &str)],
) -> Graph {
    let files: Vec<Arc<FileFacts>> = sources
        .iter()
        .map(|(path, language, text)| Arc::new(extract(path, *language, text)))
        .collect();
    let manifests: Vec<Arc<ManifestFacts>> = manifests
        .iter()
        .map(|(path, text)| Arc::new(read_manifest(path, text).expect("manifest parses")))
        .collect();
    build_project(files, &manifests, None)
}

fn file_idx(graph: &Graph, path: &str) -> usize {
    graph
        .files
        .iter()
        .position(|f| f.path == path)
        .unwrap_or_else(|| panic!("missing file {path}"))
}

fn line_of(src: &str, needle: &str) -> u32 {
    src.lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("missing line {needle}")) as u32
        + 1
}

fn call_edges<'g>(graph: &'g Graph, path: &str, line: u32, name: &str) -> Vec<&'g Edge> {
    let fi = file_idx(graph, path);
    let file = &graph.files[fi];
    let ci = file
        .calls
        .iter()
        .position(|c| c.line == line && c.name == name)
        .unwrap_or_else(|| panic!("no call {name} at {path}:{line}"));
    graph
        .edges
        .iter()
        .filter(|e| e.from.file == fi as u32 && e.call == Some(ci as u32))
        .collect()
}

fn resolved_targets(graph: &Graph, edges: &[&Edge]) -> Vec<(String, String, GraphEdgeBasis)> {
    edges
        .iter()
        .filter(|e| e.status == GraphEdgeStatus::Resolved)
        .map(|e| {
            let file = &graph.files[e.to.file as usize];
            let name =
                e.to.symbol
                    .map(|s| file.symbols[s as usize].name.clone())
                    .unwrap_or_default();
            (file.path.clone(), name, e.basis)
        })
        .collect()
}

fn assert_resolved(
    graph: &Graph,
    path: &str,
    src: &str,
    needle: &str,
    name: &str,
    target_path: &str,
    target_name: &str,
) -> GraphEdgeBasis {
    let line = line_of(src, needle);
    let edges = call_edges(graph, path, line, name);
    let targets = resolved_targets(graph, &edges);
    let found = targets
        .iter()
        .find(|(p, n, _)| p == target_path && n == target_name)
        .unwrap_or_else(|| {
            panic!(
                "{path}:{line} {name} resolved to {targets:?}, wanted {target_path}#{target_name}"
            )
        });
    found.2
}

fn assert_no_resolved(graph: &Graph, path: &str, src: &str, needle: &str, name: &str) {
    let line = line_of(src, needle);
    let edges = call_edges(graph, path, line, name);
    let targets = resolved_targets(graph, &edges);
    assert!(
        targets.is_empty(),
        "{path}:{line} {name} should not resolve, got {targets:?}"
    );
}

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;
const TSX: GraphLanguage = GraphLanguage::Tsx;
const JS: GraphLanguage = GraphLanguage::Javascript;
const PY: GraphLanguage = GraphLanguage::Python;

#[test]
fn external_type_import_is_external_and_workspace_type_import_resolves() {
    let main_ext =
        "\nuse tokio_util::sync::CancellationToken;\nfn f(c: CancellationToken) { c.cancel(); }\n";
    let win32 =
        "pub struct CancellationToken;\nimpl CancellationToken { pub fn cancel(&self) {} }\n";
    let external = build_sources(&[
        ("crates/a/src/main.rs", RUST, main_ext),
        ("crates/a/src/win32.rs", RUST, win32),
    ]);
    assert_no_resolved(
        &external,
        "crates/a/src/main.rs",
        main_ext,
        "c.cancel()",
        "cancel",
    );
    assert!(external.edges.iter().all(|e| e.kind != GraphEdgeKind::Call));
    let rust = external.stats.iter().find(|s| s.language == RUST).unwrap();
    assert_eq!(rust.external.get(), 1);

    let lib_ws =
        "\nuse crate::win32::CancellationToken;\nfn f(c: CancellationToken) { c.cancel(); }\n";
    let workspace = build_sources(&[
        ("crates/a/src/lib.rs", RUST, lib_ws),
        ("crates/a/src/win32.rs", RUST, win32),
    ]);
    let basis = assert_resolved(
        &workspace,
        "crates/a/src/lib.rs",
        lib_ws,
        "c.cancel()",
        "cancel",
        "crates/a/src/win32.rs",
        "cancel",
    );
    assert_eq!(basis, GraphEdgeBasis::TypeHint);
}

#[test]
fn enum_variant_constructor_path_is_external() {
    let events = "pub struct Item { pub id: u32 }\npub enum Ev { Item(Item), Other }\n";
    let main_src =
        "\nuse crate::events::{Ev, Item};\nfn f() {\n    let _ = Ev::Item(Item { id: 1 });\n}\n";
    let graph = build_sources(&[
        ("crates/store/src/events.rs", RUST, events),
        ("crates/store/src/main.rs", RUST, main_src),
    ]);
    let edges = call_edges(
        &graph,
        "crates/store/src/main.rs",
        line_of(main_src, "Ev::Item"),
        "Item",
    );
    assert!(resolved_targets(&graph, &edges).is_empty());
    let rust = graph.stats.iter().find(|s| s.language == RUST).unwrap();
    assert_eq!(rust.external.get(), 1);
}

#[test]
fn integration_test_crate_root_resolves_mod_common() {
    let common = r#"
pub fn fixture() -> u32 { 1 }
pub fn collect(v: u32) -> u32 { v }
pub struct CommonType;
impl CommonType {
    pub fn new() -> Self { CommonType }
    pub fn run(&self) {}
}
"#;
    let demo = r#"
mod common;
use common::*;
use common::CommonType;
#[test]
fn t() {
    fixture();
    common::collect(1);
    let c: CommonType = CommonType::new();
    c.run();
}
"#;
    let graph = build_sources(&[
        ("crates/a/tests/common/mod.rs", RUST, common),
        ("crates/a/tests/demo.rs", RUST, demo),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/tests/demo.rs",
            demo,
            "fixture();",
            "fixture",
            "crates/a/tests/common/mod.rs",
            "fixture"
        ),
        GraphEdgeBasis::Import
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/tests/demo.rs",
            demo,
            "common::collect(1)",
            "collect",
            "crates/a/tests/common/mod.rs",
            "collect"
        ),
        GraphEdgeBasis::Path
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/tests/demo.rs",
            demo,
            "c.run();",
            "run",
            "crates/a/tests/common/mod.rs",
            "run"
        ),
        GraphEdgeBasis::TypeHint
    );
}

#[test]
fn bench_and_example_crate_roots_resolve_their_siblings() {
    let bench = "mod support;\nfn main() { support::work(); }\n";
    let support = "pub fn work() {}\n";
    let example = "mod helper;\nfn main() { helper::go(); }\n";
    let helper = "pub fn go() {}\n";
    let graph = build_sources(&[
        ("crates/b/benches/bench.rs", RUST, bench),
        ("crates/b/benches/support.rs", RUST, support),
        ("crates/b/examples/demo.rs", RUST, example),
        ("crates/b/examples/helper.rs", RUST, helper),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/b/benches/bench.rs",
            bench,
            "support::work()",
            "work",
            "crates/b/benches/support.rs",
            "work"
        ),
        GraphEdgeBasis::Path
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/b/examples/demo.rs",
            example,
            "helper::go()",
            "go",
            "crates/b/examples/helper.rs",
            "go"
        ),
        GraphEdgeBasis::Path
    );
}

#[test]
fn lib_reexports_work_relative_without_crate_prefix_and_through_glob() {
    let lib = "pub mod scheduler;\npub use scheduler::policy::GatewayConfig;\npub use scheduler::policy::*;\n";
    let sched = "pub mod policy;\n";
    let policy = r#"
pub struct GatewayConfig;
impl GatewayConfig {
    pub fn new() -> Self { GatewayConfig }
}
pub struct PolicyLimit;
impl PolicyLimit {
    pub fn default_limit() -> Self { PolicyLimit }
}
"#;
    let app = r#"
use windagent_gateway::{GatewayConfig, PolicyLimit};
fn f() {
    let _ = GatewayConfig::new();
    let _ = PolicyLimit::default_limit();
}
"#;
    let graph = build_sources_with_manifests(
        &[
            ("crates/gateway/src/lib.rs", RUST, lib),
            ("crates/gateway/src/scheduler/mod.rs", RUST, sched),
            ("crates/gateway/src/scheduler/policy.rs", RUST, policy),
            ("crates/app/src/main.rs", RUST, app),
        ],
        &[
            (
                "crates/gateway/Cargo.toml",
                "[package]\nname = \"windagent-gateway\"\n",
            ),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = \"app\"\n[dependencies]\nwindagent-gateway = { path = \"../gateway\" }\n",
            ),
        ],
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/app/src/main.rs",
            app,
            "GatewayConfig::new()",
            "new",
            "crates/gateway/src/scheduler/policy.rs",
            "new"
        ),
        GraphEdgeBasis::Path
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/app/src/main.rs",
            app,
            "PolicyLimit::default_limit()",
            "default_limit",
            "crates/gateway/src/scheduler/policy.rs",
            "default_limit"
        ),
        GraphEdgeBasis::Path
    );
}

#[test]
fn bound_local_types_come_from_resolved_calls_and_peel_result_option() {
    let src = r#"
struct Data;
impl Data {
    fn run(&self) {}
}
fn fetch() -> Result<Data, String> { Ok(Data) }
fn maybe() -> Option<Data> { Some(Data) }
fn make() -> Data { Data }
fn f() {
    let a = fetch()?;
    a.run();
    let b = maybe()?;
    b.run();
    let c = fetch().unwrap();
    c.run();
    let d = fetch().expect("x");
    d.run();
    let e = make();
    e.run();
    let g = fetch();
    g.run();
}
"#;
    let graph = build_sources(&[("crates/a/src/lib.rs", RUST, src)]);
    let path = "crates/a/src/lib.rs";
    for needle in ["a.run();", "b.run();", "c.run();", "d.run();", "e.run();"] {
        assert_eq!(
            assert_resolved(&graph, path, src, needle, "run", path, "run"),
            GraphEdgeBasis::TypeHint,
            "{needle}"
        );
    }
    assert_no_resolved(&graph, path, src, "g.run();", "run");
}

#[test]
fn arc_box_and_rc_new_bind_the_inner_type() {
    let src = r#"
struct Data;
impl Data {
    fn new() -> Self { Data }
    fn run(&self) {}
}
fn f() {
    let a = Arc::new(Data::new());
    let b = Box::new(Data::new());
    let c = Rc::new(Data::new());
    a.run();
    b.run();
    c.run();
}
"#;
    let graph = build_sources(&[("crates/a/src/lib.rs", RUST, src)]);
    for needle in ["a.run();", "b.run();", "c.run();"] {
        assert_eq!(
            assert_resolved(
                &graph,
                "crates/a/src/lib.rs",
                src,
                needle,
                "run",
                "crates/a/src/lib.rs",
                "run"
            ),
            GraphEdgeBasis::TypeHint
        );
    }
}

#[test]
fn state_with_lifetime_and_arc_peels_to_the_inner_type() {
    let src = r#"
struct RuntimeProbe;
impl RuntimeProbe {
    fn health(&self) {}
}
fn f(probe: State<'_, Arc<RuntimeProbe>>) {
    probe.health();
}
"#;
    let graph = build_sources(&[("crates/a/src/lib.rs", RUST, src)]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/lib.rs",
            src,
            "probe.health()",
            "health",
            "crates/a/src/lib.rs",
            "health"
        ),
        GraphEdgeBasis::TypeHint
    );
}

#[test]
fn use_super_glob_works_in_inline_modules_and_child_files() {
    let lib = r#"
pub fn build() -> u32 { 1 }
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t() {
        super::build();
        build();
    }
}
"#;
    let foo = "pub fn only_in_foo() -> u32 { 1 }\n";
    let child_tests =
        "use super::*;\n#[cfg(test)]\nmod t {\n    #[test]\n    fn t() { only_in_foo(); }\n}\n";
    let graph = build_sources(&[
        ("crates/a/src/lib.rs", RUST, lib),
        ("crates/a/src/foo.rs", RUST, foo),
        ("crates/a/src/foo/tests.rs", RUST, child_tests),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/lib.rs",
            lib,
            "super::build();",
            "build",
            "crates/a/src/lib.rs",
            "build"
        ),
        GraphEdgeBasis::Path
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/foo/tests.rs",
            child_tests,
            "only_in_foo();",
            "only_in_foo",
            "crates/a/src/foo.rs",
            "only_in_foo"
        ),
        GraphEdgeBasis::Import
    );
}

#[test]
fn stats_external_counts_only_proven_external_calls() {
    let src = r#"
use external_crate::remote;
mod known;
fn f() {
    known::here();
    missing_thing();
}
fn g() {
    remote();
}
"#;
    let known = "pub fn here() {}\n";
    let graph = build_sources(&[
        ("crates/a/src/lib.rs", RUST, src),
        ("crates/a/src/known.rs", RUST, known),
    ]);
    let rust = graph.stats.iter().find(|s| s.language == RUST).unwrap();
    assert_eq!(rust.resolved.get(), 1, "known::here");
    assert_eq!(rust.external.get(), 1, "imported external remote");
    assert_eq!(rust.ambiguous.get(), 1, "unknown missing_thing");
}

#[test]
fn name_only_candidates_stay_in_the_same_language_family() {
    let rust = "pub struct Research;\nimpl Research { pub fn navigate(&self) {} }\n";
    let web = "export function go(router) { router.navigate(\"/x\"); }\n";
    let graph = build_sources(&[
        ("crates/browser/src/research.rs", RUST, rust),
        ("apps/desktop/src/app.ts", TS, web),
    ]);
    assert_no_resolved(
        &graph,
        "apps/desktop/src/app.ts",
        web,
        "router.navigate",
        "navigate",
    );
    let ts = graph.stats.iter().find(|s| s.language == TS).unwrap();
    assert_eq!(ts.ambiguous.get(), 1);
    assert_eq!(ts.external.get(), 0);
}

#[test]
fn production_calls_ignore_test_symbols_and_test_files() {
    let rs_src = r#"
fn prod() { helper(); }
#[cfg(test)]
mod tests {
    fn helper() {}
    #[test]
    fn t() { helper(); }
}
"#;
    let rust = build_sources(&[("crates/a/src/lib.rs", RUST, rs_src)]);
    let prod_line = line_of(rs_src, "fn prod()");
    let prod_call_line = line_of(rs_src, "helper();");
    assert_eq!(prod_line, 2);
    assert_no_resolved(
        &rust,
        "crates/a/src/lib.rs",
        rs_src,
        "fn prod() { helper(); }",
        "helper",
    );
    let test_call_line = rs_src
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains("helper();"))
        .map(|(i, _)| i as u32 + 1)
        .nth(1)
        .unwrap();
    let edges = call_edges(&rust, "crates/a/src/lib.rs", test_call_line, "helper");
    assert!(!resolved_targets(&rust, &edges).is_empty());
    let _ = prod_call_line;

    let test_file = "export function testOnly() {}\n";
    let prod_ts =
        "\nimport { testOnly } from \"./a.test\";\nexport function run() { testOnly(); }\n";
    let web = build_sources(&[
        ("apps/desktop/src/a.test.ts", TS, test_file),
        ("apps/desktop/src/prod.ts", TS, prod_ts),
    ]);
    assert_no_resolved(
        &web,
        "apps/desktop/src/prod.ts",
        prod_ts,
        "testOnly();",
        "testOnly",
    );
}

#[test]
fn shadowed_calls_are_counted_ambiguous_and_never_resolved() {
    let lib = "export function run() {}\nexport function call() {}\n";
    let app = r#"
import { run, call } from "./lib";
export function f(run: () => void) { run(); }
export function g(obj: any) { const { call } = obj; call(); }
export function h() { const run = 1; run(); }
export async function dyn() { const { call } = await import("./lib"); call(); }
export function nested() { function inner() { return 1; } return inner(); }
"#;
    let graph = build_sources(&[
        ("apps/desktop/src/lib.ts", TS, lib),
        ("apps/desktop/src/app.ts", TS, app),
    ]);
    let path = "apps/desktop/src/app.ts";
    assert_no_resolved(&graph, path, app, "run: () => void) { run(); }", "run");
    assert_no_resolved(&graph, path, app, "const { call } = obj; call();", "call");
    assert_no_resolved(&graph, path, app, "const run = 1; run();", "run");
    assert_eq!(
        assert_resolved(
            &graph,
            path,
            app,
            "await import(\"./lib\"); call();",
            "call",
            "apps/desktop/src/lib.ts",
            "call"
        ),
        GraphEdgeBasis::Import
    );
    assert!(
        !resolved_targets(
            &graph,
            &call_edges(&graph, path, line_of(app, "return inner();"), "inner")
        )
        .is_empty()
    );
    let ts = graph.stats.iter().find(|s| s.language == TS).unwrap();
    assert_eq!(ts.ambiguous.get(), 3, "shadowed calls count as ambiguous");
    assert_eq!(ts.external.get(), 0);

    let rust_shadow = "fn run() {}\nfn f() {\n    let c = |run: u8| run();\n    c(0);\n}\n";
    let rust = build_sources(&[("crates/a/src/lib.rs", RUST, rust_shadow)]);
    assert_no_resolved(
        &rust,
        "crates/a/src/lib.rs",
        rust_shadow,
        "|run: u8| run();",
        "run",
    );
}

#[test]
fn dom_standard_methods_on_unknown_receivers_draw_no_edge() {
    let js = "export function bind(el) {\n    el.addEventListener(\"click\", () => {});\n    el.click();\n    document.querySelector(\"#x\").click();\n}\n";
    let store = "export class Store { click() {} addEventListener() {} }\nexport function use(s: Store) { s.click(); }\n";
    let graph = build_sources(&[
        ("apps/desktop/src/dom.js", JS, js),
        ("apps/desktop/src/store.ts", TS, store),
    ]);
    assert_no_resolved(
        &graph,
        "apps/desktop/src/dom.js",
        js,
        "el.addEventListener",
        "addEventListener",
    );
    assert_no_resolved(
        &graph,
        "apps/desktop/src/dom.js",
        js,
        "el.click();",
        "click",
    );
    assert_no_resolved(
        &graph,
        "apps/desktop/src/dom.js",
        js,
        "querySelector(\"#x\").click()",
        "click",
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "apps/desktop/src/store.ts",
            store,
            "s.click();",
            "click",
            "apps/desktop/src/store.ts",
            "click"
        ),
        GraphEdgeBasis::TypeHint
    );
}

#[test]
fn rpc_register_detailed_with_direct_handler_links_the_handler_not_the_constant() {
    let rust = r#"
pub const ORCH_WORKER_STOP: &str = "orch/worker.stop";
pub fn worker_stop() {}
pub fn setup(router: &mut Router) {
    router.register_detailed(ORCH_WORKER_STOP, "orch", worker_stop);
}
"#;
    let web = "export function stop(host: { call: (c: string) => void }) { host.call(\"orch/worker.stop\"); }\n";
    let graph = build_sources(&[
        ("crates/runtime-host/src/rpc/orch.rs", RUST, rust),
        ("apps/desktop/src/ui.ts", TS, web),
    ]);
    let handler_line = line_of(rust, "pub fn worker_stop");
    let handler_idx = graph.files[file_idx(&graph, "crates/runtime-host/src/rpc/orch.rs")]
        .symbols
        .iter()
        .position(|s| s.name == "worker_stop" && s.start_line == handler_line)
        .unwrap();
    let rpc: Vec<&Edge> = graph
        .edges
        .iter()
        .filter(|e| e.kind == GraphEdgeKind::Rpc)
        .collect();
    assert!(
        rpc.iter().any(|e| {
            graph.files[e.to.file as usize].path == "crates/runtime-host/src/rpc/orch.rs"
                && e.to.symbol == Some(handler_idx as u32)
        }),
        "rpc edges: {:?}",
        rpc.iter()
            .map(|e| (
                &graph.files[e.to.file as usize].path,
                e.to.symbol
                    .map(|s| &graph.files[e.to.file as usize].symbols[s as usize].name)
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn python_module_imports_resolve_sibling_parent_package_and_repo_root() {
    let agent = "import fw\nfrom proxy import Proxy\ndef run():\n    fw.done()\n    Proxy()\n";
    let fw = "def done():\n    pass\n";
    let proxy = "class Proxy:\n    pass\n";
    let package_init = "";
    let pkg_app = "import siblingmod\ndef run2():\n    siblingmod.work()\n";
    let siblingmod = "def work():\n    pass\n";
    let rootmod = "def rootfun():\n    pass\n";
    let other_app = "import rootmod\ndef run3():\n    rootmod.rootfun()\n";
    let graph = build_sources(&[
        ("tools/bench/app/agent.py", PY, agent),
        ("tools/bench/app/fw.py", PY, fw),
        ("tools/bench/app/proxy.py", PY, proxy),
        ("pkg/__init__.py", PY, package_init),
        ("pkg/sub/app.py", PY, pkg_app),
        ("pkg/siblingmod.py", PY, siblingmod),
        ("rootmod.py", PY, rootmod),
        ("other/app.py", PY, other_app),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "tools/bench/app/agent.py",
            agent,
            "fw.done()",
            "done",
            "tools/bench/app/fw.py",
            "done"
        ),
        GraphEdgeBasis::Import
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "tools/bench/app/agent.py",
            agent,
            "Proxy()",
            "Proxy",
            "tools/bench/app/proxy.py",
            "Proxy"
        ),
        GraphEdgeBasis::Import
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "pkg/sub/app.py",
            pkg_app,
            "siblingmod.work()",
            "work",
            "pkg/siblingmod.py",
            "work"
        ),
        GraphEdgeBasis::Import
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "other/app.py",
            other_app,
            "rootmod.rootfun()",
            "rootfun",
            "rootmod.py",
            "rootfun"
        ),
        GraphEdgeBasis::Import
    );
}

#[test]
fn jsx_shadowed_by_a_local_binding_but_lazy_components_still_resolve() {
    let comp = "export function Lazy() { return <div />; }\n";
    let app = r#"
import { lazy } from "react";
function Card() { return <div />; }
export function Wrap() {
    const Card = makeCard();
    return <Card />;
}
const Lazy = lazy(() => import("./Comp"));
export function lazyView() {
    return <Lazy />;
}
"#;
    let graph = build_sources(&[
        ("apps/desktop/src/Comp.tsx", TSX, comp),
        ("apps/desktop/src/app.tsx", TSX, app),
    ]);
    let card_line = line_of(app, "return <Card />");
    let card_edges = call_edges(&graph, "apps/desktop/src/app.tsx", card_line, "Card");
    assert!(
        resolved_targets(&graph, &card_edges).is_empty(),
        "shadowed JSX"
    );
    let lazy_line = line_of(app, "return <Lazy />");
    let lazy_edges = call_edges(&graph, "apps/desktop/src/app.tsx", lazy_line, "Lazy");
    let targets = resolved_targets(&graph, &lazy_edges);
    assert!(
        targets
            .iter()
            .any(|(path, name, _)| path == "apps/desktop/src/Comp.tsx" && name == "Lazy"),
        "lazy component should resolve through the dynamic import: {targets:?}"
    );
}

#[test]
fn call_facts_carry_shadowed_and_typed_receivers() {
    let src = "function f(run: () => void) { run(); }\n";
    let facts = extract("apps/desktop/src/a.ts", TS, src);
    let call = &facts.calls[0];
    assert_eq!(call.callee, Callee::Bare);
    assert!(call.shadowed);
    let src2 = "function g(x) { x.click(); }\n";
    let facts2 = extract("apps/desktop/src/b.js", JS, src2);
    assert_eq!(
        facts2.calls[0].callee,
        Callee::Method(Receiver::Local {
            name: "x".to_string(),
            type_text: None,
            fields: vec![],
        })
    );
    assert!(!facts2.calls[0].shadowed);
}

#[test]
#[ignore = "diagnostic over CODEGRAPH_REPO"]
fn repo_rpc_edges_do_not_stop_at_name_constants() {
    let root = std::path::PathBuf::from(std::env::var("CODEGRAPH_REPO").expect("CODEGRAPH_REPO"));
    let mut stack = vec![root.clone()];
    let mut files: Vec<Arc<FileFacts>> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy().to_string();
            if path.is_dir() {
                if name.starts_with('.')
                    || matches!(name.as_str(), "node_modules" | "target" | "dist")
                {
                    continue;
                }
                stack.push(path);
            } else if let Ok(rel) = path.strip_prefix(&root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if let Some(lang) = windagent_codegraph::extract::language_of(&rel)
                    && let Ok(text) = std::fs::read_to_string(&path)
                {
                    files.push(Arc::new(extract(&rel, lang, &text)));
                }
            }
        }
    }
    let graph = build(files, None);
    let mut stopped = Vec::new();
    let mut total = 0usize;
    for edge in graph.edges.iter().filter(|e| e.kind == GraphEdgeKind::Rpc) {
        total += 1;
        let target = &graph.files[edge.to.file as usize];
        if let Some(sym) = edge.to.symbol.map(|s| &target.symbols[s as usize])
            && sym.kind == windagent_protocol::v3::GraphSymbolKind::Constant
        {
            stopped.push(format!("{}#{}", target.path, sym.name));
        }
    }
    println!("rpc edges {total}, stopping at constants: {stopped:?}");
    assert!(
        stopped.is_empty(),
        "rpc edges stopped at constants: {stopped:?}"
    );
}

#[test]
fn field_and_return_types_resolve_through_the_declaring_file() {
    let session = r#"
pub struct Handle;
impl Handle {
    pub fn close(&self) {}
}
pub struct Session;
impl Session {
    pub fn browser_settings(&self) -> Option<u32> { None }
}
pub fn make_handle() -> Handle { Handle }
"#;
    let tools = r#"
use crate::session::Session;
pub struct ToolContext {
    pub session: std::sync::Arc<Session>,
}
"#;
    let browser = r#"
use crate::tools::ToolContext;
fn f(ctx: &ToolContext) {
    let _ = ctx.session.browser_settings();
    let h = crate::session::make_handle();
    h.close();
}
fn chain() {
    crate::session::make_handle().close();
}
"#;
    let graph = build_sources(&[
        ("crates/a/src/session.rs", RUST, session),
        ("crates/a/src/tools.rs", RUST, tools),
        ("crates/a/src/browser.rs", RUST, browser),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/browser.rs",
            browser,
            "ctx.session.browser_settings()",
            "browser_settings",
            "crates/a/src/session.rs",
            "browser_settings"
        ),
        GraphEdgeBasis::TypeHint
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/browser.rs",
            browser,
            "h.close();",
            "close",
            "crates/a/src/session.rs",
            "close"
        ),
        GraphEdgeBasis::TypeHint
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/browser.rs",
            browser,
            "make_handle().close()",
            "close",
            "crates/a/src/session.rs",
            "close"
        ),
        GraphEdgeBasis::TypeHint
    );
}

#[test]
fn qualified_type_paths_and_private_glob_imports_resolve() {
    let tools = r#"
pub struct ToolRegistry;
impl ToolRegistry {
    pub fn new() -> Self { ToolRegistry }
    pub fn register(&mut self) {}
}
"#;
    let browser = r#"
fn register_all(registry: &mut crate::tools::ToolRegistry) {
    registry.register();
}
fn fresh() {
    let registry = crate::tools::ToolRegistry::new();
    registry.register();
}
"#;
    let window_state = r#"
pub struct WindowStateStore;
impl WindowStateStore {
    pub fn new() -> Self { WindowStateStore }
    pub fn restore_main_window(&self) {}
}
fn setup() {
    let window_state_store = crate::window_state::WindowStateStore::new();
    window_state_store.restore_main_window();
}
"#;
    let error = r#"
pub enum GatewayError { Failed }
impl GatewayError {
    pub fn error_code(&self) -> u32 { 0 }
}
"#;
    let scheduler_mod = "use crate::error::GatewayError;\npub mod attempt;\n";
    let scheduler_attempt = r#"
use super::*;
fn fail(error: &GatewayError) {
    error.error_code();
}
"#;
    let graph = build_sources(&[
        ("crates/a/src/tools.rs", RUST, tools),
        ("crates/a/src/browser.rs", RUST, browser),
        ("crates/a/src/window_state.rs", RUST, window_state),
        ("crates/a/src/error.rs", RUST, error),
        ("crates/a/src/scheduler/mod.rs", RUST, scheduler_mod),
        ("crates/a/src/scheduler/attempt.rs", RUST, scheduler_attempt),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/browser.rs",
            browser,
            "registry.register();",
            "register",
            "crates/a/src/tools.rs",
            "register"
        ),
        GraphEdgeBasis::TypeHint
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/window_state.rs",
            window_state,
            "window_state_store.restore_main_window()",
            "restore_main_window",
            "crates/a/src/window_state.rs",
            "restore_main_window"
        ),
        GraphEdgeBasis::TypeHint
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/scheduler/attempt.rs",
            scheduler_attempt,
            "error.error_code()",
            "error_code",
            "crates/a/src/error.rs",
            "error_code"
        ),
        GraphEdgeBasis::TypeHint
    );
}

#[test]
fn match_guards_if_let_chains_and_let_else_do_not_shadow_names() {
    let src = r#"
fn valid(id: u32) -> bool { id > 0 }
fn fallback() {}
fn other() {}
fn f(opt: Option<u32>) {
    match opt {
        Some(id) if valid(id) => { valid(id); }
        _ => { other(); }
    }
    if let Some(id) = opt
        && valid(id)
    {
        fallback();
    }
    let Some(id) = opt else {
        fallback();
        return;
    };
    let _ = id;
}
"#;
    let graph = build_sources(&[("crates/a/src/lib.rs", RUST, src)]);
    let path = "crates/a/src/lib.rs";
    assert_eq!(
        assert_resolved(
            &graph,
            path,
            src,
            "Some(id) if valid(id)",
            "valid",
            path,
            "valid"
        ),
        GraphEdgeBasis::SameFile
    );
    assert_eq!(
        assert_resolved(
            &graph,
            path,
            src,
            "=> { valid(id); }",
            "valid",
            path,
            "valid"
        ),
        GraphEdgeBasis::SameFile
    );
    assert_eq!(
        assert_resolved(&graph, path, src, "&& valid(id)", "valid", path, "valid"),
        GraphEdgeBasis::SameFile
    );
    let fallback_lines: Vec<u32> = src
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains("fallback();"))
        .map(|(i, _)| i as u32 + 1)
        .collect();
    assert_eq!(fallback_lines.len(), 2);
    for line in fallback_lines {
        let edges = call_edges(&graph, path, line, "fallback");
        assert!(
            resolved_targets(&graph, &edges)
                .iter()
                .any(|(p, n, _)| p == path && n == "fallback"),
            "fallback at {line}"
        );
    }
}

#[test]
fn production_file_named_test_tool_and_cfg_feature_symbols_resolve() {
    let tool = "pub fn enabled_from_env() -> bool { true }\n";
    let mod_rs = "pub mod test_tool;\nfn m1() {\n    if test_tool::enabled_from_env() {}\n}\n";
    let feature =
        "#[cfg(feature = \"g2-test-directives\")]\nfn parse_hold() {}\nfn f() { parse_hold(); }\n";
    let graph = build_sources(&[
        ("crates/a/src/test_tool.rs", RUST, tool),
        ("crates/a/src/lib.rs", RUST, mod_rs),
        ("crates/a/src/feature.rs", RUST, feature),
    ]);
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/lib.rs",
            mod_rs,
            "test_tool::enabled_from_env()",
            "enabled_from_env",
            "crates/a/src/test_tool.rs",
            "enabled_from_env"
        ),
        GraphEdgeBasis::Path
    );
    assert_eq!(
        assert_resolved(
            &graph,
            "crates/a/src/feature.rs",
            feature,
            "parse_hold();",
            "parse_hold",
            "crates/a/src/feature.rs",
            "parse_hold"
        ),
        GraphEdgeBasis::SameFile
    );
}

#[test]
fn destructured_and_closure_bindings_keep_the_outer_type_for_receivers() {
    let src = r#"
struct Workspace;
impl Workspace {
    fn restore(&self) {}
}
struct Scope;
impl Scope {
    fn check(&self) {}
}
fn restore(workspace: Arc<Workspace>, restored: Result<Result<((), Workspace), ()>, ()>) {
    let Ok(Ok((records, workspace))) = restored else {
        return;
    };
    workspace.restore();
    let _ = records;
}
fn filter(scope: Option<&Scope>) {
    let _ = scope.filter(|scope| scope.check());
}
"#;
    let graph = build_sources(&[("crates/a/src/lib.rs", RUST, src)]);
    let path = "crates/a/src/lib.rs";
    assert_eq!(
        assert_resolved(
            &graph,
            path,
            src,
            "workspace.restore();",
            "restore",
            path,
            "restore"
        ),
        GraphEdgeBasis::TypeHint
    );
    assert_eq!(
        assert_resolved(&graph, path, src, "scope.check()", "check", path, "check"),
        GraphEdgeBasis::TypeHint
    );
}
