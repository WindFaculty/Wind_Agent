import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { affectedCrates, changedFiles } from "../scripts/affected";
import { type Config, type Crate, checkCycles, checkDependencies, matchPath, type ModuleGraph, shrinkBaseline } from "../scripts/arch/rules";
import { functionSizes, modulePath, productSources, rootReexports, rootReferences, stripRust, stripTests } from "../scripts/arch/rust-source";
import { checkTables } from "../scripts/arch/tables";
import { output, root } from "../scripts/arch/workspace";

const config = Bun.TOML.parse(await Bun.file(join(root, "arch.toml")).text()) as unknown as Config;
const rules: Config = { layer: config.layer, legacy: {} };
const crate = (path: string, internal: string[] = [], external: string[] = []): Crate => ({
  name: path.replace("crates/", "").replaceAll("/", "-"),
  path,
  internal,
  external,
});
const graph = (edges: Record<string, string[]>): ModuleGraph =>
  new Map(Object.entries(edges).map(([from, to]) => [from, new Set(to)]));
const names = (source: string, path: string[]) =>
  rootReferences(stripTests(stripRust(source)).text, path).map((reference) => reference.name);

const types = crate("crates/foundation/types");
const memoryApi = crate("crates/domains/memory/api", ["foundation-types"]);
const runApi = crate("crates/domains/run/api");
const runCore = crate("crates/domains/run/core", ["domains-run-api"]);
const codeApi = crate("crates/services/code/api");
const codeServer = crate("crates/services/code/server", ["services-code-api"]);
const base = [types, memoryApi, runApi, runCore, codeApi, codeServer];

test("a domain may use other domains' api, service api and foundation", () => {
  const core = crate("crates/domains/memory/core", ["domains-memory-api", "domains-run-api", "services-code-api", "foundation-types"]);
  expect(checkDependencies([...base, core], rules)).toEqual([]);
});

test("forbidden layer edges are reported with both crate names", () => {
  const cases: [Crate, string][] = [
    [crate("crates/domains/memory/core", ["domains-run-core"]), "domains-run-core"],
    [crate("crates/domains/memory/core", ["services-code-server"]), "services-code-server"],
    [crate("crates/foundation/db", ["domains-memory-api"]), "domains-memory-api"],
    [crate("crates/edge/rpc", ["domains-run-core"]), "domains-run-core"],
    [crate("crates/services/vm/server", ["services-code-api"]), "services-code-api"],
  ];
  for (const [added, target] of cases) {
    const errors = checkDependencies([...base, added], rules);
    expect(errors).toHaveLength(1);
    expect(errors[0]).toContain(`${added.name} -> ${target}`);
  }
});

test("only test code may use the real cores of other domains", () => {
  const core = (dev: string[]): Crate => ({ ...crate("crates/domains/memory/core", ["domains-run-core", "services-code-server"]), dev });
  expect(checkDependencies([...base, core(["domains-run-core", "services-code-server"])], rules)).toEqual([]);
  expect(checkDependencies([...base, core(["services-code-server"])], rules)).toHaveLength(1);
});

test("api crates stay free of heavy libraries and unknown paths are rejected", () => {
  expect(checkDependencies([crate("crates/domains/memory/api", [], ["serde", "rusqlite"])], rules)).toHaveLength(1);
  expect(checkDependencies([crate("crates/misc")], rules)[0]).toContain("không thuộc tầng nào");
});

test("legacy crates cannot gain dependencies, keep stale ones or be used by new crates", () => {
  const old = { ...rules, legacy: { "agent": ["policy"], "policy": [] } };
  const policy = crate("crates/policy");
  expect(checkDependencies([...base, crate("crates/agent", ["policy"]), policy], old)).toEqual([]);
  expect(checkDependencies([...base, crate("crates/agent", ["policy", "domains-run-core"]), policy], old)[0]).toContain("phụ thuộc mới");
  expect(checkDependencies([...base, crate("crates/agent", ["policy", "domains-run-api", "foundation-types"]), policy], old)).toEqual([]);
  expect(checkDependencies([...base, crate("crates/agent"), policy], old)[0]).toContain("không còn dùng");
  const domain = crate("crates/domains/memory/core", ["policy"]);
  expect(checkDependencies([...base, crate("crates/agent", ["policy"]), policy, domain], old)).toHaveLength(1);
});

