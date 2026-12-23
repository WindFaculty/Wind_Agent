use windagent_codegraph::extract::extract;
use windagent_codegraph::facts::{Callee, FileFacts, Receiver, SymbolFacts};
use windagent_protocol::v3::{GraphControlKind, GraphLanguage, GraphSymbolKind};

fn py(src: &str) -> FileFacts {
    extract("src/app.py", GraphLanguage::Python, src)
}

fn symbol<'a>(facts: &'a FileFacts, name: &str) -> &'a SymbolFacts {
    facts
        .symbols
        .iter()
        .find(|s| s.name == name && s.owner.is_none())
        .unwrap_or_else(|| panic!("no symbol {name}: {:?}", facts.symbols))
}

fn method<'a>(facts: &'a FileFacts, owner: &str, name: &str) -> &'a SymbolFacts {
    facts
        .symbols
        .iter()
        .find(|s| s.name == name && s.owner.as_deref() == Some(owner))
        .unwrap_or_else(|| panic!("no method {owner}::{name}: {:?}", facts.symbols))
}

#[test]
fn functions_methods_classes_and_nested_functions() {
    let facts = py(r#"
class Store:
    def load(self, path: Path) -> str:
        def helper() -> int:
            return 1
        return path.read_text()

    async def save(self, data: bytes) -> None:
        pass

def build() -> Store:
    return Store()
"#);
    let store = symbol(&facts, "Store");
    assert_eq!(store.kind, GraphSymbolKind::Class);
    assert!(store.exported);
    let load = method(&facts, "Store", "load");
    assert_eq!(load.kind, GraphSymbolKind::Method);
    assert_eq!(load.return_type.as_deref(), Some("str"));
    assert_eq!(load.params.len(), 1);
    assert_eq!(load.params[0].name, "path");
    assert_eq!(load.params[0].type_text.as_deref(), Some("Path"));
    assert_eq!(load.signature, "def load(self, path: Path) -> str:");
    assert_eq!((load.start_line, load.end_line), (3, 6));

    let helper = symbol(&facts, "helper");
    assert_eq!(helper.kind, GraphSymbolKind::Function);
    assert_eq!(helper.owner, None);
    assert_eq!(helper.return_type.as_deref(), Some("int"));

    let save = method(&facts, "Store", "save");
    assert_eq!(save.params[0].name, "data");
    assert_eq!(save.return_type.as_deref(), Some("None"));
    let build = symbol(&facts, "build");
    assert_eq!(build.kind, GraphSymbolKind::Function);
    assert_eq!(build.return_type.as_deref(), Some("Store"));
    assert_eq!(build.signature, "def build() -> Store:");
}

#[test]
fn decorators_keep_names_and_decorator_calls_are_recorded() {
    let facts = py(r#"
@app.route("/api/x", methods=["GET"])
@cache
def handler(req):
    return req.go()

class A:
    @staticmethod
    def make() -> A:
        return A()
"#);
    let handler = symbol(&facts, "handler");
    assert_eq!(handler.kind, GraphSymbolKind::Function);
    assert_eq!(handler.start_line, 4);
    assert_eq!(handler.end_line, 5);
    assert_eq!(handler.signature, "def handler(req):");

    let route = facts.calls.iter().find(|c| c.name == "route").unwrap();
    assert_eq!(
        route.args,
        vec!["\"/api/x\"".to_string(), "methods=[\"GET\"]".to_string()]
    );
    assert_eq!(route.enclosing, None);
    assert_eq!(route.line, 2);
    assert!(!facts.calls.iter().any(|c| c.name == "cache"));

    let make = method(&facts, "A", "make");
    assert_eq!(make.params.len(), 0, "staticmethod has no self");
    assert_eq!(make.return_type.as_deref(), Some("A"));
}

#[test]
fn params_exclude_self_and_keep_annotations_defaults_splats() {
    let facts = py(r#"
def full(self, a: int, b=2, c: str = "x", *args, **kw) -> list[int]:
    pass

def other(cls, value: Foo) -> None:
    pass
"#);
    let full = symbol(&facts, "full");
    let params: Vec<(&str, Option<&str>)> = full
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.type_text.as_deref()))
        .collect();
    assert_eq!(
        params,
        vec![
            ("a", Some("int")),
            ("b", None),
            ("c", Some("str")),
            ("*args", None),
            ("**kw", None),
        ]
    );
    assert_eq!(full.return_type.as_deref(), Some("list[int]"));
    assert_eq!(full.params.len(), 5, "self is not a parameter");

    let other = symbol(&facts, "other");
    let names: Vec<&str> = other.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["cls", "value"]);
}

