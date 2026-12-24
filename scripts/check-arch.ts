/**
 * Luật kiến trúc backend (ADR-BE-001). Phụ thuộc sai tầng, vòng module mới và
 * bảng có hơn một crate ghi làm lệnh thất bại; tệp, hàm, crate quá cỡ chỉ được
 * cảnh báo.
 *
 *   bun scripts/check-arch.ts            kiểm tra
 *   bun scripts/check-arch.ts --sizes    liệt kê mọi tệp, hàm, crate quá cỡ
 *   bun scripts/check-arch.ts --update   rút ngắn arch-baseline.json
 */
import { join } from "node:path";
import { changedFiles } from "./affected";
import { type Baseline, type Config, checkCycles, checkDependencies, cyclicEdges, type ModuleGraph, shrinkBaseline } from "./arch/rules";
import { functionSizes, modulePath, rootReexports, rootReferences, stripRust, stripTests } from "./arch/rust-source";
import { checkTables, type SqlSource } from "./arch/tables";
import { loadCrates, root } from "./arch/workspace";

interface ArchConfig extends Config {
  size: { file: number; function: number; crate: number };
}

const baselinePath = join(root, "arch-baseline.json");
const config = Bun.TOML.parse(await Bun.file(join(root, "arch.toml")).text()) as unknown as ArchConfig;
const crates = await loadCrates();

const graphs = new Map<string, ModuleGraph>();
const places = new Map<string, string>();
const oversize: { path: string; text: string }[] = [];
const sql: SqlSource[] = [];

for (const crate of crates) {
  const source = `${crate.path}/src`;
  const files: { path: string; relative: string; text: string; sql: string }[] = [];
  const tests = new Set<string>();
  for await (const found of new Bun.Glob("**/*.rs").scan({ cwd: join(root, source) })) {
    const relative = found.replaceAll("\\", "/");
    if (relative.startsWith("bin/")) continue;
    const raw = await Bun.file(join(root, source, relative)).text();
    const { text, parallel, testModules } = stripTests(stripRust(raw), stripRust(raw, true));
    const parent = modulePath(relative);
    for (const name of testModules) tests.add([...parent, name].join("/"));
    files.push({ path: `${source}/${relative}`, relative, text, sql: parallel });
  }
  const live = files
    .filter(({ relative }) => {
      const path = modulePath(relative);
      return !path.some((_, i) => tests.has(path.slice(0, i + 1).join("/")));
    })
    .sort((a, b) => a.path.localeCompare(b.path));

  for (const { path, sql: text } of live) sql.push({ crate: crate.name, path, text });

  const modules = new Set(live.map(({ relative }) => modulePath(relative)[0]).filter((name) => name !== undefined));
  const reexports = rootReexports(live.find(({ relative }) => relative === "lib.rs")?.text ?? "", modules);
  const graph: ModuleGraph = new Map([...modules].map((name) => [name, new Set<string>()]));
  let total = 0;
  for (const { path, relative, text } of live) {
    const code = text.split("\n").filter((line) => line.trim()).length;
    total += code;
    if (code > config.size.file) oversize.push({ path, text: `${path}: ${code} dòng mã` });
    for (const size of functionSizes(text))
      if (size.lines > config.size.function)
        oversize.push({ path, text: `${path}:${size.line} ${size.name}: ${size.lines} dòng` });
    const [from] = modulePath(relative);
    if (from === undefined) continue;
    for (const { name, line } of rootReferences(text, modulePath(relative))) {
      const to = modules.has(name) ? name : reexports.get(name);
      if (to === undefined || to === from) continue;
      graph.get(from)?.add(to);
      const key = `${crate.name} ${from} -> ${to}`;
      if (!places.has(key)) places.set(key, `${path}:${line}`);
    }
  }
  if (total > config.size.crate) oversize.push({ path: source, text: `${crate.name}: ${total} dòng mã trong một crate` });
  graphs.set(crate.name, graph);
}

const saved = Bun.file(baselinePath);
const baseline = (await saved.exists()) ? ((await saved.json()) as Baseline) : null;
const write = (value: Baseline) => Bun.write(baselinePath, `${JSON.stringify(value, null, 2)}\n`);

if (process.argv.includes("--update")) {
  const next = baseline
    ? shrinkBaseline(graphs, baseline)
    : Object.fromEntries([...graphs].map(([name, graph]) => [name, cyclicEdges(graph)] as const).filter(([, edges]) => edges.length > 0));
  await write(next);
  console.log(`arch-baseline.json: ${Object.values(next).flat().length} cạnh còn nằm trong vòng.`);
}

const known = process.argv.includes("--update") ? ((await Bun.file(baselinePath).json()) as Baseline) : (baseline ?? {});
const errors = [
  ...checkDependencies(crates, config),
  ...checkTables(sql),
  ...checkCycles(graphs, known, (crate, edge) => {
    const place = places.get(`${crate} ${edge}`);
    return place ? ` (${place})` : "";
  }),
];

const all = process.argv.includes("--sizes");
const touched = new Set(all ? [] : await changedFiles().catch(() => []));
const shown = oversize.filter(({ path }) => all || touched.has(path));
for (const { text } of shown) console.warn(`cảnh báo: ${text}`);
if (!all && oversize.length > shown.length)
  console.log(`${oversize.length} mục quá cỡ trong toàn repo; xem bằng "bun run arch:sizes".`);

if (errors.length > 0) {
  for (const error of errors) console.error(`lỗi kiến trúc: ${error}`);
  process.exitCode = 1;
} else {
  const left = Object.values(known).flat().length;
  console.log(`Kiến trúc đạt: ${crates.length} crate, còn ${left} cạnh module nằm trong vòng cũ.`);
}