test("an exception needs a reason and must still be in use", () => {
  const core = crate("crates/domains/memory/core", ["domains-run-core"]);
  const exception = { from: "domains-memory-core", to: "domains-run-core", reason: "chuyển tiếp BE5" };
  expect(checkDependencies([...base, core], { ...rules, exception: [exception] })).toEqual([]);
  expect(checkDependencies([...base, core], { ...rules, exception: [{ ...exception, reason: " " }] })).toHaveLength(2);
  expect(checkDependencies(base, { ...rules, exception: [exception] })[0]).toContain("ngoại lệ thừa");
});

test("path patterns capture one segment each", () => {
  expect(matchPath("crates/domains/{x}/api", "crates/domains/memory/api")).toEqual({ x: "memory" });
  expect(matchPath("crates/*", "crates/domains/memory")).toBeNull();
});

test("a new module cycle fails, a known one passes and the baseline only shrinks", () => {
  const now = new Map([["host", graph({ a: ["b"], b: ["a", "c"], c: ["b"] })]]);
  const baseline = { host: ["a -> b", "b -> a"] };
  const errors = checkCycles(now, baseline);
  expect(errors).toHaveLength(2);
  expect(errors[0]).toContain("b -> c -> b");
  expect(shrinkBaseline(now, baseline)).toEqual(baseline);

  const fixed = new Map([["host", graph({ a: ["b"], b: ["c"], c: [] })]]);
  expect(checkCycles(fixed, baseline)).toHaveLength(2);
  expect(shrinkBaseline(fixed, baseline)).toEqual({});
});

test("references in comments, strings and tests are ignored", () => {
  const source = `
    //! [\`crate::doc::X\`]
    /* crate::block /* crate::nested */ */
    use crate::{real::{Inner, deep::Leaf}, other};
    const A: &str = "crate::text"; const B: &str = r#"crate::"raw"#; const C: char = '"';
    fn f<'a>(x: &'a str) { crate::called::run(x) }
    #[cfg(test)]
    use crate::testing::{A, B};
    #[cfg(test)]
    #[allow(dead_code)]
    mod tests { use crate::only_test::T; fn g() { "}" } }
    fn after() { crate::last::run() }`;
  expect(names(source, ["m"])).toEqual(["real", "other", "called", "last"]);
});

test("super paths count only when they reach the crate root", () => {
  expect(names("use super::sibling::X;", ["state"])).toEqual(["sibling"]);
  expect(names("use super::local::X; use super::super::far::Y;", ["rpc", "context"])).toEqual(["far"]);
  expect(names("mod inner { use super::local::X; }", ["state"])).toEqual([]);
  expect(modulePath("rpc/handlers/mod.rs")).toEqual(["rpc", "handlers"]);
  expect(modulePath("lib.rs")).toEqual([]);
});

test("root re-exports resolve to the module that owns the item", () => {
  const owners = rootReexports("pub use session::{Session, inner::Item as Entry}; pub use tools::Tool; pub use serde::Value;", new Set(["session", "tools"]));
  expect(Object.fromEntries(owners)).toEqual({ Session: "session", Entry: "session", Tool: "tools" });
});

test("architecture reads only reachable production modules", async () => {
  const files = new Map([
    ["lib.rs", 'mod outer; #[cfg(test)] mod tests; const DECOY: &str = "mod orphan;";'],
    ["main.rs", "mod app;"],
    ["app.rs", "namespaces! {\n  health: register_methods;\n}"],
    ["app/health.rs", "fn check() {}"],
    ["outer/mod.rs", "mod inline { mod leaf; } mod sibling;"],
    ["outer/inline/leaf.rs", "fn leaf() {}"],
    ["outer/sibling.rs", "fn sibling() {}"],
    ["orphan.rs", "mod another;"],
    ["tests.rs", "mod fixture;"],
    ["tests/fixture.rs", "fn fixture() {}"],
  ]);
  const read: string[] = [];
  const sources = await productSources(async (path) => {
    read.push(path);
    return files.get(path);
  });
  expect([...sources.keys()].sort()).toEqual([
    "app.rs", "app/health.rs", "lib.rs", "main.rs", "outer/inline/leaf.rs", "outer/mod.rs", "outer/sibling.rs",
  ]);
  expect(read).not.toContain("orphan.rs");
  expect(read).not.toContain("tests.rs");
});

