//! Manifest-driven resolution on small synthetic repositories.

use std::sync::Arc;

use windagent_codegraph::extract::extract;
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::{Edge, Graph};
use windagent_codegraph::project::{Manifest, is_manifest, read_manifest};
use windagent_codegraph::resolve::build_project;
use windagent_protocol::v3::{GraphEdgeStatus, GraphLanguage};

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;
const PY: GraphLanguage = GraphLanguage::Python;

fn line_of(src: &str, needle: &str) -> u32 {
    src.lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("missing line {needle}")) as u32
        + 1
}

fn build_repo(sources: &[(&str, GraphLanguage, &str)], manifests: &[(&str, &str)]) -> Graph {
    let files: Vec<Arc<FileFacts>> = sources
        .iter()
        .map(|(path, lang, text)| Arc::new(extract(path, *lang, text)))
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
    let fi = graph
        .files
        .iter()
        .position(|f| f.path == path)
        .unwrap_or_else(|| panic!("missing file {path}"));
    let line = line_of(src, needle);
    let ci = graph.files[fi]
        .calls
        .iter()
        .position(|c| c.line == line && c.name == name)
        .unwrap_or_else(|| panic!("missing call {name} at {path}:{line}"));
    graph
        .edges
        .iter()
        .filter(|e| e.from.file == fi as u32 && e.call == Some(ci as u32))
        .collect()
}

fn assert_resolved(
    graph: &Graph,
    path: &str,
    src: &str,
    needle: &str,
    name: &str,
    target: &str,
    target_name: &str,
) {
    let edges = call_edges(graph, path, src, needle, name);
    let ok = edges.iter().any(|e| {
        e.status == GraphEdgeStatus::Resolved
            && graph.files[e.to.file as usize].path == target
            && e.to.symbol.is_some_and(|s| {
                graph.files[e.to.file as usize].symbols[s as usize].name == target_name
            })
    });
    assert!(
        ok,
        "{path} {needle} -> {target}#{target_name}; got {:?}",
        edges
            .iter()
            .map(|e| (&graph.files[e.to.file as usize].path, e.status, e.basis))
            .collect::<Vec<_>>()
    );
}

fn assert_not_resolved(graph: &Graph, path: &str, src: &str, needle: &str, name: &str) {
    let edges = call_edges(graph, path, src, needle, name);
    assert!(
        edges.iter().all(|e| e.status != GraphEdgeStatus::Resolved),
        "unexpected resolved edge: {edges:?}"
    );
}