#[test]
fn imports_absolute_relative_aliased_and_wildcard() {
    let facts = py(r#"
import os
import a.b as c
from .pkg.mod import x, y as z
from . import w
from m import *
"#);
    let got: Vec<(&str, &str, &str, bool)> = facts
        .imports
        .iter()
        .map(|i| {
            (
                i.module.as_str(),
                i.imported.as_str(),
                i.local.as_str(),
                i.reexport,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("os", "*", "os", false),
            ("a.b", "*", "c", false),
            (".pkg.mod", "x", "x", false),
            (".pkg.mod", "y", "z", false),
            (".", "w", "w", false),
            ("m", "*", "*", false),
        ]
    );
    assert_eq!(facts.imports[0].line, 2);
    assert_eq!(facts.imports[4].line, 5);
}

#[test]
fn fields_come_from_class_body_annotations_and_self_assignments() {
    let facts = py(r#"
class C:
    x: int = 1
    y = Foo()
    z: str

    def __init__(self):
        self.a = Bar()
        self.b: Baz = None
        self.a = Other()
"#);
    let fields: Vec<(&str, &str, &str)> = facts
        .fields
        .iter()
        .map(|f| (f.owner.as_str(), f.name.as_str(), f.type_text.as_str()))
        .collect();
    assert_eq!(
        fields,
        vec![
            ("C", "x", "int"),
            ("C", "y", "Foo"),
            ("C", "z", "str"),
            ("C", "a", "Bar"),
            ("C", "b", "Baz"),
        ]
    );
}

#[test]
fn receivers_handle_self_fields_typed_locals_and_call_results() {
    let facts = py(r#"
def f(p: Foo):
    a: Bar = make()
    b = Baz()
    c = other()
    a.m(); b.m(); c.m()
    self.x.y.go()
    foo().bar()
    (a).m()
    p.m()
"#);
    let m_calls: Vec<&windagent_codegraph::facts::CallFacts> =
        facts.calls.iter().filter(|c| c.name == "m").collect();
    let expected = [
        ("a", Some("Bar")),
        ("b", Some("Baz")),
        ("c", None),
        ("a", Some("Bar")),
        ("p", Some("Foo")),
    ];
    for (call, (name, ty)) in m_calls.iter().zip(expected) {
        assert_eq!(
            call.callee,
            Callee::Method(Receiver::Local {
                name: name.to_string(),
                type_text: ty.map(str::to_string),
                fields: vec![],
            }),
            "line {}",
            call.line
        );
    }
    let go = facts.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!(
        go.callee,
        Callee::Method(Receiver::SelfField(vec!["x".to_string(), "y".to_string()]))
    );
    let bar = facts.calls.iter().find(|c| c.name == "bar").unwrap();
    let foo_index = facts.calls.iter().position(|c| c.name == "foo").unwrap() as u32;
    assert_eq!(bar.callee, Callee::Method(Receiver::CallResult(foo_index)));
}

#[test]
fn awaited_and_bound_to_for_assignment_annotation_and_return() {
    let facts = py(r#"
async def f():
    x = await fetch()
    y: int = compute()
    self.z = build()
    return (wrap())

def g():
    return run()
"#);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    assert!(call("fetch").awaited);
    assert_eq!(call("fetch").bound_to.as_deref(), Some("x"));
    assert_eq!(call("compute").bound_to.as_deref(), Some("y"));
    assert_eq!(call("build").bound_to.as_deref(), Some("self.z"));
    assert_eq!(call("wrap").bound_to.as_deref(), Some("return"));
    assert_eq!(call("run").bound_to.as_deref(), Some("return"));
}

#[test]
fn control_frames_for_if_elif_loops_try_except_match_and_lambda() {
    let facts = py(r#"
def f(a, items):
    if a: one()
    elif b: two()
    else: three()
    for i in items: each()
    while cond(): w()
    try: t()
    except ValueError as e: h(e)
    except: bare()
    match a:
        case [1, 2]: m()
        case _: o()
    g = lambda q: q.go()
"#);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    let frames = |name: &str| -> Vec<(GraphControlKind, String)> {
        call(name)
            .control
            .iter()
            .map(|c| (c.kind, c.label.clone()))
            .collect()
    };
    let if_a = (GraphControlKind::If, "a".to_string());
    let if_b = (GraphControlKind::If, "b".to_string());
    let else_frame = (GraphControlKind::Else, String::new());
    assert_eq!(frames("one"), vec![if_a.clone()]);
    assert_eq!(frames("two"), vec![if_a.clone(), if_b]);
    assert_eq!(frames("three"), vec![if_a, else_frame]);
    assert_eq!(
        frames("each"),
        vec![(GraphControlKind::Loop, "items".to_string())]
    );
    assert!(frames("cond").is_empty());
    assert_eq!(
        frames("w"),
        vec![(GraphControlKind::Loop, "cond()".to_string())]
    );
    assert_eq!(frames("t"), vec![(GraphControlKind::Try, String::new())]);
    assert_eq!(
        frames("h"),
        vec![(GraphControlKind::Catch, "ValueError as e".to_string())]
    );
    assert_eq!(
        frames("bare"),
        vec![(GraphControlKind::Catch, String::new())]
    );
    assert_eq!(
        frames("m"),
        vec![(GraphControlKind::MatchArm, "[1, 2]".to_string())]
    );
    assert_eq!(
        frames("o"),
        vec![(GraphControlKind::MatchArm, "_".to_string())]
    );
    assert_eq!(
        frames("go"),
        vec![(GraphControlKind::Closure, "lambda".to_string())]
    );
    let f_index = facts.symbols.iter().position(|s| s.name == "f").unwrap() as u32;
    assert_eq!(call("go").enclosing, Some(f_index));
}

#[test]
fn naming_sets_exported_and_is_test() {
    let facts = py(r#"
def _private(): pass
def public(): pass
def test_something(): pass

class _Hidden: pass
class Show:
    def __init__(self): pass
    def _helper(self): pass
    def visible(self): pass
"#);
    assert!(!symbol(&facts, "_private").exported);
    assert!(symbol(&facts, "public").exported);
    let test = symbol(&facts, "test_something");
    assert!(test.exported);
    assert!(test.is_test);
    assert!(!symbol(&facts, "public").is_test);
    assert!(!symbol(&facts, "_Hidden").exported);
    assert!(symbol(&facts, "Show").exported);
    assert!(!method(&facts, "Show", "__init__").exported);
    assert!(!method(&facts, "Show", "_helper").exported);
    assert!(method(&facts, "Show", "visible").exported);
}

#[test]
fn python_has_no_channels() {
    let facts = py(r#"
def f():
    host.call("workspace/open", {})
    invoke("greet")
    emit("session/done")
"#);
    assert!(facts.channels.is_empty());
    let names: Vec<&str> = facts.calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["call", "invoke", "emit"]);
}

#[test]
fn sample_fixture_extracts_classes_methods_and_fields() {
    let facts = py(include_str!("fixtures/extract/sample.py"));
    assert!(!facts.partial);
    let store = symbol(&facts, "Store");
    assert_eq!(store.kind, GraphSymbolKind::Class);
    let load = method(&facts, "Store", "load");
    assert_eq!(load.return_type.as_deref(), Some("str"));
    assert_eq!(load.params.len(), 1);
    assert_eq!(load.params[0].type_text.as_deref(), Some("Path"));
    let build = symbol(&facts, "build_store");
    assert_eq!(build.return_type.as_deref(), Some("Store"));
    let fields: Vec<(&str, &str)> = facts
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.type_text.as_str()))
        .collect();
    assert_eq!(fields, vec![("root", "Path")]);
    let imports: Vec<(&str, &str, &str)> = facts
        .imports
        .iter()
        .map(|i| (i.module.as_str(), i.imported.as_str(), i.local.as_str()))
        .collect();
    assert_eq!(imports, vec![("pathlib", "Path", "Path")]);
    let read_text = facts.calls.iter().find(|c| c.name == "read_text").unwrap();
    assert_eq!(
        read_text.callee,
        Callee::Method(Receiver::Local {
            name: "path".to_string(),
            type_text: Some("Path".to_string()),
            fields: vec![],
        })
    );
    let strip = facts.calls.iter().find(|c| c.name == "strip").unwrap();
    assert_eq!(
        strip.callee,
        Callee::Method(Receiver::Local {
            name: "text".to_string(),
            type_text: None,
            fields: vec![],
        })
    );
    let store_call = facts.calls.iter().find(|c| c.name == "Store").unwrap();
    assert_eq!(store_call.callee, Callee::Bare);
    assert_eq!(store_call.bound_to.as_deref(), Some("store"));
}

#[test]
fn edge_cases_broken_empty_crlf_vietnamese_and_utf8_columns() {
    let empty = py(include_str!("fixtures/extract/empty.py"));
    assert!(!empty.partial);
    assert_eq!(empty.lines, 0);
    assert!(empty.symbols.is_empty());

    let broken = py("def ok():\n    pass\n\ndef broken(:\n    x = \n");
    assert!(broken.partial);
    assert!(broken.symbols.iter().any(|s| s.name == "ok"));

    let crlf = py("def f():\r\n    go()\r\n");
    assert!(!crlf.partial);
    assert_eq!(crlf.lines, 2);
    let f = symbol(&crlf, "f");
    assert_eq!((f.start_line, f.end_line), (1, 2));
    assert_eq!(crlf.calls[0].name, "go");
    assert_eq!(crlf.calls[0].line, 2);

    let vi = py("def chao():\n    \"\"\"Xin chào tiếng Việt.\"\"\"\n    return \"tạm biệt\"\n");
    assert!(!vi.partial);
    assert!(vi.symbols.iter().any(|s| s.name == "chao"));

    // The column counts UTF-8 bytes: `é` is two bytes.
    let bytes = py("x = \"é\"; go()\n");
    let go = bytes.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!((go.line, go.column), (1, 11));
}

#[test]
fn args_and_signatures_are_clipped_and_secrets_are_redacted() {
    let long = "tiếng Việt ".repeat(20);
    let facts = py(&format!(
        r#"
def connect(host="localhost", password="p@ss"):
    pass

def f():
    login(password="hunter2", token='abc123')
    log("{long}")
"#
    ));
    let connect = symbol(&facts, "connect");
    assert!(connect.signature.contains(r#"host="localhost""#));
    assert!(connect.signature.contains(r#"password="…""#));
    assert!(!connect.signature.contains("p@ss"));
    let login = facts.calls.iter().find(|c| c.name == "login").unwrap();
    assert_eq!(
        login.args,
        vec![r#"password="…""#.to_string(), r#"token="…""#.to_string()]
    );
    assert!(!login.snippet.contains("hunter2"));
    let log = facts.calls.iter().find(|c| c.name == "log").unwrap();
    assert_eq!(log.args[0].chars().count(), 80);
    assert!(log.snippet.chars().count() <= 120);
}

#[test]
fn deeply_nested_indented_blocks_do_not_overflow_the_stack() {
    const DEPTH: usize = 300;
    let mut src = String::from("def f():\n");
    for i in 0..DEPTH {
        src.push_str(&"    ".repeat(i + 1));
        src.push_str("if x:\n");
    }
    src.push_str(&"    ".repeat(DEPTH + 1));
    src.push_str("go()\n");
    let facts = py(&src);
    let go = facts.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!(go.control.len(), DEPTH);
    assert!(go.control.iter().all(|c| c.kind == GraphControlKind::If));
    assert_eq!(go.enclosing, Some(0));
}

#[test]
fn if_condition_call_has_no_if_frame() {
    let facts = py(r#"
def f(a):
    if check(a): inside()
"#);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    assert!(call("check").control.is_empty(), "condition always runs");
    assert_eq!(
        call("inside")
            .control
            .iter()
            .map(|c| (c.kind, c.label.as_str()))
            .collect::<Vec<_>>(),
        vec![(GraphControlKind::If, "check(a)")]
    );
}

#[test]
fn shadowed_marks_parameters_destructuring_locals_and_lambda_params() {
    let facts = py(r#"
def run(): pass
def f(run):
    run()
def g(values):
    (run, other) = values
    run()
def h():
    run = 1
    run()
def nested():
    def inner(): pass
    inner()
def lam():
    f = lambda run: run()
"#);
    let call = |line: u32, name: &str| {
        facts
            .calls
            .iter()
            .find(|c| c.line == line && c.name == name)
            .unwrap_or_else(|| panic!("no call {name} at {line}"))
    };
    assert!(call(4, "run").shadowed, "parameter shadows");
    assert!(call(7, "run").shadowed, "tuple destructuring shadows");
    assert!(call(10, "run").shadowed, "local assignment shadows");
    assert!(!call(13, "inner").shadowed, "nested def is a symbol");
    assert!(call(15, "run").shadowed, "lambda parameter shadows");
}

#[test]
fn annotated_secret_defaults_are_redacted_in_signatures() {
    let facts = py(r#"
def connect(password: str = "hunter2", host: str = "localhost"):
    pass
"#);
    let connect = symbol(&facts, "connect");
    assert!(connect.signature.contains(r#"password: str = "…""#));
    assert!(connect.signature.contains(r#"host: str = "localhost""#));
    assert!(!connect.signature.contains("hunter2"));
}
