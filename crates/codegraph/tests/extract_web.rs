use windagent_codegraph::extract::extract;
use windagent_codegraph::facts::{Callee, ChannelRole, FileFacts, Receiver, SymbolFacts};
use windagent_protocol::v3::{GraphControlKind, GraphLanguage, GraphSymbolKind};

fn ts(src: &str) -> FileFacts {
    extract("src/app.ts", GraphLanguage::Typescript, src)
}

fn tsx(src: &str) -> FileFacts {
    extract("src/app.tsx", GraphLanguage::Tsx, src)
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
fn functions_arrows_and_components() {
    let facts = tsx(r#"
export function plain(a: string): number { return 1; }
function local() {}
export const arrow = async (x: Foo): Promise<void> => { await x.run(); };
const Comp = (p: Props) => <div>{p.x}</div>;
const Upper = (p: Props) => { return make(p); };
export default function () {}
"#);
    let plain = symbol(&facts, "plain");
    assert_eq!(plain.kind, GraphSymbolKind::Function);
    assert!(plain.exported);
    assert_eq!(plain.signature, "function plain(a: string): number");
    assert_eq!(plain.return_type.as_deref(), Some("number"));
    assert_eq!(plain.params[0].name, "a");
    assert_eq!(plain.params[0].type_text.as_deref(), Some("string"));

    assert_eq!(symbol(&facts, "local").kind, GraphSymbolKind::Function);
    assert!(!symbol(&facts, "local").exported);

    let arrow = symbol(&facts, "arrow");
    assert_eq!(arrow.kind, GraphSymbolKind::Function);
    assert!(arrow.exported);
    assert_eq!(arrow.params[0].type_text.as_deref(), Some("Foo"));
    assert_eq!(arrow.return_type.as_deref(), Some("Promise<void>"));
    assert_eq!(arrow.signature, "arrow = async (x: Foo): Promise<void> =>");
    let run = facts.calls.iter().find(|c| c.name == "run").unwrap();
    assert!(run.awaited);
    assert_eq!(
        run.callee,
        Callee::Method(Receiver::Local {
            name: "x".to_string(),
            type_text: Some("Foo".to_string()),
            fields: vec![],
        })
    );
    assert_eq!(run.enclosing, Some(arrow_index(&facts)));

    assert_eq!(symbol(&facts, "Comp").kind, GraphSymbolKind::Component);
    assert!(!symbol(&facts, "Comp").exported);
    assert_eq!(symbol(&facts, "Upper").kind, GraphSymbolKind::Function);
    let default = symbol(&facts, "default");
    assert_eq!(default.kind, GraphSymbolKind::Function);
    assert!(default.exported);
}

fn arrow_index(facts: &FileFacts) -> u32 {
    facts
        .symbols
        .iter()
        .position(|s| s.name == "arrow")
        .unwrap() as u32
}

#[test]
fn classes_methods_and_fields() {
    let facts = ts(r#"
export class Cls extends Base {
  private f: number = 1;
  g = new Other();
  h = async (a: Foo) => { await a.call("a/b", {}); };
  constructor(private s: string) { super(); }
  m(a: Foo): void { a.go(); }
  private hidden() {}
  static build(): Cls { return new Cls(); }
}
class Local { constructor() {} }
"#);
    let cls = symbol(&facts, "Cls");
    assert_eq!(cls.kind, GraphSymbolKind::Class);
    assert!(cls.exported);
    assert_eq!(cls.signature, "class Cls extends Base");
    assert_eq!(symbol(&facts, "Local").kind, GraphSymbolKind::Class);
    assert!(!symbol(&facts, "Local").exported);

    let h = method(&facts, "Cls", "h");
    assert_eq!(h.kind, GraphSymbolKind::Method);
    assert!(h.exported);
    assert_eq!(h.params[0].name, "a");
    assert_eq!(h.params[0].type_text.as_deref(), Some("Foo"));
    let m = method(&facts, "Cls", "m");
    assert_eq!(m.return_type.as_deref(), Some("void"));
    assert_eq!(m.signature, "m(a: Foo): void");
    let hidden = method(&facts, "Cls", "hidden");
    assert!(!hidden.exported);
    let build = method(&facts, "Cls", "build");
    assert_eq!(build.return_type.as_deref(), Some("Cls"));
    let ctor = method(&facts, "Cls", "constructor");
    assert_eq!(ctor.params[0].name, "s");
    assert_eq!(ctor.params[0].type_text.as_deref(), Some("string"));
    assert_eq!(
        method(&facts, "Local", "constructor").kind,
        GraphSymbolKind::Method
    );

    let fields: Vec<(&str, &str, &str)> = facts
        .fields
        .iter()
        .map(|f| (f.owner.as_str(), f.name.as_str(), f.type_text.as_str()))
        .collect();
    assert_eq!(fields, vec![("Cls", "f", "number"), ("Cls", "g", "Other")]);
}

#[test]
fn interfaces_type_aliases_and_enums() {
    let facts = ts(r#"
export interface Props {
  title: string;
  count?: number;
  onClick: (e: Event) => void;
  run(a: number): void;
}
type Alias = { a: number };
export enum Color { Red, Blue }
"#);
    let props = symbol(&facts, "Props");
    assert_eq!(props.kind, GraphSymbolKind::Interface);
    assert!(props.exported);
    let run = method(&facts, "Props", "run");
    assert_eq!(run.kind, GraphSymbolKind::Method);
    assert_eq!(run.params[0].name, "a");
    assert_eq!(run.return_type.as_deref(), Some("void"));
    assert!(run.exported);
    let fields: Vec<(&str, &str, &str)> = facts
        .fields
        .iter()
        .map(|f| (f.owner.as_str(), f.name.as_str(), f.type_text.as_str()))
        .collect();
    assert_eq!(
        fields,
        vec![
            ("Props", "title", "string"),
            ("Props", "count", "number"),
            ("Props", "onClick", "(e: Event) => void"),
        ]
    );
    assert_eq!(symbol(&facts, "Alias").kind, GraphSymbolKind::TypeAlias);
    assert!(!symbol(&facts, "Alias").exported);
    assert_eq!(symbol(&facts, "Color").kind, GraphSymbolKind::Enum);
    assert!(symbol(&facts, "Color").exported);
}

#[test]
fn imports_reexports_and_dynamic_import() {
    let facts = ts(r#"
import def, { a, b as c } from "./mod";
import * as ns from "pkg";
import type { T } from "types";
import "./side";
export { x, y as z } from "./re";
export * from "./all";
export * as star from "./s";
const mod = await import("./dyn");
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
            ("./mod", "default", "def", false),
            ("./mod", "a", "a", false),
            ("./mod", "b", "c", false),
            ("pkg", "*", "ns", false),
            ("types", "T", "T", false),
            ("./re", "x", "x", true),
            ("./re", "y", "z", true),
            ("./all", "*", "*", true),
            ("./s", "*", "star", true),
            ("./dyn", "*", "*", false),
        ]
    );
    assert_eq!(facts.imports[0].line, 2);
    assert!(facts.calls.is_empty(), "dynamic import is not a call");
}

#[test]
fn local_and_default_exports_mark_symbols_exported() {
    let facts = ts(r#"
function a() {}
class B {}
const C = () => 1;
export { a, B };
export default C;
"#);
    assert!(symbol(&facts, "a").exported);
    assert!(symbol(&facts, "B").exported);
    assert!(symbol(&facts, "C").exported);

    let default_arrow = ts("export default () => 1;\n");
    let default = symbol(&default_arrow, "default");
    assert_eq!(default.kind, GraphSymbolKind::Function);
    assert!(default.exported);
    assert!(default.signature.starts_with("export default"));

    let default_fn = ts("function hidden() {}\nexport default hidden;\n");
    assert!(symbol(&default_fn, "hidden").exported);
}

#[test]
fn jsx_elements_become_jsx_calls() {
    let facts = tsx(r#"
export function List({ items }: Props) {
  const go = () => <Foo.Bar count={items.length} />;
  return <div><Item onClick={go} /><lower /></div>;
}
"#);
    let jsx: Vec<&windagent_codegraph::facts::CallFacts> = facts
        .calls
        .iter()
        .filter(|c| matches!(c.callee, Callee::Jsx))
        .collect();
    assert_eq!(jsx.len(), 2);
    let bar = jsx.iter().find(|c| c.name == "Bar").unwrap();
    assert_eq!(bar.callee, Callee::Jsx);
    assert_eq!(bar.args, vec!["count={items.length}".to_string()]);
    assert_eq!(bar.snippet, "<Foo.Bar count={items.length} />");
    assert_eq!(bar.line, 3);
    assert_eq!(
        bar.control.iter().map(|c| c.kind).collect::<Vec<_>>(),
        vec![GraphControlKind::Closure],
        "JSX inside a local arrow belongs to the closure"
    );
    let item = jsx.iter().find(|c| c.name == "Item").unwrap();
    assert_eq!(item.args, vec!["onClick={go}".to_string()]);
    assert_eq!(item.enclosing, bar.enclosing);
    assert_eq!(item.snippet, "<Item onClick={go} />");
    assert!(
        facts
            .calls
            .iter()
            .all(|c| c.name != "div" && c.name != "lower")
    );
}

#[test]
fn receivers_resolve_from_bindings_new_expressions_this_and_chains() {
    let facts = ts(r#"
function f(p: Foo) {
  const a: Bar = make();
  const b = new Bar();
  const c = getObj();
  a.m(); b.m(); c.m();
  { const a = new Scoped(); a.m(); }
  a.m();
  this.x.y.m();
  new Direct().m();
  arr[0].m();
  foo().bar();
}
"#);
    let m_calls: Vec<&windagent_codegraph::facts::CallFacts> =
        facts.calls.iter().filter(|c| c.name == "m").collect();
    let expected = [
        ("a", Some("Bar")),
        ("b", Some("Bar")),
        ("c", None),
        ("a", Some("Scoped")),
        ("a", Some("Bar")),
    ];
    for (call, (name, ty)) in m_calls.iter().take(5).zip(expected) {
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
    assert_eq!(
        m_calls[5].callee,
        Callee::Method(Receiver::SelfField(vec!["x".to_string(), "y".to_string()]))
    );
    assert_eq!(m_calls[6].callee, Callee::Method(Receiver::Other));
    assert_eq!(m_calls[7].callee, Callee::Method(Receiver::Other));
    let bar = facts.calls.iter().find(|c| c.name == "bar").unwrap();
    let foo_index = facts.calls.iter().position(|c| c.name == "foo").unwrap() as u32;
    assert_eq!(bar.name, "bar");
    assert_eq!(bar.callee, Callee::Method(Receiver::CallResult(foo_index)));
}

#[test]
fn awaited_and_bound_to_for_destructuring_assignment_return_and_arrow() {
    let facts = ts(r#"
async function f() {
  const { a } = await callMe();
  let x = foo();
  y = bar();
  return baz();
  const fn = async () => await inner();
}
"#);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    assert!(call("callMe").awaited);
    assert_eq!(call("callMe").bound_to.as_deref(), Some("{ a }"));
    assert_eq!(call("foo").bound_to.as_deref(), Some("x"));
    assert_eq!(call("bar").bound_to.as_deref(), Some("y"));
    assert_eq!(call("baz").bound_to.as_deref(), Some("return"));
    let inner = call("inner");
    assert!(inner.awaited);
    assert_eq!(inner.bound_to.as_deref(), Some("return"));
    let f_index = facts.symbols.iter().position(|s| s.name == "f").unwrap() as u32;
    assert_eq!(inner.enclosing, Some(f_index), "local arrow belongs to f");
    assert_eq!(
        inner.control.iter().map(|c| c.kind).collect::<Vec<_>>(),
        vec![GraphControlKind::Closure]
    );
}

#[test]
fn control_frames_for_if_loops_try_catch_switch_and_closures() {
    let facts = ts(r#"
function f(a: Foo, items: It[]) {
  if (a.ok()) { yes(); } else { nope(); }
  for (const it of items) { it.run(); }
  while (cond()) { w(); }
  try { t(); } catch (e) { log(e); }
  switch (a.kind) { case 1: one(); break; default: other(); }
  const g = () => inner();
}
"#);
    let call = |name: &str| facts.calls.iter().find(|c| c.name == name).unwrap();
    let frames = |name: &str| -> Vec<(GraphControlKind, String)> {
        call(name)
            .control
            .iter()
            .map(|c| (c.kind, c.label.clone()))
            .collect()
    };
    assert!(frames("ok").is_empty(), "the if condition always runs");
    assert_eq!(
        frames("yes"),
        vec![(GraphControlKind::If, "(a.ok())".to_string())]
    );
    assert_eq!(
        frames("nope"),
        vec![
            (GraphControlKind::If, "(a.ok())".to_string()),
            (GraphControlKind::Else, String::new())
        ]
    );
    assert_eq!(
        frames("run"),
        vec![(GraphControlKind::Loop, "it of items".to_string())]
    );
    assert!(frames("cond").is_empty());
    assert_eq!(
        frames("w"),
        vec![(GraphControlKind::Loop, "(cond())".to_string())]
    );
    assert_eq!(frames("t"), vec![(GraphControlKind::Try, String::new())]);
    assert_eq!(
        frames("log"),
        vec![(GraphControlKind::Catch, "e".to_string())]
    );
    assert_eq!(
        frames("one"),
        vec![(GraphControlKind::MatchArm, "1".to_string())]
    );
    assert_eq!(
        frames("other"),
        vec![(GraphControlKind::MatchArm, "default".to_string())]
    );
    assert_eq!(
        frames("inner"),
        vec![(GraphControlKind::Closure, "()".to_string())]
    );
    let f_index = facts.symbols.iter().position(|s| s.name == "f").unwrap() as u32;
    assert_eq!(call("inner").enclosing, Some(f_index));
}

#[test]
fn channels_for_call_invoke_emit_and_listen() {
    let facts = ts(r#"
function ui() {
  host.call("workspace/open", {});
  host.call("plain", {});
  invoke("greet");
  listen<unknown>("windagent://open-manager", cb);
  host.emit("session/done", 1);
  host.listen("session/event", cb);
  emit(`template/${name}`);
  call("has space");
}
"#);
    let got: Vec<(ChannelRole, &str, bool)> = facts
        .channels
        .iter()
        .map(|c| (c.role, c.channel.as_str(), c.enclosing.is_some()))
        .collect();
    assert_eq!(
        got,
        vec![
            (ChannelRole::Request, "workspace/open", true),
            (ChannelRole::Request, "greet", true),
            (ChannelRole::Subscribe, "windagent://open-manager", true),
            (ChannelRole::Emit, "session/done", true),
            (ChannelRole::Subscribe, "session/event", true),
        ]
    );
    let u = &facts.channels[0];
    assert_eq!(u.line, 3);
    assert_eq!(u.snippet, "host.call(\"workspace/open\", {})");
}

#[test]
fn tsx_fixture_broken_empty_crlf_and_vietnamese_edges() {
    let sample = include_str!("fixtures/extract/sample.tsx");
    let facts = tsx(sample);
    assert!(!facts.partial);
    let panel = symbol(&facts, "Panel");
    assert_eq!(panel.kind, GraphSymbolKind::Component);
    assert!(panel.exported);
    assert_eq!(panel.return_type.as_deref(), Some("JSX.Element"));
    let props = symbol(&facts, "Props");
    assert_eq!(props.kind, GraphSymbolKind::Interface);
    assert_eq!(facts.fields[0].name, "title");
    let imports: Vec<(&str, &str, &str)> = facts
        .imports
        .iter()
        .map(|i| (i.module.as_str(), i.imported.as_str(), i.local.as_str()))
        .collect();
    assert_eq!(
        imports,
        vec![
            ("react", "useState", "useState"),
            ("../ipc/host", "host", "host"),
        ]
    );
    let state = facts.calls.iter().find(|c| c.name == "useState").unwrap();
    assert_eq!(state.args, vec!["\"xin chào\"".to_string()]);
    let call = facts.calls.iter().find(|c| c.name == "call").unwrap();
    assert!(call.awaited);
    assert_eq!(call.bound_to.as_deref(), Some("res"));

    let empty = ts("");
    assert!(!empty.partial);
    assert_eq!(empty.lines, 0);
    assert!(empty.symbols.is_empty());

    let crlf = ts("export function a() {\r\n  const x = 1;\r\n  go();\r\n}\r\n");
    assert!(!crlf.partial);
    assert_eq!(crlf.lines, 4);
    let a = symbol(&crlf, "a");
    assert_eq!((a.start_line, a.end_line), (1, 4));
    assert_eq!(crlf.calls[0].name, "go");
    assert_eq!(crlf.calls[0].line, 3);

    let broken = extract(
        "src/broken.ts",
        GraphLanguage::Typescript,
        include_str!("fixtures/extract/broken.ts"),
    );
    assert!(broken.partial);

    let vi = ts("const s = \"é\"; go();\n");
    let go = vi.calls.iter().find(|c| c.name == "go").unwrap();
    assert_eq!((go.line, go.column), (1, 17));
}

#[test]
fn javascript_plain_syntax_and_utf8_clipping() {
    let facts = extract(
        "src/app.js",
        GraphLanguage::Javascript,
        r#"
export function greet(name) { return name.toUpperCase(); }
export default class Widget { render() { this.draw(); } }
const run = (cb) => { cb(); };
function useIt() { run(() => helper()); }
"#,
    );
    assert!(!facts.partial);
    let greet = symbol(&facts, "greet");
    assert_eq!(greet.kind, GraphSymbolKind::Function);
    assert!(greet.exported);
    assert_eq!(greet.params[0].name, "name");
    let widget = symbol(&facts, "Widget");
    assert_eq!(widget.kind, GraphSymbolKind::Class);
    assert!(widget.exported);
    assert_eq!(
        method(&facts, "Widget", "render").kind,
        GraphSymbolKind::Method
    );
    let draw = facts.calls.iter().find(|c| c.name == "draw").unwrap();
    assert_eq!(draw.callee, Callee::Method(Receiver::SelfValue));
    let helper = facts.calls.iter().find(|c| c.name == "helper").unwrap();
    let use_it = facts
        .symbols
        .iter()
        .position(|s| s.name == "useIt")
        .unwrap() as u32;
    assert_eq!(
        helper.enclosing,
        Some(use_it),
        "closures belong to their function"
    );
    assert_eq!(
        helper.control.iter().map(|c| c.kind).collect::<Vec<_>>(),
        vec![GraphControlKind::Closure]
    );

    let long = "tiếng Việt ".repeat(20);
    let clipped = extract(
        "src/clip.js",
        GraphLanguage::Javascript,
        &format!("function f() {{ log(\"{long}\"); }}\n"),
    );
    let log = clipped.calls.iter().find(|c| c.name == "log").unwrap();
    assert_eq!(log.args[0].chars().count(), 80);
    assert!(log.snippet.chars().count() <= 120);
    assert!(clipped.symbols.iter().any(|s| s.name == "f"));
}

#[test]
fn test_file_names_mark_ts_symbols_as_test() {
    let test = extract(
        "src/a.test.tsx",
        GraphLanguage::Tsx,
        "export function helper() {}\n",
    );
    assert!(symbol(&test, "helper").is_test);
    let spec = extract(
        "src/a.spec.ts",
        GraphLanguage::Typescript,
        "export function spec() {}\n",
    );
    assert!(symbol(&spec, "spec").is_test);
    let prod = ts("export function prod() {}\n");
    assert!(!symbol(&prod, "prod").is_test);
}

#[test]
fn shadowed_marks_locals_and_keeps_dynamic_imports_and_symbols() {
    let facts = tsx(r#"
import { call } from "./client";
function run() {}
function f(run: () => void) { run(); }
function g(obj: any) { const { call } = obj; call(); }
function h() { const run = 1; run(); }
function nested() { function inner() {} inner(); }
const arrow = () => {};
function usesArrow() { arrow(); }
async function dyn() { const { call } = await import("./client"); call(); }
function lazyComp() { const Lazy = lazy(() => import("./Comp")); return <Lazy />; }
function Cards() { const Card = makeCard(); return <Card />; }
function Card() { return <div />; }
"#);
    let call = |line: u32, name: &str| {
        facts
            .calls
            .iter()
            .find(|c| c.line == line && c.name == name)
            .unwrap_or_else(|| panic!("no call {name} at {line}"))
    };
    assert!(call(4, "run").shadowed, "parameter shadows import/function");
    assert!(call(5, "call").shadowed, "destructuring shadows import");
    assert!(call(6, "run").shadowed, "const in function shadows");
    assert!(!call(7, "inner").shadowed, "nested function is a symbol");
    assert!(!call(9, "arrow").shadowed, "module symbol is not shadowed");
    assert!(
        !call(10, "call").shadowed,
        "dynamic import destructuring is not shadowed"
    );
    assert!(
        !call(11, "Lazy").shadowed,
        "lazy dynamic import is not shadowed"
    );
    assert!(
        call(12, "Card").shadowed,
        "local const shadows the JSX component"
    );
}

#[test]
fn annotated_secret_defaults_are_redacted_in_signatures() {
    let facts = ts(r#"
function connect(password: string = "hunter2", host: string = "localhost") {}
"#);
    let connect = symbol(&facts, "connect");
    assert!(connect.signature.contains(r#"password: string = "…""#));
    assert!(connect.signature.contains(r#"host: string = "localhost""#));
    assert!(!connect.signature.contains("hunter2"));
}