#[test]
fn cargo_manifest_parses_renames_workspace_dependencies_and_bins() {
    let text = r#"
# comment
[package]
name = "my-app"
version.workspace = true

[lib]
name = "my_lib"
path = "lib/root.rs"

[[bin]]
name = "cli"
path = "tools/cli.rs"

[dependencies]
serde = { version = "1", features = ["derive"] }
renamed = { package = "other-pkg", path = "../other" }
async-tungstenite.workspace = true

[dev-dependencies]
foo = { workspace = true, features = ["x"] }

[target.'cfg(windows)'.dependencies]
winapi = "0.3"

[workspace]
members = ["sub/*"]
[workspace.dependencies]
other-pkg = { path = "../other" }
"#;
    let facts = read_manifest("nested/Cargo.toml", text).unwrap();
    match facts.kind {
        Manifest::Cargo(cargo) => {
            assert_eq!(cargo.package_name.as_deref(), Some("my-app"));
            assert_eq!(cargo.lib_name.as_deref(), Some("my_lib"));
            assert_eq!(cargo.lib_path.as_deref(), Some("lib/root.rs"));
            assert_eq!(cargo.bin_paths, vec!["tools/cli.rs"]);
            assert_eq!(cargo.workspace_members, vec!["sub/*"]);
            assert_eq!(cargo.workspace_dependencies.len(), 1);
            let renamed = cargo
                .dependencies
                .iter()
                .find(|d| d.name == "renamed")
                .unwrap();
            assert_eq!(renamed.package.as_deref(), Some("other-pkg"));
            assert_eq!(renamed.path.as_deref(), Some("../other"));
            assert!(
                cargo
                    .dependencies
                    .iter()
                    .any(|d| d.name == "async-tungstenite" && d.workspace)
            );
            assert!(
                cargo
                    .dependencies
                    .iter()
                    .any(|d| d.name == "winapi" && d.package.is_none())
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(read_manifest("Cargo.toml", "not [valid").is_none());
    assert!(is_manifest("tools/tsconfig.build.json"));
    assert!(!is_manifest("src/lib.rs"));
}

#[test]
fn cargo_crates_resolve_through_root_layout_renames_and_workspace_deps() {
    let root_manifest = r#"
[package]
name = "rootlib"

[lib]
path = "lib.rs"

[[bin]]
path = "tools/cli.rs"

[workspace]
members = ["sub"]

[dependencies]
wsalias.workspace = true

[workspace.dependencies]
wsalias = { package = "subcrate", path = "sub" }
"#;
    let root_lib = r#"
pub fn root_fn() {}
pub fn root_entry() {
    wsalias::sub_fn();
}
"#;
    let sub_manifest = r#"
[package]
name = "subcrate"
[dependencies]
alias = { package = "rootlib", path = ".." }
"#;
    let sub_lib = r#"
pub fn sub_fn() {}
pub fn sub_entry() {
    alias::root_fn();
}
"#;
    let cli = "mod util;\nfn main() { util::go(); }\n";
    let util = "pub fn go() {}\n";
    let graph = build_repo(
        &[
            ("lib.rs", RUST, root_lib),
            ("sub/src/lib.rs", RUST, sub_lib),
            ("tools/cli.rs", RUST, cli),
            ("tools/util.rs", RUST, util),
        ],
        &[
            ("Cargo.toml", root_manifest),
            ("sub/Cargo.toml", sub_manifest),
        ],
    );
    assert_resolved(
        &graph,
        "lib.rs",
        root_lib,
        "wsalias::sub_fn()",
        "sub_fn",
        "sub/src/lib.rs",
        "sub_fn",
    );
    assert_resolved(
        &graph,
        "sub/src/lib.rs",
        sub_lib,
        "alias::root_fn()",
        "root_fn",
        "lib.rs",
        "root_fn",
    );
    assert_resolved(
        &graph,
        "tools/cli.rs",
        cli,
        "util::go()",
        "go",
        "tools/util.rs",
        "go",
    );
}

#[test]
fn cargo_dependency_must_be_declared_and_external_deps_are_external() {
    let caller = r#"
use ext::remote;
fn f() {
    remote();
    crate::other::nope();
}
"#;
    let other = "pub fn nope() {}\n";
    let graph = build_repo(
        &[
            ("crates/a/src/lib.rs", RUST, caller),
            ("crates/b/src/lib.rs", RUST, other),
        ],
        &[
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\n[dependencies]\next = \"1\"\n",
            ),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
        ],
    );
    assert_not_resolved(&graph, "crates/a/src/lib.rs", caller, "remote();", "remote");
    assert_not_resolved(
        &graph,
        "crates/a/src/lib.rs",
        caller,
        "crate::other::nope()",
        "nope",
    );
}

#[test]
fn tsconfig_paths_baseurl_extends_comments_and_relative_js() {
    let base = r#"{
  // comment
  "compilerOptions": {
    "baseUrl": "src",
    "paths": { "@/*": ["*"], },
  },
}"#;
    let tsconfig = r#"{
  "extends": "./tsconfig.base.json",
  "compilerOptions": {
    /* block comment */
    "strict": true,
  },
}"#;
    let util = "export function util() {}\n";
    let helper = "export function helper() {}\n";
    let other = "export function other() {}\n";
    let main = r#"
import { util } from "@/lib/util";
import { helper } from "lib/helper";
import { other } from "./other.js";
export function run() {
    util();
    helper();
    other();
}
"#;
    let graph = build_repo(
        &[
            ("src/lib/util.ts", TS, util),
            ("src/lib/helper.ts", TS, helper),
            ("src/app/other.ts", TS, other),
            ("src/app/main.ts", TS, main),
        ],
        &[("tsconfig.base.json", base), ("tsconfig.json", tsconfig)],
    );
    assert_resolved(
        &graph,
        "src/app/main.ts",
        main,
        "util();",
        "util",
        "src/lib/util.ts",
        "util",
    );
    assert_resolved(
        &graph,
        "src/app/main.ts",
        main,
        "helper();",
        "helper",
        "src/lib/helper.ts",
        "helper",
    );
    assert_resolved(
        &graph,
        "src/app/main.ts",
        main,
        "other();",
        "other",
        "src/app/other.ts",
        "other",
    );
}

#[test]
fn monorepo_packages_resolve_exports_main_and_subpaths_to_sources() {
    let ui_pkg = r#"{"name":"@org/ui","exports":{".":{"types":"./dist/index.d.ts","import":"./dist/index.js"},"./sub":"./dist/sub.js"}}"#;
    let plain_pkg = r#"{"name":"plainpkg","main":"./dist/index.js"}"#;
    let ui_index = "export function uiMain() {}\n";
    let ui_sub = "export function uiSub() {}\n";
    let plain = "export function plainMain() {}\n";
    let app = r#"
import { uiMain } from "@org/ui";
import { uiSub } from "@org/ui/sub";
import { plainMain } from "plainpkg";
export function view() {
    uiMain();
    uiSub();
    plainMain();
}
"#;
    let graph = build_repo(
        &[
            ("packages/ui/src/index.ts", TS, ui_index),
            ("packages/ui/src/sub.ts", TS, ui_sub),
            ("packages/plain/src/index.ts", TS, plain),
            ("apps/web/src/view.ts", TS, app),
        ],
        &[
            ("packages/ui/package.json", ui_pkg),
            ("packages/plain/package.json", plain_pkg),
            (
                "apps/web/package.json",
                r#"{"name":"web","dependencies":{"react":"18"}}"#,
            ),
        ],
    );
    assert_resolved(
        &graph,
        "apps/web/src/view.ts",
        app,
        "uiMain();",
        "uiMain",
        "packages/ui/src/index.ts",
        "uiMain",
    );
    assert_resolved(
        &graph,
        "apps/web/src/view.ts",
        app,
        "uiSub();",
        "uiSub",
        "packages/ui/src/sub.ts",
        "uiSub",
    );
    assert_resolved(
        &graph,
        "apps/web/src/view.ts",
        app,
        "plainMain();",
        "plainMain",
        "packages/plain/src/index.ts",
        "plainMain",
    );
}

