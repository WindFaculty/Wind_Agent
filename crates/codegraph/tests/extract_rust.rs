use windagent_codegraph::extract::{extract, language_of};
use windagent_codegraph::facts::{Callee, ChannelRole, FileFacts, Receiver, SymbolFacts};
use windagent_protocol::v3::{GraphControlKind, GraphLanguage, GraphSymbolKind};

fn rs(src: &str) -> FileFacts {
    extract("src/lib.rs", GraphLanguage::Rust, src)
}

fn symbol<'a>(facts: &'a FileFacts, name: &str) -> &'a SymbolFacts {
    facts
        .symbols
        .iter()
        .find(|s| s.name == name)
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
fn extracts_functions_methods_owners_and_traits() {
    let facts = rs(r#"
pub fn top(a: u32) {}
fn helper() {}
struct Foo<T>(T);
trait Tr {
    fn sig(&self, x: u32) -> bool;
}
impl<T> Tr for Foo<T> {
    fn sig(&self, x: u32) -> bool { self.x.clear(); true }
    fn extra(&self) {}
}
impl Foo {
    fn new() -> Self { Foo }
}
fn outer() {
    fn inner() {}
}
"#);
    assert_eq!(symbol(&facts, "top").kind, GraphSymbolKind::Function);
    assert_eq!(symbol(&facts, "top").owner, None);
    assert_eq!(symbol(&facts, "helper").owner, None);
    assert_eq!(symbol(&facts, "inner").kind, GraphSymbolKind::Function);
    assert_eq!(symbol(&facts, "inner").owner, None);

    let trait_sig = method(&facts, "Tr", "sig");
    assert_eq!(trait_sig.kind, GraphSymbolKind::Method);
    assert_eq!(trait_sig.trait_name, None);
    assert_eq!(trait_sig.return_type.as_deref(), Some("bool"));

    let impl_sig = facts
        .symbols
        .iter()
        .find(|s| s.name == "sig" && s.owner.as_deref() == Some("Foo"))
        .unwrap();
    assert_eq!(impl_sig.kind, GraphSymbolKind::Method);
    assert_eq!(impl_sig.trait_name.as_deref(), Some("Tr"));

    let extra = method(&facts, "Foo", "extra");
    assert_eq!(extra.trait_name.as_deref(), Some("Tr"));
    assert_eq!(extra.start_line, 10);
    assert_eq!(extra.end_line, 10);
    let new = method(&facts, "Foo", "new");
    assert_eq!(new.return_type.as_deref(), Some("Self"));
}

#[test]
fn exported_is_set_only_for_plain_pub() {
    let facts = rs(r#"
pub fn a() {}
pub(crate) fn b() {}
fn c() {}
pub struct S;
pub(crate) struct T;
struct U;
#[macro_export]
macro_rules! m { () => {} }
macro_rules! private_macro { () => {} }
"#);
    assert!(symbol(&facts, "a").exported);
    assert!(!symbol(&facts, "b").exported);
    assert!(!symbol(&facts, "c").exported);
    assert!(symbol(&facts, "S").exported);
    assert!(!symbol(&facts, "T").exported);
    assert!(!symbol(&facts, "U").exported);
    assert!(symbol(&facts, "m").exported);
    assert!(!symbol(&facts, "private_macro").exported);
}

#[test]
fn test_markers_and_cfg_test_modules_set_is_test() {
    let facts = rs(r#"
#[test]
fn plain_test() {}
#[tokio::test(flavor = "multi_thread")]
async fn async_test() {}
#[cfg(test)]
mod tests {
    fn helper_inside() {}
    #[test]
    fn nested_test() {}
    struct Fixture;
}
fn product() {}
"#);
    assert!(symbol(&facts, "plain_test").is_test);
    assert!(symbol(&facts, "async_test").is_test);
    assert!(symbol(&facts, "helper_inside").is_test);
    assert!(symbol(&facts, "nested_test").is_test);
    assert!(symbol(&facts, "Fixture").is_test);
    assert!(!symbol(&facts, "product").is_test);
}

#[test]
fn params_and_return_type_have_references_stripped() {
    let facts = rs(r#"
pub fn run(mut req: Req, flag: &'static str, items: Vec<u8>) -> Result<&'static mut Vec<u8>, &'a dyn Error> {
}
impl S {
    fn m(&self, x: u32) -> &T { todo!() }
}
"#);
    let run = symbol(&facts, "run");
    let params: Vec<(&str, Option<&str>)> = run
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.type_text.as_deref()))
        .collect();
    assert_eq!(
        params,
        vec![
            ("req", Some("Req")),
            ("flag", Some("&'static str")),
            ("items", Some("Vec<u8>")),
        ]
    );
    assert_eq!(
        run.return_type.as_deref(),
        Some("Result<Vec<u8>, dyn Error>")
    );
    assert_eq!(
        run.signature,
        "pub fn run(mut req: Req, flag: &'static str, items: Vec<u8>) -> Result<&'static mut Vec<u8>, &'a dyn Error>"
    );
    let m = method(&facts, "S", "m");
    assert_eq!(m.params.len(), 1);
    assert_eq!(m.params[0].name, "x");
    assert_eq!(m.params[0].type_text.as_deref(), Some("u32"));
    assert_eq!(m.return_type.as_deref(), Some("T"));
}

#[test]
fn items_kinds_signatures_and_struct_fields() {
    let facts = rs(r#"
pub struct Point<T> {
    pub x: T,
    y: Vec<u8>,
}
enum Color { Red, Blue }
trait Show { fn show(&self); }
type Map = std::collections::HashMap<String, u32>;
pub const MAX: usize = 4;
static COUNT: u32 = 0;
macro_rules! pick { ($x:expr) => { $x } }
"#);
    let point = symbol(&facts, "Point");
    assert_eq!(point.kind, GraphSymbolKind::Struct);
    assert_eq!(point.signature, "pub struct Point<T>");
    assert_eq!(symbol(&facts, "Color").kind, GraphSymbolKind::Enum);
    assert_eq!(symbol(&facts, "Show").kind, GraphSymbolKind::Trait);
    let map = symbol(&facts, "Map");
    assert_eq!(map.kind, GraphSymbolKind::TypeAlias);
    assert!(
        map.signature
            .starts_with("type Map = std::collections::HashMap")
    );
    let max = symbol(&facts, "MAX");
    assert_eq!(max.kind, GraphSymbolKind::Constant);
    assert_eq!(max.signature, "pub const MAX: usize");
    let count = symbol(&facts, "COUNT");
    assert_eq!(count.kind, GraphSymbolKind::Constant);
    assert_eq!(count.signature, "static COUNT: u32");
    let pick = symbol(&facts, "pick");
    assert_eq!(pick.kind, GraphSymbolKind::Macro);
    assert_eq!(pick.signature, "macro_rules! pick");

    let fields: Vec<(&str, &str, &str)> = facts
        .fields
        .iter()
        .map(|f| (f.owner.as_str(), f.name.as_str(), f.type_text.as_str()))
        .collect();
    assert_eq!(fields, vec![("Point", "x", "T"), ("Point", "y", "Vec<u8>")]);
}

#[test]
fn use_trees_aliases_globs_and_pub_use() {
    let facts = rs(r#"
use crate::graph::{Graph, Node as N, *};
use crate::foo::Bar as B;
pub use a::b;
use super::tools::{self, run};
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
            ("crate::graph", "Graph", "Graph", false),
            ("crate::graph", "Node", "N", false),
            ("crate::graph", "*", "*", false),
            ("crate::foo", "Bar", "B", false),
            ("a", "b", "b", true),
            ("super::tools", "self", "tools", false),
            ("super::tools", "run", "run", false),
        ]
    );
    assert_eq!(facts.imports[0].line, 2);
    assert_eq!(facts.imports[4].line, 4);
}

#[test]
fn calls_inside_macro_token_trees_are_found() {
    let facts = rs(r#"
fn f(x: Foo) {
    format!("{}", x.name());
    vec![a::b(1, x.y())];
    tokio::select! { _ = fut.await => { go(); } }
    assert_eq!(fa(), 1);
    some_macro!(if (a) { b.c(); } else { match (d) {} });
}
"#);
    let names: Vec<&str> = facts.calls.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"name"));
    assert!(names.contains(&"b"));
    assert!(names.contains(&"y"));
    assert!(names.contains(&"go"));
    assert!(names.contains(&"c"));
    assert!(names.contains(&"fa"));
    assert!(!names.contains(&"if"));
    assert!(!names.contains(&"match"));
    assert!(!names.contains(&"format"));

    let b = facts.calls.iter().find(|c| c.name == "b").unwrap();
    assert_eq!(b.callee, Callee::Path("a".to_string()));
    assert_eq!(b.args, vec!["1".to_string(), "x.y()".to_string()]);
    assert_eq!(b.snippet, "a::b(1, x.y())");

    let name = facts.calls.iter().find(|c| c.name == "name").unwrap();
    assert_eq!(
        name.callee,
        Callee::Method(Receiver::Local {
            name: "x".to_string(),
            type_text: Some("Foo".to_string()),
            fields: vec![],
        })
    );
    assert_eq!(name.enclosing, Some(0));
    assert_eq!(name.snippet, "x.name()");
}

#[test]
fn receivers_resolve_from_nearest_typed_binding_in_block_scope() {
    let facts = rs(r#"
fn f(p: Foo) {
    let a: Bar = make();
    let b = Baz::new();
    let c = Qux::default();
    let d = Widget { x: 1 };
    let e = Other::from(1);
    a.m(); b.m(); c.m(); d.m(); e.m();
    {
        let a: Scoped = make();
        a.m();
    }
    a.m();
    p.m();
    (x + y).m();
    arr[0].m();
}
impl S {
    fn g(&self) {
        self.m();
        self.a.b.m();
    }
}
"#);
    let calls: Vec<&windagent_codegraph::facts::CallFacts> =
        facts.calls.iter().filter(|c| c.name == "m").collect();
    let expected = [
        ("a", Some("Bar")),
        ("b", Some("Baz")),
        ("c", Some("Qux")),
        ("d", Some("Widget")),
        ("e", None),
        ("a", Some("Scoped")),
        ("a", Some("Bar")),
        ("p", Some("Foo")),
    ];
    for (call, (name, ty)) in calls.iter().take(8).zip(expected) {
        assert_eq!(
            call.callee,
            Callee::Method(Receiver::Local {
                name: name.to_string(),
                type_text: ty.map(str::to_string),
                fields: vec![],
            }),
            "call at line {}",
            call.line
        );
    }
    assert_eq!(calls[8].callee, Callee::Method(Receiver::Other));
    assert_eq!(calls[9].callee, Callee::Method(Receiver::Other));
    assert_eq!(calls[10].callee, Callee::Method(Receiver::SelfValue));
    assert_eq!(
        calls[11].callee,
        Callee::Method(Receiver::SelfField(vec!["a".to_string(), "b".to_string()]))
    );
}

#[test]
fn call_result_chains_through_try_and_await() {
    let facts = rs(r#"
fn f() {
    let a = one().two()?;
    let b = three()?.await.four().await;
}
"#);
    let names: Vec<&str> = facts.calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["one", "two", "three", "four"]);
    let one = &facts.calls[0];
    let two = &facts.calls[1];
    let three = &facts.calls[2];
    let four = &facts.calls[3];
    assert_eq!(one.callee, Callee::Bare);
    assert_eq!(two.callee, Callee::Method(Receiver::CallResult(0)));
    assert_eq!(one.bound_to, None);
    assert_eq!(two.bound_to.as_deref(), Some("a"));
    assert!(!one.awaited);
    assert_eq!(three.callee, Callee::Bare);
    assert!(three.awaited);
    assert_eq!(four.callee, Callee::Method(Receiver::CallResult(2)));
    assert!(four.awaited);
    assert_eq!(three.bound_to, None);
    assert_eq!(four.bound_to.as_deref(), Some("b"));
}

#[test]
fn control_frames_cover_if_let_loops_match_closure_and_spawn() {
    let facts = rs(r#"
fn f(v: Option<u32>, z: bool) {
    if let Some(q) = v { q.run(); } else if z { w(); } else { e(); }
    while cond() { body(); }
    for item in items() { each(item); }
    loop { forever(); }
    match v { Some(a) => a.go(), _ => { fallback(); } }
    let c = |x: Foo| x.hit();
    tokio::spawn(async move { work().await; });
    let r = maybe()?;
}
"#);
    let call = |name: &str| {
        facts
            .calls
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no call {name}"))
    };
    let frames = |name: &str| -> Vec<(GraphControlKind, String)> {
        call(name)
            .control
            .iter()
            .map(|c| (c.kind, c.label.clone()))
            .collect()
    };
    assert_eq!(
        frames("run"),
        vec![(GraphControlKind::If, "let Some(q) = v".to_string())]
    );
    let cond_frame = (GraphControlKind::If, "let Some(q) = v".to_string());
    let else_frame = (GraphControlKind::Else, String::new());
    let if_z = (GraphControlKind::If, "z".to_string());
    assert_eq!(
        frames("w"),
        vec![cond_frame.clone(), else_frame.clone(), if_z.clone()]
    );
    assert_eq!(
        frames("e"),
        vec![
            cond_frame,
            else_frame,
            if_z,
            (GraphControlKind::Else, String::new())
        ]
    );
    assert!(frames("cond").is_empty());
    assert_eq!(
        frames("body"),
        vec![(GraphControlKind::Loop, "cond()".to_string())]
    );
    assert_eq!(
        frames("each"),
        vec![(GraphControlKind::Loop, "items()".to_string())]
    );
    assert_eq!(
        frames("forever"),
        vec![(GraphControlKind::Loop, String::new())]
    );
    assert_eq!(
        frames("go"),
        vec![(GraphControlKind::MatchArm, "Some(a)".to_string())]
    );
    assert_eq!(
        frames("hit"),
        vec![(GraphControlKind::Closure, "|x: Foo|".to_string())]
    );
    assert_eq!(
        frames("fallback"),
        vec![(GraphControlKind::MatchArm, "_".to_string())]
    );
    assert_eq!(
        frames("work"),
        vec![
            (GraphControlKind::Spawn, "tokio::spawn".to_string()),
            (GraphControlKind::Closure, "async".to_string())
        ]
    );
    assert!(call("work").awaited);
    assert!(frames("maybe").is_empty(), "? is not a control frame");
    assert_eq!(call("maybe").bound_to.as_deref(), Some("r"));
}

#[test]
fn args_snippets_bound_to_and_limits_are_applied() {
    let long = "x".repeat(200);
    let src = format!(
        r#"
fn setup(cfg: Config) {{}}
fn f() {{
    let (a, b) = pair();
    let x = make()?;
    y = assign_me();
    setup(Config {{ password: "hunter2", host: "localhost" }});
    setup(very_long({long}));
    return fetch();
}}
"#
    );
    let facts = rs(&src);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    assert_eq!(call("pair").bound_to.as_deref(), Some("(a, b)"));
    assert_eq!(call("make").bound_to.as_deref(), Some("x"));
    assert_eq!(call("assign_me").bound_to.as_deref(), Some("y"));
    assert_eq!(call("fetch").bound_to.as_deref(), Some("return"));

    let setups: Vec<_> = facts.calls.iter().filter(|c| c.name == "setup").collect();
    let secret = setups[0];
    assert!(secret.args[0].contains(r#"password: "…""#));
    assert!(!secret.snippet.contains("hunter2"));
    assert!(!secret.args[0].contains("hunter2"));
    assert!(secret.snippet.contains("host: \"localhost\""));

    let long_call = setups[1];
    assert_eq!(long_call.args[0].chars().count(), 80);
    assert!(long_call.snippet.chars().count() <= 120);
    assert!(long_call.snippet.starts_with("setup(very_long("));
}

#[test]
fn channels_cover_tauri_commands_constants_handlers_and_events() {
    let facts = rs(r#"
#[tauri::command]
fn greet(name: String) -> String { name }
pub const RPC_OPEN: &str = "workspace/open";
const NOT_A_CHANNEL: &str = "plain";
fn setup(router: &mut Router) {
    router.register(RPC_OPEN, "cap", |ctx, p| Box::pin(open(ctx, p)));
    router.register_detailed(OTHER, "x", |ctx, p| Box::pin(handle_it(ctx, p)));
    app.emit("session/done", 1);
    window.listen("session/event", cb);
}
"#);
    let got: Vec<(ChannelRole, &str, Option<&str>)> = facts
        .channels
        .iter()
        .map(|c| (c.role, c.channel.as_str(), c.symbol.as_deref()))
        .collect();
    assert_eq!(
        got,
        vec![
            (ChannelRole::Handler, "greet", Some("greet")),
            (ChannelRole::Name, "workspace/open", Some("RPC_OPEN")),
            (ChannelRole::Handler, "RPC_OPEN", Some("open")),
            (ChannelRole::Handler, "OTHER", Some("handle_it")),
            (ChannelRole::Emit, "session/done", None),
            (ChannelRole::Subscribe, "session/event", None),
        ]
    );
    let register = facts
        .channels
        .iter()
        .find(|c| c.channel == "RPC_OPEN")
        .unwrap();
    assert_eq!(register.enclosing, Some(3));
    assert!(register.snippet.starts_with("router.register(RPC_OPEN"));
    assert_eq!(register.line, 7);
}

#[test]
fn path_hash_lines_and_language_mapping() {
    let facts = extract("src\\a.rs", GraphLanguage::Rust, "abc");
    assert_eq!(facts.path, "src/a.rs");
    assert_eq!(
        facts.content_hash,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(facts.lines, 1);
    assert!(facts.partial);

    assert_eq!(language_of("a/b.rs"), Some(GraphLanguage::Rust));
    assert_eq!(language_of("a/b.ts"), Some(GraphLanguage::Typescript));
    assert_eq!(language_of("a/b.mts"), Some(GraphLanguage::Typescript));
    assert_eq!(language_of("a/b.tsx"), Some(GraphLanguage::Tsx));
    assert_eq!(language_of("a/b.jsx"), Some(GraphLanguage::Javascript));
    assert_eq!(language_of("a/b.pyi"), Some(GraphLanguage::Python));
    assert_eq!(language_of("a/b.md"), None);
    assert_eq!(language_of("Makefile"), None);
}

#[test]
fn edge_cases_broken_empty_crlf_and_vietnamese() {
    let empty = rs("");
    assert_eq!(empty.lines, 0);
    assert!(!empty.partial);
    assert!(empty.symbols.is_empty() && empty.calls.is_empty());

    let broken = rs("pub fn ok() {}\nfn broken( {\n");
    assert!(broken.partial);
    assert!(broken.symbols.iter().any(|s| s.name == "ok"));

    // Git checks fixtures out with LF, so the CRLF is made here.
    let crlf = include_str!("fixtures/extract/crlf.rs").replace('\n', "\r\n");
    let facts = rs(&crlf);
    assert!(!facts.partial);
    assert_eq!(facts.lines, 5);
    let chao = symbol(&facts, "chao");
    assert_eq!(chao.start_line, 2);
    assert_eq!(chao.end_line, 5);
    assert_eq!(chao.signature, "pub fn chao() -> String");
    let to_string = facts.calls.iter().find(|c| c.name == "to_string").unwrap();
    assert_eq!(to_string.line, 4);
    assert_eq!(to_string.snippet, "ten.to_string()");

    // The column counts UTF-8 bytes: `é` is two bytes.
    let vi = rs("fn f() {\n    let s = \"é\"; go();\n}\n");
    let go = vi.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!((go.line, go.column), (2, 19));

    let long = "tiếng Việt ".repeat(20);
    let clipped = rs(&format!("fn f() {{ log(\"{long}\"); }}\n"));
    let log = clipped.calls.iter().find(|c| c.name == "log").unwrap();
    assert_eq!(log.args[0].chars().count(), 80);
    assert!(log.snippet.chars().count() <= 120);
    assert!(clipped.symbols.iter().any(|s| s.name == "f"));
}

#[test]
fn files_over_two_megabytes_are_skipped() {
    let mut src = String::from("pub fn x() {}\n");
    src.push_str(&" ".repeat(2 * 1024 * 1024));
    let facts = rs(&src);
    assert!(facts.partial);
    assert!(facts.symbols.is_empty());
    assert!(facts.calls.is_empty());
    assert_eq!(facts.content_hash.len(), 64);
}

#[test]
fn deeply_nested_blocks_do_not_overflow_the_stack() {
    const DEPTH: usize = 1000;
    let mut src = String::from("fn f() {");
    for _ in 0..DEPTH {
        src.push_str("loop {");
    }
    src.push_str("go();");
    for _ in 0..DEPTH {
        src.push('}');
    }
    src.push('}');
    let facts = rs(&src);
    assert!(!facts.partial);
    let go = facts.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!(go.control.len(), DEPTH);
    assert!(go.control.iter().all(|c| c.kind == GraphControlKind::Loop));
    assert_eq!(go.enclosing, Some(0));
}

#[test]
fn if_condition_call_has_no_if_frame() {
    let facts = rs(r#"
fn f(a: bool) {
    if check(a) { inside(); } else { other(); }
}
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
    assert_eq!(
        call("other")
            .control
            .iter()
            .map(|c| c.kind)
            .collect::<Vec<_>>(),
        vec![GraphControlKind::If, GraphControlKind::Else]
    );
}

#[test]
fn arc_box_and_rc_new_use_the_inner_type_for_bindings() {
    let facts = rs(r#"
fn f() {
    let a = Arc::new(Data::new());
    let b = Box::new(Data::default());
    let c = Rc::new(Data { x: 1 });
    a.run(); b.run(); c.run();
}
"#);
    for receiver in ["a", "b", "c"] {
        let call = facts
            .calls
            .iter()
            .find(|c| c.name == "run" && c.snippet.starts_with(receiver))
            .unwrap();
        assert_eq!(
            call.callee,
            Callee::Method(Receiver::Local {
                name: receiver.to_string(),
                type_text: Some("Data".to_string()),
                fields: vec![],
            }),
            "{receiver}"
        );
    }
}

#[test]
fn register_detailed_accepts_a_bare_handler_function() {
    let facts = rs(r#"
fn worker_stop() {}
fn setup(router: &mut Router) {
    router.register_detailed(ORCH_WORKER_STOP, "orch", worker_stop);
    router.register(RPC_OPEN, "cap", open);
    router.register(windagent_protocol::v3::SESSION_STEER, "session", steer);
}
"#);
    let got: Vec<(ChannelRole, &str, Option<&str>)> = facts
        .channels
        .iter()
        .map(|c| (c.role, c.channel.as_str(), c.symbol.as_deref()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                ChannelRole::Handler,
                "ORCH_WORKER_STOP",
                Some("worker_stop")
            ),
            (ChannelRole::Handler, "RPC_OPEN", Some("open")),
            (ChannelRole::Handler, "SESSION_STEER", Some("steer")),
        ]
    );
}

#[test]
fn snippets_keep_the_try_and_await_operators() {
    let facts = rs(r#"
fn f() {
    let a = one()?;
    let b = two().await?;
    let c = three()?.await;
}
"#);
    let snippet = |name: &str| {
        facts
            .calls
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .snippet
            .clone()
    };
    assert_eq!(snippet("one"), "one()?");
    assert_eq!(snippet("two"), "two().await?");
    assert_eq!(snippet("three"), "three()?.await");
}

#[test]
fn shadowed_marks_plain_locals_but_not_symbols_or_methods() {
    let facts = rs(r#"
fn run() {}
fn pair() -> (u8, u8) { (0, 0) }
fn f(param: u8) {
    param();
    let (run, _other) = pair();
    run();
    fn inner() {}
    inner();
    let c = |run: u8| run();
    let d = |go: u8| go.abs();
    let _ = d;
}
fn h((a, b): (u8, u8)) {
    a();
    let _ = b;
}
"#);
    let call = |line: u32, name: &str| {
        facts
            .calls
            .iter()
            .find(|c| c.line == line && c.name == name)
            .unwrap_or_else(|| panic!("no call {name} at {line}"))
    };
    assert!(call(5, "param").shadowed);
    assert!(!call(6, "pair").shadowed);
    assert!(call(7, "run").shadowed);
    assert!(!call(9, "inner").shadowed, "nested function is a symbol");
    assert!(call(10, "run").shadowed, "closure parameter shadows");
    assert!(!call(11, "abs").shadowed, "method callee is not bare");
    assert!(call(15, "a").shadowed, "destructured parameter shadows");
}

#[test]
fn calls_inside_macros_keep_keyword_like_names() {
    let facts = rs(r#"
fn outer(&self) {
    println!("{}", crate::text::render(1));
    assert_eq!(super::count(), Config::default().size());
    vec![raw("1"), Finding { ..raw("2") }];
    assert!(self.ready());
}
"#);
    let calls: Vec<(&str, String)> = facts
        .calls
        .iter()
        .map(|call| {
            let callee = match &call.callee {
                Callee::Path(path) => path.clone(),
                Callee::Method(Receiver::SelfValue) => "self".to_string(),
                other => format!("{other:?}"),
            };
            (call.name.as_str(), callee)
        })
        .collect();
    for wanted in [
        ("render", "crate::text"),
        ("count", "super"),
        ("default", "Config"),
        ("raw", "Bare"),
        ("ready", "self"),
    ] {
        assert!(
            calls
                .iter()
                .any(|(name, callee)| (*name, callee.as_str()) == wanted),
            "{wanted:?} not in {calls:?}"
        );
    }
    assert_eq!(calls.iter().filter(|(name, _)| *name == "raw").count(), 2);
}

#[test]
fn an_explicit_self_type_is_no_parameter() {
    let facts = rs("impl A { fn run(self: &Arc<Self>, id: u8) {} }");
    let names: Vec<_> = symbol(&facts, "run")
        .params
        .iter()
        .map(|param| param.name.as_str())
        .collect();
    assert_eq!(names, ["id"]);
}