test("function length covers the body and skips trait declarations", () => {
  const sizes = functionSizes(stripRust("trait T { fn a(&self) -> [u8; 4]; }\nfn b(x: [u8; 2]) {\n  // }\n  x;\n}\n"));
  expect(sizes).toEqual([{ name: "b", line: 2, lines: 4 }]);
});

test("affected crates follow reverse dependencies and global files select everything", () => {
  const crates = [
    { name: "low", path: "crates/low", internal: [], external: [] },
    { name: "mid", path: "crates/mid", internal: ["low"], external: [] },
    { name: "nested", path: "crates/mid/nested", internal: [], external: [] },
    { name: "top", path: "apps/top", internal: ["mid"], external: [] },
  ];
  expect(affectedCrates(["crates/low/src/lib.rs"], crates)).toEqual(["low", "mid", "top"]);
  expect(affectedCrates(["crates/low/src/lib.rs"], crates, true)).toEqual(["low"]);
  expect(affectedCrates(["crates/mid/nested/src/lib.rs"], crates)).toEqual(["nested"]);
  expect(affectedCrates(["docs/index.html"], crates)).toEqual([]);
  expect(affectedCrates(["Cargo.lock"], crates)).toHaveLength(4);
});

test("changed files include commits, edits, deletions and untracked paths", async () => {
  const repo = mkdtempSync(join(tmpdir(), "wind-affected-"));
  const git = (...args: string[]) => output(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", ...args], repo);
  try {
    await git("init", "-q", "-b", "base");
    mkdirSync(join(repo, "crates"));
    for (const file of ["kept.rs", "edited.rs", "gone.rs"]) writeFileSync(join(repo, "crates", file), "1");
    await git("add", ".");
    await git("commit", "-qm", "base");
    await git("checkout", "-qb", "work");
    writeFileSync(join(repo, "crates", "tệp mới.rs"), "1");
    await git("add", ".");
    await git("commit", "-qm", "work");
    writeFileSync(join(repo, "crates", "edited.rs"), "2");
    rmSync(join(repo, "crates", "gone.rs"));
    writeFileSync(join(repo, "crates", "untracked.rs"), "1");
    expect(await changedFiles("base", repo)).toEqual(["crates/edited.rs", "crates/gone.rs", "crates/tệp mới.rs", "crates/untracked.rs"].sort());
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
});

test("only the crate that creates a table may write it", () => {
  const sql = (source: string) => stripTests(stripRust(source), stripRust(source, true)).parallel;
  const owner = {
    crate: "run",
    path: "run.rs",
    text: sql('const A: &str = "CREATE TABLE runs (id TEXT);"; f("INSERT INTO runs (id) VALUES (?1) ON CONFLICT(id) DO UPDATE SET id=?1");'),
  };
  const other = (source: string) => checkTables([owner, { crate: "company", path: "company.rs", text: sql(source) }]);

  expect(other('f("SELECT id FROM runs");')).toEqual([]);
  expect(other('// UPDATE runs SET id=1\n#[cfg(test)] mod t { fn a() { f("DELETE FROM runs"); } }')).toEqual([]);
  for (const text of ['"UPDATE runs SET id=1"', '"DELETE FROM runs"', '"INSERT OR IGNORE INTO \\\n   runs (id)"', 'r#"REPLACE INTO runs (id)"#']) {
    const errors = other(`f(${text});`);
    expect(errors).toHaveLength(1);
    expect(errors[0]).toContain("(company) ghi bảng runs của run");
  }
  expect(other('f("UPDATE missing SET id=1");')[0]).toContain("không crate nào tạo");
  expect(other('f(&format!("UPDATE {table} SET id=1"));')[0]).toContain("tên ghép lúc chạy");
  expect(other('f("CREATE TABLE runs (id TEXT)");')[0]).toContain("được tạo ở cả run và company");
});