#[test]
fn python_src_layout_pyproject_and_init_reexports() {
    let pyproject = r#"
[project]
name = "my-proj"

[tool.setuptools]
package-dir = {"" = "src"}
"#;
    let init = "from .core import work\nfrom . import helper\n";
    let core = "def work():\n    pass\n";
    let helper = "def assist():\n    pass\n";
    let app = "from mypkg import work\nfrom mypkg import helper\nimport mypkg.core\ndef run():\n    work()\n    helper.assist()\n    mypkg.core.work()\n";
    let facts = read_manifest("proj/pyproject.toml", pyproject).unwrap();
    match facts.kind {
        Manifest::PyProject(py) => {
            assert_eq!(py.name.as_deref(), Some("my-proj"));
            assert!(py.src_layout);
        }
        other => panic!("{other:?}"),
    }
    let graph = build_repo(
        &[
            ("proj/src/mypkg/__init__.py", PY, init),
            ("proj/src/mypkg/core.py", PY, core),
            ("proj/src/mypkg/helper.py", PY, helper),
            ("proj/app/main.py", PY, app),
        ],
        &[("proj/pyproject.toml", pyproject)],
    );
    assert_resolved(
        &graph,
        "proj/app/main.py",
        app,
        "work()",
        "work",
        "proj/src/mypkg/core.py",
        "work",
    );
    assert_resolved(
        &graph,
        "proj/app/main.py",
        app,
        "helper.assist()",
        "assist",
        "proj/src/mypkg/helper.py",
        "assist",
    );
    assert_resolved(
        &graph,
        "proj/app/main.py",
        app,
        "mypkg.core.work()",
        "work",
        "proj/src/mypkg/core.py",
        "work",
    );
}

#[test]
fn graph_boundaries_follow_features_manifest_and_channels() {
    let react_dep = r#"{"name":"web","dependencies":{"react":"18"}}"#;
    let ts_lib = "export function x() {}\n";
    let graph = build_repo(
        &[
            ("web/src/lib.ts", TS, ts_lib),
            (
                "web/src/App.tsx",
                GraphLanguage::Tsx,
                "export const App = () => <div/>;\n",
            ),
            ("scripts/gen.ts", TS, ts_lib),
        ],
        &[("web/package.json", react_dep)],
    );
    let boundary =
        |path: &str| graph.boundaries[graph.files.iter().position(|f| f.path == path).unwrap()];
    assert_eq!(
        boundary("web/src/lib.ts"),
        windagent_protocol::v3::GraphBoundary::Ui
    );
    assert_eq!(
        boundary("web/src/App.tsx"),
        windagent_protocol::v3::GraphBoundary::Ui
    );
    assert_eq!(
        boundary("scripts/gen.ts"),
        windagent_protocol::v3::GraphBoundary::Tooling
    );
}

#[test]
fn only_channels_in_use_make_a_file_ipc() {
    let graph = build_repo(
        &[
            (
                "src/names.rs",
                GraphLanguage::Rust,
                "pub const DEMO_PING: &str = \"demo/ping\";\n",
            ),
            (
                "src/web.rs",
                GraphLanguage::Rust,
                "pub const JSON: &str = \"application/json\";\n",
            ),
            (
                "src/serve.rs",
                GraphLanguage::Rust,
                "pub fn register(router: &mut Router) {\n    router.register(DEMO_PING, \"demo\", |c, p| Box::pin(ping(c, p)));\n}\nasync fn ping(_c: C, _p: P) {}\n",
            ),
        ],
        &[],
    );
    let boundary =
        |path: &str| graph.boundaries[graph.files.iter().position(|f| f.path == path).unwrap()];
    use windagent_protocol::v3::GraphBoundary::{Backend, Ipc};
    assert_eq!(boundary("src/names.rs"), Ipc);
    assert_eq!(boundary("src/serve.rs"), Ipc);
    assert_eq!(boundary("src/web.rs"), Backend);
}
